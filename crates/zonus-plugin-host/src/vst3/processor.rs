//! The audio-thread half of a VST3 instance. Everything `process` touches is made at activation.

use super::changes::{EventList, ParamChanges};
use super::module::Vst3Module;
use super::params::Vst3Params;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use vst3::Steinberg::Vst::Event as VstEvent;
use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use vst3::{ComPtr, ComWrapper};
use zonus_plugin_api::Event;
use zonus_plugin_api::*;

pub(crate) struct Vst3ProcessorSetup {
    pub processor: ComPtr<IAudioProcessor>,
    pub controller: Option<ComPtr<IEditController>>,
    pub params: Arc<Vst3Params>,
    pub started: Arc<AtomicBool>,
    pub ports: AudioPortLayout,
    pub event_inputs: bool,
    pub spec: ProcessSpec,
    pub module: Arc<Vst3Module>,
}

/// A MIDI controller (0..127, 128 aftertouch, 129 pitch bend) per channel, mapped to the
/// parameter the controller assigns it (`IMidiMapping`): VST3 has no MIDI CC events going in.
const CONTROLLERS: usize = 130;

pub(crate) struct Vst3Processor {
    processor: ComPtr<IAudioProcessor>,
    params: Arc<Vst3Params>,
    started: Arc<AtomicBool>,
    _module: Arc<Vst3Module>,
    in_changes: ComWrapper<ParamChanges>,
    out_changes: ComWrapper<ParamChanges>,
    in_events: ComWrapper<EventList>,
    out_events: ComWrapper<EventList>,
    in_ptrs: Vec<Vec<*mut f32>>,
    out_ptrs: Vec<Vec<*mut f32>>,
    in_buses: Vec<AudioBusBuffers>,
    out_buses: Vec<AudioBusBuffers>,
    silence: Vec<f32>,
    scratch: Vec<Vec<f32>>,
    midi_map: Vec<[Option<ParamID>; CONTROLLERS]>,
    event_inputs: bool,
    spec: ProcessSpec,
    refused: bool,
}

// The COM pointers are used only on the thread holding the audio role.
unsafe impl Send for Vst3Processor {}

impl Vst3Processor {
    pub fn new(s: Vst3ProcessorSetup) -> Self {
        let channels = |ports: &[AudioPort]| -> Vec<Vec<*mut f32>> {
            ports
                .iter()
                .map(|p| vec![std::ptr::null_mut(); p.channels as usize])
                .collect()
        };
        let out_channels: usize = s.ports.outputs.iter().map(|p| p.channels as usize).sum();
        let n_params = s.params.infos.len();
        let midi_map = match s.controller.as_ref().and_then(|c| c.cast::<IMidiMapping>()) {
            Some(m) => (0..16)
                .map(|ch| {
                    let mut row = [None; CONTROLLERS];
                    for (cc, slot) in row.iter_mut().enumerate() {
                        let mut id: ParamID = 0;
                        if unsafe {
                            m.getMidiControllerAssignment(0, ch, cc as CtrlNumber, &mut id)
                        } == kResultTrue
                        {
                            *slot = Some(id);
                        }
                    }
                    row
                })
                .collect(),
            None => Vec::new(),
        };
        let empty_bus = || AudioBusBuffers {
            numChannels: 0,
            silenceFlags: 0,
            __field0: AudioBusBuffers__type0 {
                channelBuffers32: std::ptr::null_mut(),
            },
        };
        Self {
            in_ptrs: channels(&s.ports.inputs),
            out_ptrs: channels(&s.ports.outputs),
            in_buses: s.ports.inputs.iter().map(|_| empty_bus()).collect(),
            out_buses: s.ports.outputs.iter().map(|_| empty_bus()).collect(),
            silence: vec![0.0; s.spec.max_frames as usize],
            scratch: (0..out_channels)
                .map(|_| vec![0.0; s.spec.max_frames as usize])
                .collect(),
            in_changes: ComWrapper::new(ParamChanges::with_capacity(n_params + 16)),
            out_changes: ComWrapper::new(ParamChanges::with_capacity(n_params + 16)),
            in_events: ComWrapper::new(EventList::with_capacity(1024)),
            out_events: ComWrapper::new(EventList::with_capacity(1024)),
            processor: s.processor,
            params: s.params,
            started: s.started,
            _module: s.module,
            midi_map,
            event_inputs: s.event_inputs,
            spec: s.spec,
            refused: false,
        }
    }

