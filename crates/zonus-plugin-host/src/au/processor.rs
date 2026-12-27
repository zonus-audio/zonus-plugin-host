//! The audio-thread half of an Audio Unit: inputs handed over through render callbacks, outputs
//! pulled with `AudioUnitRender`, parameters scheduled at their frames, notes through
//! `MusicDeviceMIDIEvent`, the transport through the host callbacks.

use super::cf::{Unit, set};
use objc2_audio_toolbox::*;
use objc2_core_audio_types::*;
use std::ffi::c_void;
use std::ptr::NonNull;
use zonus_plugin_api::*;

const GLOBAL: AudioUnitScope = kAudioUnitScope_Global;

/// `AudioUnitParameterEvent`, with its union reduced to the immediate case this host sends.
#[repr(C)]
#[derive(Clone, Copy)]
struct ParameterEvent {
    scope: AudioUnitScope,
    element: AudioUnitElement,
    parameter: AudioUnitParameterID,
    event_type: u32,
    buffer_offset: u32,
    value: f32,
    _pad: [u32; 2],
}

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn AudioUnitScheduleParameters(unit: Unit, events: *const ParameterEvent, n: u32) -> i32;
}

const IMMEDIATE: u32 = 1; // kParameterEvent_Immediate

pub(crate) struct Setup {
    pub unit: Unit,
    pub ports: AudioPortLayout,
    pub spec: ProcessSpec,
    pub takes_notes: bool,
    pub midi_out: bool,
}

/// `kAudioUnitProperty_MIDIOutputCallback`.
const MIDI_OUTPUT_CALLBACK: AudioUnitPropertyID = 48;

/// `AUMIDIOutputCallbackStruct`, its callback taking the `MIDIPacketList` as bytes.
#[repr(C)]
struct MidiOutputCallback {
    callback:
        unsafe extern "C-unwind" fn(*mut c_void, *const AudioTimeStamp, u32, *const u8) -> i32,
    user: *mut c_void,
}

/// The most short messages one render hands back; the rest are dropped.
const MIDI_OUT_CAPACITY: usize = 512;

/// What the callbacks read during one render; boxed, so its address holds.
struct Live {
    /// Per input bus, per channel: this block's input.
    inputs: Vec<Vec<*const f32>>,
    silence: Vec<f32>,
    frames: u32,
    transport: Transport,
    rate: f64,
    /// The unit's MIDI output during one render: (frame, bytes); preallocated, written by the
    /// callback inside `AudioUnitRender` on the audio thread.
    midi_out: Vec<(u32, [u8; 3])>,
}

/// The length of a MIDI 1.0 message from its status byte (0 for one this host does not pass on:
/// system messages).
fn message_length(status: u8) -> usize {
    match status & 0xf0 {
        0xc0 | 0xd0 => 2,
        0x80..=0xe0 => 3,
        _ => 0,
    }
}

/// Reads a `MIDIPacketList` (CoreMIDI's 4-byte packing: the count, then each packet's 64-bit
/// time stamp, 16-bit length and bytes; on arm64 each packet starts on a 4-byte boundary). The
/// time stamp is the frame in the render, which is what wrappers write there.
unsafe fn read_packets(list: *const u8, out: &mut Vec<(u32, [u8; 3])>, frames: u32) {
    let count = unsafe { list.cast::<u32>().read_unaligned() };
    let mut p = unsafe { list.add(4) };
    for _ in 0..count {
        let time = unsafe { p.cast::<u64>().read_unaligned() };
        let len = usize::from(unsafe { p.add(8).cast::<u16>().read_unaligned() });
        let data = unsafe { std::slice::from_raw_parts(p.add(10), len) };
        let frame = (time.min(u64::from(frames.saturating_sub(1)))) as u32;
        let mut i = 0;
        while i < data.len() {
            let n = message_length(data[i]);
            if n == 0 || i + n > data.len() {
                break;
            }
            if out.len() < out.capacity() {
                let mut m = [0u8; 3];
                m[..n].copy_from_slice(&data[i..i + n]);
                out.push((frame, m));
            }
            i += n;
        }
        let next = 10 + len;
        let next = if cfg!(target_arch = "aarch64") {
            (next + 3) & !3
        } else {
            next
        };
        p = unsafe { p.add(next) };
    }
}

