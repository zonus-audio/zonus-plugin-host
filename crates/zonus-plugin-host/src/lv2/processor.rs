//! The audio-thread half: buffers allocated at activation, the block split at its parameter
//! events' frames (a control port is read once per `run`, so a value changes the sound exactly
//! where it is due), each part's events written as atom sequences (MIDI, the transport,
//! `patch:Set`, the UI's atoms), `run`, and the plug-in's output read back. Nothing here
//! allocates or blocks; the run lock is only tried.

use super::events::{self, Told, Urids};
use super::live::{Live, Shared};
use super::params::{PatchParam, decode, encode};
use super::ports::{Kind, Port};
use super::ring::{MAX_MESSAGE, RING_BYTES};
use super::worker::Worker;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use zonus_lv2_sys::atom::{SequenceWriter, object_properties, sequence_events};
use zonus_lv2_sys::*;
use zonus_plugin_api::*;

/// Each atom port's buffer, unless the plug-in asks for more (`rsz:minimumSize`).
pub(crate) const ATOM_BYTES: usize = 8192;

/// The most parts one block is split into; later events share the last part.
const MAX_PARTS: usize = 64;

/// Atom buffers as 64-bit words: atoms are 8-aligned.
struct AtomBuf {
    port: u32,
    words: Vec<u64>,
    midi: bool,
    time: bool,
}

impl AtomBuf {
    fn new(port: &Port) -> Self {
        let bytes = port.min_size.max(ATOM_BYTES);
        let (midi, time) = match port.kind {
            Kind::AtomIn { midi, time } => (midi, time),
            Kind::AtomOut { midi } => (midi, false),
            _ => (false, false),
        };
        Self {
            port: port.index,
            words: vec![0; bytes.div_ceil(8)],
            midi,
            time,
        }
    }

    fn ptr(&mut self) -> *mut u8 {
        self.words.as_mut_ptr().cast()
    }

    fn bytes(&self) -> usize {
        self.words.len() * 8
    }
}

/// The live instance as the processor holds it: `Live` is not `Send` (raw pointers), but the
/// LV2 threading rules say what may be called where, and the run lock keeps the rest apart.
pub(crate) struct LiveCell(pub Live);
unsafe impl Send for LiveCell {}
unsafe impl Sync for LiveCell {}

/// Which atom input gets what.
#[derive(Clone, Copy)]
struct Routes {
    midi: Option<usize>,
    time: Option<usize>,
    /// The control input (`lv2:control`), else the first taking `patch:Message`.
    patch: Option<usize>,
}

pub(crate) struct Lv2Processor {
    pub(crate) live: Arc<LiveCell>,
    shared: Arc<Shared>,
    urids: Urids,
    main_in: Vec<(u32, Vec<f32>)>,
    side_in: Vec<(u32, Vec<f32>)>,
    main_out: Vec<(u32, Vec<f32>)>,
    side_out: Vec<(u32, Vec<f32>)>,
    cv: Vec<(u32, Vec<f32>)>,
    atom_in: Vec<AtomBuf>,
    atom_out: Vec<AtomBuf>,
    routes: Routes,
    control_in: Vec<usize>,
    control_out: Vec<usize>,
    /// The `patch:writable` properties: (URID, value type), by param index after the ports.
    patch: Vec<(u32, u32)>,
    patch_base: u32,
    latency_port: Option<usize>,
    latency_changed: Arc<AtomicBool>,
    told: Option<Told>,
    rate: f64,
    max_frames: usize,
    worker_scratch: Vec<u8>,
    ui_scratch: Vec<u8>,
    /// This block's UI atoms, read off the queue once: `[len u32][message]`…
    ui_staged: Vec<u8>,
    object: Vec<u8>,
    position: Vec<u8>,
    bounds: Vec<usize>,
}