    fn pass_through(io: &mut ProcessIo<'_>) {
        let frames = io.frames;
        for (p, out) in io.outputs.iter_mut().enumerate() {
            for (c, ch) in out.channels.iter_mut().enumerate() {
                match io.inputs.get(p).and_then(|i| i.channels.get(c)) {
                    Some(s) => ch[..frames].copy_from_slice(&s[..frames]),
                    None => ch[..frames].fill(0.0),
                }
            }
        }
    }

    fn param_point(&self, time: u32, id: ParamID, normalised: f64) {
        if let Some((_, q)) = self.in_changes.queue(id) {
            q.add(time as i32, normalised.clamp(0.0, 1.0));
        }
    }

    fn note(&self, time: u32, on: bool, channel: u8, key: u8, velocity: f32, note_id: i32) {
        let mut e: VstEvent = unsafe { std::mem::zeroed() };
        e.busIndex = 0;
        e.sampleOffset = time as i32;
        if on {
            e.r#type = Event_::EventTypes_::kNoteOnEvent as u16;
            e.__field0.noteOn = NoteOnEvent {
                channel: i16::from(channel),
                pitch: i16::from(key),
                tuning: 0.0,
                velocity,
                length: 0,
                noteId: note_id,
            };
        } else {
            e.r#type = Event_::EventTypes_::kNoteOffEvent as u16;
            e.__field0.noteOff = NoteOffEvent {
                channel: i16::from(channel),
                pitch: i16::from(key),
                velocity,
                noteId: note_id,
                tuning: 0.0,
            };
        }
        self.in_events.push(e);
    }

    /// One MIDI message: notes as note events, controllers through the controller's mapping.
    fn midi(&self, time: u32, bytes: [u8; 3]) {
        let ch = (bytes[0] & 0x0F) as usize;
        let (cc, value) = match bytes[0] & 0xF0 {
            0x90 if bytes[2] > 0 => {
                return self.note(
                    time,
                    true,
                    ch as u8,
                    bytes[1],
                    f32::from(bytes[2]) / 127.0,
                    -1,
                );
            }
            0x80 | 0x90 => {
                return self.note(
                    time,
                    false,
                    ch as u8,
                    bytes[1],
                    f32::from(bytes[2]) / 127.0,
                    -1,
                );
            }
            0xB0 => (bytes[1] as usize, f64::from(bytes[2]) / 127.0),
            0xD0 => (128, f64::from(bytes[1]) / 127.0),
            0xE0 => (
                129,
                f64::from(u16::from(bytes[1]) | u16::from(bytes[2]) << 7) / 16383.0,
            ),
            _ => return,
        };
        if let Some(Some(id)) = self.midi_map.get(ch).and_then(|row| row.get(cc)) {
            self.param_point(time, *id, value);
        }
    }

