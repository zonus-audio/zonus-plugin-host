//! The audio-thread half of a CLAP instance.

use super::events::{InputEvents, OutputEvents};
use super::host::HostContext;
use super::library::ClapLibrary;
use super::params::ParamTable;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use zonus_clap_ext::clap_zonus_transport;
use zonus_clap_sys::*;
use zonus_plugin_api::{AudioPortLayout, PluginProcessor, ProcessIo, ProcessStatus, Transport};

/// Everything the processor needs, prepared on the main thread at activation: nothing in
/// [`ClapProcessor::process`] allocates.
pub(crate) struct ClapProcessor {
    pub ctx: Arc<HostContext>,
    pub plugin: *const clap_plugin,
    pub params: Arc<ParamTable>,
    pub started: Arc<AtomicBool>,
    pub _library: Arc<ClapLibrary>,
    /// Asked once and refused: not asked again every block.
    refused: bool,
    in_events: InputEvents,
    in_ptrs: Vec<Vec<*mut f32>>,
    out_ptrs: Vec<Vec<*mut f32>>,
    in_buffers: Vec<clap_audio_buffer>,
    out_buffers: Vec<clap_audio_buffer>,
    /// Read for an input port or channel the engine did not provide.
    silence: Vec<f32>,
    /// Written for an output the engine did not provide, one per channel.
    scratch: Vec<Vec<f32>>,
    dialects: u32,
    max_frames: usize,
}

// The plugin pointer is used only on the thread holding the audio-thread role.
unsafe impl Send for ClapProcessor {}

pub(crate) struct ProcessorSetup {
    pub ctx: Arc<HostContext>,
    pub plugin: *const clap_plugin,
    pub params: Arc<ParamTable>,
    pub started: Arc<AtomicBool>,
    pub library: Arc<ClapLibrary>,
    pub ports: AudioPortLayout,
    pub dialects: u32,
    pub max_frames: usize,
}

impl ClapProcessor {
    pub fn new(s: ProcessorSetup) -> Self {
        let channels = |ports: &[zonus_plugin_api::AudioPort]| -> Vec<Vec<*mut f32>> {
            ports
                .iter()
                .map(|p| vec![std::ptr::null_mut(); p.channels as usize])
                .collect()
        };
        let out_channels: usize = s.ports.outputs.iter().map(|p| p.channels as usize).sum();
        // Room for every parameter to move in one block plus a dense block of MIDI; the excess is
        // dropped and counted rather than grown into.
        let capacity = s.params.infos.len() + 1024;
        ClapProcessor {
            in_ptrs: channels(&s.ports.inputs),
            out_ptrs: channels(&s.ports.outputs),
            in_buffers: Vec::with_capacity(s.ports.inputs.len()),
            out_buffers: Vec::with_capacity(s.ports.outputs.len()),
            silence: vec![0.0; s.max_frames],
            scratch: (0..out_channels).map(|_| vec![0.0; s.max_frames]).collect(),
            in_events: InputEvents::with_capacity(capacity),
            ctx: s.ctx,
            plugin: s.plugin,
            params: s.params,
            started: s.started,
            _library: s.library,
            refused: false,
            dialects: s.dialects,
            max_frames: s.max_frames,
        }
    }

    /// A plugin that is not running passes audio, it does not delete it: clearing would make
    /// "this plugin failed to start" sound exactly like "this plugin is a gate that is closed".
    fn pass_through(io: &mut ProcessIo<'_>) {
        let frames = io.frames;
        for (p, out) in io.outputs.iter_mut().enumerate() {
            for (c, ch) in out.channels.iter_mut().enumerate() {
                let src = io.inputs.get(p).and_then(|i| i.channels.get(c));
                match src {
                    Some(s) => ch[..frames].copy_from_slice(&s[..frames]),
                    None => ch[..frames].fill(0.0),
                }
            }
        }
    }