unsafe extern "C-unwind" fn midi_output(
    user: *mut c_void,
    _ts: *const AudioTimeStamp,
    _output: u32,
    list: *const u8,
) -> i32 {
    let Some(live) = (unsafe { (user as *mut Live).as_mut() }) else {
        return -50;
    };
    if !list.is_null() {
        let frames = live.frames;
        unsafe { read_packets(list, &mut live.midi_out, frames) };
    }
    0
}

pub(crate) struct AuProcessor {
    unit: Unit,
    live: Box<Live>,
    /// One `AudioBufferList` per output bus, sized for its channels, as raw words.
    lists: Vec<Vec<u64>>,
    scratch: Vec<Vec<f32>>,
    events: Vec<ParameterEvent>,
    takes_notes: bool,
    spec: ProcessSpec,
    out_channels: Vec<u32>,
}

unsafe impl Send for AuProcessor {}

unsafe extern "C-unwind" fn render_input(
    user: NonNull<c_void>,
    _flags: NonNull<AudioUnitRenderActionFlags>,
    _ts: NonNull<AudioTimeStamp>,
    bus: u32,
    frames: u32,
    data: *mut AudioBufferList,
) -> i32 {
    let live = unsafe { user.cast::<Live>().as_ref() };
    let Some(list) = (unsafe { data.as_mut() }) else {
        return -50;
    };
    let n = list.mNumberBuffers as usize;
    let buffers = unsafe { std::slice::from_raw_parts_mut(list.mBuffers.as_mut_ptr(), n) };
    let chans = live.inputs.get(bus as usize);
    for (c, b) in buffers.iter_mut().enumerate() {
        let src = chans
            .and_then(|ch| ch.get(c))
            .copied()
            .unwrap_or(live.silence.as_ptr());
        let count = frames.min(live.frames) as usize;
        if b.mData.is_null() {
            // The unit lends no buffer: it reads ours (it does not write its input).
            b.mData = src as *mut c_void;
        } else {
            unsafe { std::ptr::copy_nonoverlapping(src, b.mData.cast::<f32>(), count) };
        }
        b.mDataByteSize = (count * 4) as u32;
    }
    0
}

unsafe extern "C-unwind" fn beat_and_tempo(
    user: *mut c_void,
    beat: *mut f64,
    tempo: *mut f64,
) -> i32 {
    let Some(live) = (unsafe { (user as *const Live).as_ref() }) else {
        return -50;
    };
    unsafe {
        if let Some(b) = beat.as_mut() {
            *b = live.transport.position_beats;
        }
        if let Some(t) = tempo.as_mut() {
            *t = live.transport.tempo_bpm;
        }
    }
    0
}

unsafe extern "C-unwind" fn musical_time(
    user: *mut c_void,
    offset: *mut u32,
    num: *mut f32,
    denom: *mut u32,
    bar_start: *mut f64,
) -> i32 {
    let Some(live) = (unsafe { (user as *const Live).as_ref() }) else {
        return -50;
    };
    unsafe {
        if let Some(o) = offset.as_mut() {
            *o = 0;
        }
        if let Some(n) = num.as_mut() {
            *n = f32::from(live.transport.time_signature.0.max(1));
        }
        if let Some(d) = denom.as_mut() {
            *d = u32::from(live.transport.time_signature.1.max(1));
        }
        if let Some(b) = bar_start.as_mut() {
            *b = live.transport.bar_start_beats;
        }
    }
    0
}

#[allow(clippy::too_many_arguments)] // the callback's own signature
unsafe extern "C-unwind" fn transport_state(
    user: *mut c_void,
    playing: *mut u8,
    recording: *mut u8,
    changed: *mut u8,
    sample: *mut f64,
    cycling: *mut u8,
    cycle_start: *mut f64,
    cycle_end: *mut f64,
) -> i32 {
    let Some(live) = (unsafe { (user as *const Live).as_ref() }) else {
        return -50;
    };
    let t = &live.transport;
    let (start, end) = t.loop_beats.unwrap_or((0.0, 0.0));
    unsafe {
        let put8 = |p: *mut u8, v: bool| {
            if let Some(p) = p.as_mut() {
                *p = u8::from(v);
            }
        };
        let putf = |p: *mut f64, v: f64| {
            if let Some(p) = p.as_mut() {
                *p = v;
            }
        };
        put8(playing, t.playing);
        put8(recording, t.recording);
        put8(changed, false);
        putf(sample, t.position_seconds * live.rate);
        put8(cycling, t.loop_beats.is_some());
        putf(cycle_start, start);
        putf(cycle_end, end);
    }
    0
}