    fn context(&self, t: &Transport, steady: u64) -> ProcessContext {
        use ProcessContext_::StatesAndFlags_::*;
        let mut state = kTempoValid
            | kTimeSigValid
            | kProjectTimeMusicValid
            | kBarPositionValid
            | kContTimeValid;
        if t.playing {
            state |= kPlaying;
        }
        if t.recording {
            state |= kRecording;
        }
        let (cycle_start, cycle_end) = t.loop_beats.unwrap_or((0.0, 0.0));
        if t.loop_beats.is_some() {
            state |= kCycleActive | kCycleValid;
        }
        let mut c: ProcessContext = unsafe { std::mem::zeroed() };
        c.state = state as u32;
        c.sampleRate = self.spec.sample_rate;
        c.projectTimeSamples = (t.position_seconds * self.spec.sample_rate).round() as i64;
        c.continousTimeSamples = steady as i64;
        c.projectTimeMusic = t.position_beats;
        c.barPositionMusic = t.bar_start_beats;
        c.cycleStartMusic = cycle_start;
        c.cycleEndMusic = cycle_end;
        c.tempo = t.tempo_bpm;
        c.timeSigNumerator = i32::from(t.time_signature.0.max(1));
        c.timeSigDenominator = i32::from(t.time_signature.1.max(1));
        c
    }

    fn fill_buffers(&mut self, io: &mut ProcessIo<'_>) {
        let silence = self.silence.as_mut_ptr();
        for (p, ptrs) in self.in_ptrs.iter_mut().enumerate() {
            for (c, slot) in ptrs.iter_mut().enumerate() {
                *slot = io
                    .inputs
                    .get(p)
                    .and_then(|i| i.channels.get(c))
                    .map_or(silence, |s| s.as_ptr() as *mut f32);
            }
            self.in_buses[p] = AudioBusBuffers {
                numChannels: ptrs.len() as i32,
                silenceFlags: 0,
                __field0: AudioBusBuffers__type0 {
                    channelBuffers32: ptrs.as_mut_ptr(),
                },
            };
        }
        let mut scratch = self.scratch.iter_mut();
        for (p, ptrs) in self.out_ptrs.iter_mut().enumerate() {
            for (c, slot) in ptrs.iter_mut().enumerate() {
                let extra = scratch.next().map_or(silence, |s| s.as_mut_ptr());
                *slot = io
                    .outputs
                    .get_mut(p)
                    .and_then(|o| o.channels.get_mut(c))
                    .map_or(extra, |ch| ch.as_mut_ptr());
            }
            self.out_buses[p] = AudioBusBuffers {
                numChannels: ptrs.len() as i32,
                silenceFlags: 0,
                __field0: AudioBusBuffers__type0 {
                    channelBuffers32: ptrs.as_mut_ptr(),
                },
            };
        }
    }

    fn read_outputs(&self, io: &mut ProcessIo<'_>) {
        let frames = io.frames as u32;
        for q in self.out_changes.used() {
            let Some(i) = self.params.index_of(q.id()) else {
                continue;
            };
            for &(offset, n) in q.points() {
                io.events_out.push(Event {
                    time: (offset.max(0) as u32).min(frames.saturating_sub(1)),
                    kind: EventKind::ParamValue {
                        id: ParamId(q.id()),
                        value: self.params.to_plain(i, n),
                    },
                });
            }
            if let Some(&(_, last)) = q.points().last() {
                self.params.plugin_set(i, last);
            }
        }
        for e in self.out_events.events() {
            let time = (e.sampleOffset.max(0) as u32).min(frames.saturating_sub(1));
            use Event_::EventTypes_::*;
            let kind = match e.r#type as i64 {
                t if t == kNoteOnEvent as i64 => {
                    let n = unsafe { e.__field0.noteOn };
                    EventKind::NoteOn {
                        port: e.busIndex as u16,
                        channel: n.channel.clamp(0, 15) as u8,
                        key: n.pitch.clamp(0, 127) as u8,
                        velocity: n.velocity,
                        note_id: n.noteId,
                    }
                }
                t if t == kNoteOffEvent as i64 => {
                    let n = unsafe { e.__field0.noteOff };
                    EventKind::NoteOff {
                        port: e.busIndex as u16,
                        channel: n.channel.clamp(0, 15) as u8,
                        key: n.pitch.clamp(0, 127) as u8,
                        velocity: n.velocity,
                        note_id: n.noteId,
                    }
                }
                t if t == kLegacyMIDICCOutEvent as i64 => {
                    let m = unsafe { e.__field0.midiCCOut };
                    let ch = (m.channel as u8) & 0x0F;
                    let bytes = match m.controlNumber {
                        128 => [0xD0 | ch, m.value as u8, 0],
                        129 => [0xE0 | ch, m.value as u8, m.value2 as u8],
                        n if n < 128 => [0xB0 | ch, n, m.value as u8],
                        _ => continue,
                    };
                    EventKind::Midi {
                        port: e.busIndex as u16,
                        bytes,
                    }
                }
                _ => continue,
            };
            io.events_out.push(Event { time, kind });
        }
    }
}