    fn transport(t: &Transport) -> clap_event_transport {
        let beats = |b: f64| (b * CLAP_BEATTIME_FACTOR as f64).round() as clap_beattime;
        let seconds = |s: f64| (s * CLAP_SECTIME_FACTOR as f64).round() as clap_sectime;
        // Every field is announced by a flag; the engine always knows these four, so all four are
        // claimed. A loop is claimed only when there is one.
        let mut flags = CLAP_TRANSPORT_HAS_TEMPO
            | CLAP_TRANSPORT_HAS_BEATS_TIMELINE
            | CLAP_TRANSPORT_HAS_SECONDS_TIMELINE
            | CLAP_TRANSPORT_HAS_TIME_SIGNATURE;
        if t.playing {
            flags |= CLAP_TRANSPORT_IS_PLAYING;
        }
        if t.recording {
            flags |= CLAP_TRANSPORT_IS_RECORDING;
        }
        let (loop_start, loop_end) = t.loop_beats.unwrap_or((0.0, 0.0));
        if t.loop_beats.is_some() {
            flags |= CLAP_TRANSPORT_IS_LOOP_ACTIVE;
        }
        clap_event_transport {
            header: clap_event_header {
                size: size_of::<clap_event_transport>() as u32,
                time: 0,
                space_id: CLAP_CORE_EVENT_SPACE_ID,
                type_: CLAP_EVENT_TRANSPORT as u16,
                flags: 0,
            },
            flags,
            song_pos_beats: beats(t.position_beats),
            song_pos_seconds: seconds(t.position_seconds),
            tempo: t.tempo_bpm,
            tempo_inc: 0.0,
            loop_start_beats: beats(loop_start),
            loop_end_beats: beats(loop_end),
            loop_start_seconds: 0,
            loop_end_seconds: 0,
            bar_start: beats(t.bar_start_beats),
            bar_number: 0,
            tsig_num: t.time_signature.0.max(1),
            tsig_denom: t.time_signature.1.max(1),
        }
    }

    /// The positions [`Self::transport`] rounds into CLAP's fixed point, as the engine gave them.
    fn exact_transport(t: &Transport, steady_time: i64) -> clap_zonus_transport {
        let (loop_start, loop_end) = t.loop_beats.unwrap_or((0.0, 0.0));
        clap_zonus_transport {
            steady_time,
            song_pos_beats: t.position_beats,
            song_pos_seconds: t.position_seconds,
            bar_start_beats: t.bar_start_beats,
            loop_start_beats: loop_start,
            loop_end_beats: loop_end,
        }
    }

    fn fill_buffers(&mut self, io: &mut ProcessIo<'_>) {
        let silence = self.silence.as_mut_ptr();
        self.in_buffers.clear();
        for (p, ptrs) in self.in_ptrs.iter_mut().enumerate() {
            for (c, slot) in ptrs.iter_mut().enumerate() {
                // CLAP's input buffers are `float**` too; a plugin does not write its inputs.
                *slot = io
                    .inputs
                    .get(p)
                    .and_then(|i| i.channels.get(c))
                    .map_or(silence, |s| s.as_ptr() as *mut f32);
            }
            self.in_buffers.push(clap_audio_buffer {
                data32: ptrs.as_mut_ptr(),
                data64: std::ptr::null_mut(),
                channel_count: ptrs.len() as u32,
                latency: 0,
                constant_mask: 0,
            });
        }
        self.out_buffers.clear();
        let mut scratch = self.scratch.iter_mut();
        for (p, ptrs) in self.out_ptrs.iter_mut().enumerate() {
            for (c, slot) in ptrs.iter_mut().enumerate() {
                let extra = scratch.next().map_or(silence, |s| s.as_mut_ptr());
                *slot = match io.outputs.get_mut(p).and_then(|o| o.channels.get_mut(c)) {
                    Some(ch) => ch.as_mut_ptr(),
                    None => extra,
                };
            }
            self.out_buffers.push(clap_audio_buffer {
                data32: ptrs.as_mut_ptr(),
                data64: std::ptr::null_mut(),
                channel_count: ptrs.len() as u32,
                latency: 0,
                constant_mask: 0,
            });
        }
    }
}