/// The first version of the transport callback, which plug-ins made with JUCE ask rather than
/// the second.
#[allow(clippy::too_many_arguments)] // the callback's own signature
unsafe extern "C-unwind" fn transport_state_v1(
    user: *mut c_void,
    playing: *mut u8,
    changed: *mut u8,
    sample: *mut f64,
    cycling: *mut u8,
    cycle_start: *mut f64,
    cycle_end: *mut f64,
) -> i32 {
    unsafe {
        transport_state(
            user,
            playing,
            std::ptr::null_mut(),
            changed,
            sample,
            cycling,
            cycle_start,
            cycle_end,
        )
    }
}

impl AuProcessor {
    pub fn new(s: Setup) -> Self {
        let max = s.spec.max_frames as usize;
        let mut live = Box::new(Live {
            inputs: s
                .ports
                .inputs
                .iter()
                .map(|p| vec![std::ptr::null(); p.channels as usize])
                .collect(),
            silence: vec![0.0; max],
            frames: 0,
            transport: Transport::default(),
            rate: s.spec.sample_rate,
            midi_out: Vec::with_capacity(MIDI_OUT_CAPACITY),
        });
        let user = (&mut *live as *mut Live).cast::<c_void>();
        for bus in 0..s.ports.inputs.len() as u32 {
            let cb = AURenderCallbackStruct {
                inputProc: Some(render_input),
                inputProcRefCon: user,
            };
            unsafe {
                set(
                    s.unit,
                    kAudioUnitProperty_SetRenderCallback,
                    kAudioUnitScope_Input,
                    bus,
                    &cb,
                )
            };
        }
        let host = HostCallbackInfo {
            hostUserData: user,
            beatAndTempoProc: Some(beat_and_tempo),
            musicalTimeLocationProc: Some(musical_time),
            transportStateProc: Some(transport_state_v1),
            transportStateProc2: Some(transport_state),
        };
        unsafe { set(s.unit, kAudioUnitProperty_HostCallbacks, GLOBAL, 0, &host) };
        if s.midi_out {
            let cb = MidiOutputCallback {
                callback: midi_output,
                user,
            };
            unsafe { set(s.unit, MIDI_OUTPUT_CALLBACK, GLOBAL, 0, &cb) };
        }
        let out_channels: Vec<u32> = s.ports.outputs.iter().map(|p| p.channels).collect();
        // An AudioBufferList is a count and then that many buffers, laid out as C does it.
        let list_words = |n: u32| {
            (size_of::<AudioBufferList>() + n.saturating_sub(1) as usize * size_of::<AudioBuffer>())
                .div_ceil(8)
        };
        Self {
            unit: s.unit,
            live,
            lists: out_channels
                .iter()
                .map(|n| vec![0u64; list_words(*n)])
                .collect(),
            scratch: (0..out_channels.iter().sum::<u32>())
                .map(|_| vec![0.0; max])
                .collect(),
            events: Vec::with_capacity(1024),
            takes_notes: s.takes_notes,
            spec: s.spec,
            out_channels,
        }
    }

    fn midi(&self, time: u32, status: u8, d1: u8, d2: u8) {
        if self.takes_notes {
            unsafe {
                MusicDeviceMIDIEvent(
                    self.unit,
                    u32::from(status),
                    u32::from(d1),
                    u32::from(d2),
                    time,
                )
            };
        }
    }
}