impl Lv2Processor {
    pub fn new(
        live: Arc<LiveCell>,
        shared: Arc<Shared>,
        ports: &[Port],
        patch: &[PatchParam],
        latency_changed: Arc<AtomicBool>,
    ) -> Self {
        let max = live.0.max_frames as usize;
        let audio = |pred: &dyn Fn(Kind) -> bool| -> Vec<(u32, Vec<f32>)> {
            ports
                .iter()
                .filter(|p| pred(p.kind))
                .map(|p| (p.index, vec![0.0f32; max]))
                .collect()
        };
        let inputs: Vec<&Port> = ports
            .iter()
            .filter(|p| matches!(p.kind, Kind::AtomIn { .. }))
            .collect();
        let atom_in: Vec<AtomBuf> = inputs.iter().map(|p| AtomBuf::new(p)).collect();
        let routes = Routes {
            midi: atom_in.iter().position(|a| a.midi),
            time: atom_in.iter().position(|a| a.time),
            patch: inputs
                .iter()
                .position(|p| p.control_input)
                .or_else(|| inputs.iter().position(|p| p.patch)),
        };
        let indices = |k: Kind| -> Vec<usize> {
            ports
                .iter()
                .filter(|p| p.kind == k)
                .map(|p| p.index as usize)
                .collect()
        };
        let mut me = Self {
            rate: live.0.rate,
            max_frames: max,
            urids: Urids::new(),
            main_in: audio(&|k| k == Kind::AudioIn { side: false }),
            side_in: audio(&|k| k == Kind::AudioIn { side: true }),
            main_out: audio(&|k| k == Kind::AudioOut { side: false }),
            side_out: audio(&|k| k == Kind::AudioOut { side: true }),
            cv: audio(&|k| matches!(k, Kind::CvIn | Kind::CvOut)),
            atom_in,
            atom_out: ports
                .iter()
                .filter(|p| matches!(p.kind, Kind::AtomOut { .. }))
                .map(AtomBuf::new)
                .collect(),
            routes,
            control_in: indices(Kind::ControlIn),
            control_out: indices(Kind::ControlOut),
            patch: patch.iter().map(|p| (p.urid, p.kind)).collect(),
            patch_base: ports.len() as u32,
            latency_port: ports
                .iter()
                .find(|p| p.kind == Kind::ControlOut && p.latency)
                .map(|p| p.index as usize),
            latency_changed,
            told: None,
            worker_scratch: Worker::scratch(),
            ui_scratch: vec![0; MAX_MESSAGE],
            ui_staged: Vec::with_capacity(RING_BYTES as usize),
            object: vec![0; 256],
            position: vec![0; 256],
            bounds: Vec::with_capacity(MAX_PARTS + 1),
            live,
            shared,
        };
        me.connect_audio(0);
        let live = &me.live.0;
        for a in me.atom_in.iter_mut().chain(me.atom_out.iter_mut()) {
            let p = a.ptr();
            live.connect(a.port, p.cast());
        }
        me
    }

    /// Audio and CV ports at `offset` frames into their buffers (a part of a split block).
    fn connect_audio(&mut self, offset: usize) {
        let live = &self.live.0;
        for set in [
            &mut self.main_in,
            &mut self.side_in,
            &mut self.main_out,
            &mut self.side_out,
            &mut self.cv,
        ] {
            for (port, b) in set.iter_mut() {
                live.connect(*port, unsafe { b.as_mut_ptr().add(offset) }.cast());
            }
        }
    }

    /// The parts' bounds: 0, each parameter event's frame, the block's end.
    fn split(&mut self, io: &ProcessIo<'_>, n: usize) {
        self.bounds.clear();
        self.bounds.push(0);
        for e in io.events_in.as_slice() {
            let t = e.time as usize;
            if matches!(e.kind, EventKind::ParamValue { .. })
                && t > *self.bounds.last().unwrap()
                && t < n
                && self.bounds.len() < MAX_PARTS
            {
                self.bounds.push(t);
            }
        }
        self.bounds.push(n);
    }

    /// A `patch:Set` of property `k` to `v` at the part's top.
    fn push_patch(&mut self, k: usize, v: f32, w: &mut SequenceWriter) {
        let (urid, kind) = self.patch[k];
        let mut value = [0u8; 8];
        let (kind, len) = encode(kind, v, &mut value);
        let n = events::patch_set(&self.urids, urid, kind, &value[..len], &mut self.object);
        w.push(0, self.urids.object, &self.object[..n]);
    }