impl PluginProcessor for Vst3Processor {
    fn process(&mut self, io: &mut ProcessIo<'_>) -> ProcessStatus {
        if !self.started.load(Ordering::Acquire) && !self.refused {
            // The SDK's workflow puts setProcessing on the processing thread.
            let r = unsafe { self.processor.setProcessing(1) };
            let ok = r == kResultOk || r == kNotImplemented;
            self.started.store(ok, Ordering::Release);
            self.refused = !ok;
        }
        if !self.started.load(Ordering::Acquire) || io.frames > self.spec.max_frames as usize {
            Self::pass_through(io);
            return ProcessStatus::Continue;
        }
        self.in_changes.clear();
        self.out_changes.clear();
        self.in_events.clear();
        self.out_events.clear();
        // A person's moves at the top of the block, then the engine's events at their frames.
        let params = self.params.clone();
        params.drain_pending(|id, n| self.param_point(0, id, n));
        for e in io.events_in.as_slice() {
            match e.kind {
                EventKind::ParamValue { id, value } => {
                    if let Some(i) = self.params.index_of(id.0) {
                        self.param_point(e.time, id.0, self.params.to_normalised(i, value));
                    }
                }
                EventKind::NoteOn {
                    channel,
                    key,
                    velocity,
                    note_id,
                    ..
                } if self.event_inputs => self.note(e.time, true, channel, key, velocity, note_id),
                EventKind::NoteOff {
                    channel,
                    key,
                    velocity,
                    note_id,
                    ..
                } if self.event_inputs => self.note(e.time, false, channel, key, velocity, note_id),
                EventKind::Midi { bytes, .. } => self.midi(e.time, bytes),
                _ => {}
            }
        }
        self.fill_buffers(io);
        let mut context = self.context(io.transport, io.steady_time);
        let as_ptr = |w: &ComWrapper<ParamChanges>| {
            w.as_com_ref::<IParameterChanges>()
                .map_or(std::ptr::null_mut(), |r| r.as_ptr())
        };
        let list_ptr = |w: &ComWrapper<EventList>| {
            w.as_com_ref::<IEventList>()
                .map_or(std::ptr::null_mut(), |r| r.as_ptr())
        };
        let mut data = ProcessData {
            processMode: ProcessModes_::kRealtime as i32,
            symbolicSampleSize: SymbolicSampleSizes_::kSample32 as i32,
            numSamples: io.frames as i32,
            numInputs: self.in_buses.len() as i32,
            numOutputs: self.out_buses.len() as i32,
            inputs: self.in_buses.as_mut_ptr(),
            outputs: self.out_buses.as_mut_ptr(),
            inputParameterChanges: as_ptr(&self.in_changes),
            outputParameterChanges: as_ptr(&self.out_changes),
            inputEvents: list_ptr(&self.in_events),
            outputEvents: list_ptr(&self.out_events),
            processContext: &mut context,
        };
        let r = unsafe { self.processor.process(&mut data) };
        self.read_outputs(io);
        if r != kResultOk {
            for o in io.outputs.iter_mut() {
                for ch in o.channels.iter_mut() {
                    ch[..io.frames].fill(0.0);
                }
            }
            return ProcessStatus::Error;
        }
        ProcessStatus::Continue
    }

    fn reset(&mut self) {
        // VST3 resets by deactivating; the engine's reset (a jump) has no lighter VST3 call.
    }
}