impl PluginProcessor for AuProcessor {
    fn process(&mut self, io: &mut ProcessIo<'_>) -> ProcessStatus {
        let frames = io.frames.min(self.spec.max_frames as usize);
        self.live.frames = frames as u32;
        self.live.transport = *io.transport;
        for (b, chans) in self.live.inputs.iter_mut().enumerate() {
            for (c, slot) in chans.iter_mut().enumerate() {
                *slot = io
                    .inputs
                    .get(b)
                    .and_then(|i| i.channels.get(c))
                    .map_or(std::ptr::null(), |s| s.as_ptr());
            }
        }
        let silence = self.live.silence.as_ptr();
        for chans in self.live.inputs.iter_mut() {
            for slot in chans.iter_mut().filter(|s| s.is_null()) {
                *slot = silence;
            }
        }
        self.events.clear();
        for e in io.events_in.as_slice() {
            let t = e.time.min(frames.saturating_sub(1) as u32);
            match e.kind {
                EventKind::ParamValue { id, value }
                    if self.events.len() < self.events.capacity() =>
                {
                    self.events.push(ParameterEvent {
                        scope: GLOBAL,
                        element: 0,
                        parameter: id.0,
                        event_type: IMMEDIATE,
                        buffer_offset: t,
                        value: value as f32,
                        _pad: [0; 2],
                    })
                }
                EventKind::NoteOn {
                    channel,
                    key,
                    velocity,
                    ..
                } => self.midi(
                    t,
                    0x90 | (channel & 15),
                    key & 127,
                    ((velocity.clamp(0.0, 1.0) * 127.0).round() as u8).max(1),
                ),
                EventKind::NoteOff {
                    channel,
                    key,
                    velocity,
                    ..
                } => self.midi(
                    t,
                    0x80 | (channel & 15),
                    key & 127,
                    (velocity.clamp(0.0, 1.0) * 127.0).round() as u8,
                ),
                EventKind::Midi { bytes, .. } => self.midi(t, bytes[0], bytes[1], bytes[2]),
                _ => {}
            }
        }
        if !self.events.is_empty() {
            unsafe {
                AudioUnitScheduleParameters(
                    self.unit,
                    self.events.as_ptr(),
                    self.events.len() as u32,
                )
            };
        }
        let mut ts = AudioTimeStamp {
            mSampleTime: io.steady_time as f64,
            mHostTime: 0,
            mRateScalar: 0.0,
            mWordClockTime: 0,
            mSMPTETime: unsafe { std::mem::zeroed() },
            mFlags: AudioTimeStampFlags::SampleTimeValid,
            mReserved: 0,
        };
        let mut status = ProcessStatus::Continue;
        let mut scratch = self.scratch.iter_mut();
        for (bus, list) in self.lists.iter_mut().enumerate() {
            let n = self.out_channels[bus];
            let abl = list.as_mut_ptr().cast::<AudioBufferList>();
            unsafe {
                (*abl).mNumberBuffers = n;
                let bufs = std::slice::from_raw_parts_mut((*abl).mBuffers.as_mut_ptr(), n as usize);
                for (c, b) in bufs.iter_mut().enumerate() {
                    let extra = scratch
                        .next()
                        .map_or(std::ptr::null_mut(), |s| s.as_mut_ptr());
                    let dst = io
                        .outputs
                        .get_mut(bus)
                        .and_then(|o| o.channels.get_mut(c))
                        .map_or(extra, |ch| ch.as_mut_ptr());
                    *b = AudioBuffer {
                        mNumberChannels: 1,
                        mDataByteSize: (frames * 4) as u32,
                        mData: dst.cast(),
                    };
                }
            }
            let mut flags = AudioUnitRenderActionFlags(0);
            let st = unsafe {
                AudioUnitRender(
                    self.unit,
                    &mut flags,
                    NonNull::from(&mut ts),
                    bus as u32,
                    frames as u32,
                    NonNull::new_unchecked(abl),
                )
            };
            if st != 0 && bus == 0 {
                status = ProcessStatus::Error;
            }
        }
        for (frame, m) in self.live.midi_out.drain(..) {
            let (status, ch) = (m[0] & 0xf0, m[0] & 15);
            let kind = match status {
                0x90 if m[2] > 0 => EventKind::NoteOn {
                    port: 0,
                    channel: ch,
                    key: m[1],
                    velocity: f32::from(m[2]) / 127.0,
                    note_id: -1,
                },
                0x80 | 0x90 => EventKind::NoteOff {
                    port: 0,
                    channel: ch,
                    key: m[1],
                    velocity: f32::from(m[2]) / 127.0,
                    note_id: -1,
                },
                _ => EventKind::Midi { port: 0, bytes: m },
            };
            io.events_out.push(Event { time: frame, kind });
        }
        if status == ProcessStatus::Error {
            for o in io.outputs.iter_mut() {
                for ch in o.channels.iter_mut() {
                    ch[..frames].fill(0.0);
                }
            }
        }
        status
    }

    fn reset(&mut self) {
        unsafe { AudioUnitReset(self.unit, GLOBAL, 0) };
    }
}