    /// The parameter events that start the part `start..end` (the first part takes every event
    /// before the first split): into the ports, or as `patch:Set`s into `w`.
    fn apply_values(
        &mut self,
        io: &ProcessIo<'_>,
        start: usize,
        end: usize,
        mut w: Option<&mut SequenceWriter>,
    ) {
        for e in io.events_in.as_slice() {
            let EventKind::ParamValue { id, value } = e.kind else {
                continue;
            };
            let t = e.time as usize;
            if !(if start == 0 { t < end } else { t == start }) {
                continue;
            }
            if self.control_in.contains(&(id.0 as usize)) {
                self.shared.set_now(id.0 as usize, value as f32);
            } else if let Some(k) = id.0.checked_sub(self.patch_base).map(|k| k as usize)
                && k < self.patch.len()
            {
                self.shared.patch_now(k, value as f32);
                if let Some(w) = w.as_deref_mut() {
                    self.push_patch(k, value as f32, w);
                }
            }
        }
    }

    /// Every atom input's sequence for the part `start..end`.
    fn write_part(&mut self, io: &ProcessIo<'_>, start: usize, end: usize) {
        let first = start == 0;
        let position = if first && self.routes.time.is_some() {
            events::position(
                &self.urids,
                &mut self.told,
                io.transport,
                io.frames,
                self.rate,
                &mut self.position,
            )
        } else {
            None
        };
        let routes = self.routes;
        let n = io.frames.min(self.max_frames);
        for k in 0..self.atom_in.len() {
            let cap = self.atom_in[k].bytes();
            let ptr = self.atom_in[k].ptr();
            let mut w = unsafe { SequenceWriter::new(ptr, cap, self.urids.sequence) };
            if Some(k) == routes.time
                && let Some(len) = position
            {
                w.push(0, self.urids.object, &self.position[..len]);
            }
            if Some(k) == routes.patch {
                if first {
                    for i in 0..self.patch.len() {
                        if let Some(v) = self.shared.take_patch(i) {
                            self.push_patch(i, v, &mut w);
                        }
                    }
                    if self.shared.ask_patch.swap(false, Ordering::AcqRel) {
                        let len = events::patch_get(&self.urids, &mut self.object);
                        w.push(0, self.urids.object, &self.object[..len]);
                    }
                }
                self.apply_values(io, start, end, Some(&mut w));
            }
            if first {
                self.write_ui_atoms(k, &mut w);
            }
            if Some(k) == routes.midi {
                for e in io.events_in.as_slice() {
                    let t = (e.time as usize).min(n.saturating_sub(1));
                    if t < start || t >= end {
                        continue;
                    }
                    if let Some((bytes, len)) = events::midi_of(&e.kind) {
                        w.push((t - start) as i64, self.urids.midi, &bytes[..len]);
                    }
                }
            }
        }
        if routes.patch.is_none() {
            self.apply_values(io, start, end, None);
        }
    }

    /// The UI's atoms off their queue, once per block (every input takes its own from here).
    fn stage_ui_atoms(&mut self) {
        self.ui_staged.clear();
        while let Some(msg) = self.shared.ui_in.read(&mut self.ui_scratch) {
            if self.ui_staged.len() + 4 + msg.len() <= self.ui_staged.capacity() {
                self.ui_staged
                    .extend_from_slice(&(msg.len() as u32).to_ne_bytes());
                self.ui_staged.extend_from_slice(msg);
            }
        }
    }

    /// The UI's atoms for input `k` (`[port][size][type][body]`), at the block's top.
    fn write_ui_atoms(&mut self, k: usize, w: &mut SequenceWriter) {
        let port = self.atom_in[k].port;
        let s = &self.ui_staged;
        let mut i = 0;
        while i + 4 <= s.len() {
            let len = u32::from_ne_bytes(s[i..i + 4].try_into().unwrap()) as usize;
            let msg = &s[i + 4..(i + 4 + len).min(s.len())];
            i += 4 + len;
            if msg.len() < 12 {
                continue;
            }
            let word = |j: usize| u32::from_ne_bytes(msg[j..j + 4].try_into().unwrap());
            let (to, size, kind) = (word(0), word(4) as usize, word(8));
            if to == port && msg.len() >= 12 + size {
                w.push(0, kind, &msg[12..12 + size]);
            }
        }
    }