impl PluginProcessor for ClapProcessor {
    fn process(&mut self, io: &mut ProcessIo<'_>) -> ProcessStatus {
        // Recorded first: from here on this thread is the audio thread.
        self.ctx.note_audio_thread();
        let plugin = unsafe { &*self.plugin };
        if !self.started.load(Ordering::Acquire) && !self.refused {
            // `start_processing` is [audio-thread], so it happens here, lazily, rather than at
            // activation on the main thread. No start_processing at all: always processing.
            let ok = plugin
                .start_processing
                .is_none_or(|f| unsafe { f(self.plugin) });
            self.started.store(ok, Ordering::Release);
            self.refused = !ok;
        }
        if !self.started.load(Ordering::Acquire) || io.frames > self.max_frames {
            Self::pass_through(io);
            return ProcessStatus::Continue;
        }
        let Some(process) = plugin.process else {
            Self::pass_through(io);
            return ProcessStatus::Continue;
        };
        // The person's moves first, at time 0, then the engine's events in their own order: the
        // list stays sorted by time, as CLAP requires, without anything sorting it.
        self.in_events.clear();
        let (params, events) = (&self.params, &mut self.in_events);
        params.drain_pending(|i, v| events.param_value(0, params.clap_id(i), params.cookies[i], v));
        for e in io.events_in.as_slice() {
            events.push_engine(e, self.dialects, params);
        }
        self.fill_buffers(io);
        let transport = Self::transport(io.transport);
        let steady_time = io.steady_time as i64;
        // `transport/1`: the same positions before CLAP's fixed point rounds them, so a Zonus device
        // is told the engine's own `f64` (a beat grid would otherwise land a sample away).
        // SAFETY: the audio-thread role, and the plugin's `process` is not running yet.
        unsafe {
            self.ctx
                .set_exact_transport(Self::exact_transport(io.transport, steady_time))
        };
        let params = self.params.clone();
        let mut out = OutputEvents {
            out: Some(&mut *io.events_out),
            params: &params,
            frames: io.frames as u32,
        };
        let out_api = out.api();
        let p = clap_process {
            steady_time,
            frames_count: io.frames as u32,
            transport: &transport,
            audio_inputs: if self.in_buffers.is_empty() {
                std::ptr::null()
            } else {
                self.in_buffers.as_ptr()
            },
            audio_outputs: if self.out_buffers.is_empty() {
                std::ptr::null_mut()
            } else {
                self.out_buffers.as_mut_ptr()
            },
            audio_inputs_count: self.in_buffers.len() as u32,
            audio_outputs_count: self.out_buffers.len() as u32,
            in_events: self.in_events.api(),
            out_events: &out_api,
        };
        let status = unsafe { process(self.plugin, &p) };
        match status as u32 {
            CLAP_PROCESS_ERROR => {
                // An errored block has undefined contents; passing them on is worse than silence.
                for o in io.outputs.iter_mut() {
                    for ch in o.channels.iter_mut() {
                        ch[..io.frames].fill(0.0);
                    }
                }
                ProcessStatus::Error
            }
            CLAP_PROCESS_SLEEP => ProcessStatus::Sleep,
            _ => ProcessStatus::Continue,
        }
    }

    fn reset(&mut self) {
        // The processor's, like `process`: the thread calling it is the audio thread, also
        // before the first block (the offline render resets on its own thread first).
        self.ctx.note_audio_thread();
        let plugin = unsafe { &*self.plugin };
        if let Some(reset) = plugin.reset {
            unsafe { reset(self.plugin) };
        }
    }
}