    /// The plug-in's output for the part starting at `start`: notes and MIDI as events,
    /// `patch:Set`s as heard values, every atom for the UI when one is open.
    fn read_part(&mut self, io: &mut ProcessIo<'_>, start: usize) {
        let ui = self.shared.ui_open.load(Ordering::Acquire);
        for a in self.atom_out.iter() {
            let seq = a.words.as_ptr() as *const LV2_Atom_Sequence;
            if unsafe { (*seq).atom.type_ } != self.urids.sequence {
                continue;
            }
            for (t, kind, body) in unsafe { sequence_events(seq) } {
                let time = (start as i64 + t).clamp(0, io.frames as i64) as u32;
                if kind == self.urids.midi && a.midi && !body.is_empty() {
                    io.events_out.push(Event {
                        time,
                        kind: events::event_of(body),
                    });
                } else if kind == self.urids.object || kind == self.urids.blank {
                    let (otype, props) = object_properties(body);
                    if let Some((property, vkind, v)) =
                        events::read_patch_set(&self.urids, otype, props)
                        && let Some(k) = self.patch.iter().position(|p| p.0 == property)
                        && let Some(value) = decode(vkind, v)
                    {
                        self.shared.patch_heard(k, value);
                    }
                }
                if ui {
                    let mut head = [0u8; 12];
                    head[0..4].copy_from_slice(&a.port.to_ne_bytes());
                    head[4..8].copy_from_slice(&(body.len() as u32).to_ne_bytes());
                    head[8..12].copy_from_slice(&kind.to_ne_bytes());
                    self.shared.ui_out.write2(&head, body);
                }
            }
        }
    }
}

fn copy_in(dst: &mut [(u32, Vec<f32>)], src: Option<&PortBuffers<'_>>, n: usize) {
    for (c, (_, buf)) in dst.iter_mut().enumerate() {
        match src.and_then(|s| s.channels.get(c)) {
            Some(ch) if ch.len() >= n => buf[..n].copy_from_slice(&ch[..n]),
            _ => buf[..n].fill(0.0),
        }
    }
}

fn copy_out(src: &[(u32, Vec<f32>)], dst: Option<&mut PortBuffersMut<'_>>, n: usize) {
    let Some(dst) = dst else { return };
    for (c, ch) in dst.channels.iter_mut().enumerate() {
        let m = n.min(ch.len());
        match src.get(c) {
            Some((_, buf)) => ch[..m].copy_from_slice(&buf[..m]),
            None => ch[..m].fill(0.0),
        }
    }
}

impl PluginProcessor for Lv2Processor {
    fn process(&mut self, io: &mut ProcessIo<'_>) -> ProcessStatus {
        let shared = Arc::clone(&self.shared);
        let Ok(_run) = shared.run_lock.try_lock() else {
            // The main thread holds the plug-in (state); this block is silent.
            for o in io.outputs.iter_mut() {
                for ch in o.channels.iter_mut() {
                    ch.fill(0.0);
                }
            }
            return ProcessStatus::Continue;
        };
        let n = io.frames.min(self.max_frames);
        for &i in &self.control_in {
            shared.apply_pending(i);
        }
        // Ports follow the layout `audio_ports` reports: main first, then the sidechain.
        let side_slot = usize::from(!self.main_in.is_empty());
        copy_in(&mut self.main_in, io.inputs.first(), n);
        copy_in(&mut self.side_in, io.inputs.get(side_slot), n);
        self.split(io, n);
        self.stage_ui_atoms();
        for part in 0..self.bounds.len() - 1 {
            let (start, end) = (self.bounds[part], self.bounds[part + 1]);
            if end <= start {
                continue;
            }
            self.connect_audio(start);
            self.write_part(io, start, end);
            for a in self.atom_out.iter_mut() {
                let cap = a.bytes() - std::mem::size_of::<LV2_Atom>();
                let head = a.ptr() as *mut LV2_Atom;
                unsafe {
                    (*head).size = cap as u32;
                    (*head).type_ = self.urids.chunk;
                }
            }
            let live = &self.live.0;
            live.run((end - start) as u32);
            live.worker.deliver(live.handle(), &mut self.worker_scratch);
            self.read_part(io, start);
        }
        copy_out(&self.main_out, io.outputs.first_mut(), n);
        if !self.side_out.is_empty() {
            copy_out(&self.side_out, io.outputs.get_mut(1), n);
        }
        io.events_out.sort_by_time();
        for &i in &self.control_out {
            let v = shared.publish(i);
            if Some(i) == self.latency_port {
                let frames = v.max(0.0).round() as u32;
                if shared.latency.swap(frames, Ordering::AcqRel) != frames {
                    self.latency_changed.store(true, Ordering::Release);
                }
            }
        }
        ProcessStatus::Continue
    }

    fn reset(&mut self) {
        self.told = None;
    }
}
