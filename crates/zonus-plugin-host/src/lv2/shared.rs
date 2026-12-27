//! What the main thread and the audio thread share about one plug-in: its control values (ports
//! and `patch:writable` properties), the run lock, the latency it reports, and the queues of the
//! UI's atoms in both directions.

use super::params::PatchParam;
use super::ports::Port;
use super::ring::Ring;
use std::cell::UnsafeCell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// One control port's value. The audio thread owns `buf` (the plug-in reads it in `run`); the
/// main thread publishes into `value` and raises `dirty`, the audio thread copies it at the top
/// of the next block, and reports output controls back through `value`.
pub(crate) struct Cell {
    buf: UnsafeCell<f32>,
    value: AtomicU32,
    dirty: AtomicBool,
}

unsafe impl Sync for Cell {}

/// One `patch:writable` property's value: what the host last set or the plug-in last said.
/// `dirty`: the main thread set it, a `patch:Set` is due; `heard`: the plug-in changed it.
pub(crate) struct PatchCell {
    value: AtomicU32,
    dirty: AtomicBool,
    heard: AtomicBool,
}

pub(crate) struct Shared {
    /// By port index; only control ports' are used.
    cells: Box<[Cell]>,
    patch: Box<[PatchCell]>,
    /// Held by the audio thread around `run`, and by the main thread around anything the LV2
    /// threading rules keep apart from `run` (state, instantiation).
    pub run_lock: Mutex<()>,
    pub latency: AtomicU32,
    /// A `patch:Get` is due: the host does not know the properties' values (a state was loaded).
    pub ask_patch: AtomicBool,
    /// The UI's atoms for the plug-in's atom inputs: `[port u32][atom]` (UI → audio thread).
    pub ui_in: Ring,
    /// The plug-in's output atoms for the UI, while one is open (audio thread → UI).
    pub ui_out: Ring,
    pub ui_open: AtomicBool,
}

impl Shared {
    pub fn new(ports: &[Port], patch: &[PatchParam], rate: f64) -> Shared {
        let cells = ports
            .iter()
            .map(|p| {
                let v = p.default_at(rate);
                Cell {
                    buf: UnsafeCell::new(v),
                    value: AtomicU32::new(v.to_bits()),
                    dirty: AtomicBool::new(false),
                }
            })
            .collect();
        let patch = patch
            .iter()
            .map(|p| PatchCell {
                value: AtomicU32::new((p.control.range(rate).2 as f32).to_bits()),
                dirty: AtomicBool::new(false),
                heard: AtomicBool::new(false),
            })
            .collect();
        Shared {
            cells,
            patch,
            run_lock: Mutex::new(()),
            latency: AtomicU32::new(0),
            ask_patch: AtomicBool::new(false),
            ui_in: Ring::new(),
            ui_out: Ring::new(),
            ui_open: AtomicBool::new(false),
        }
    }

    pub fn value(&self, i: usize) -> f32 {
        f32::from_bits(self.cells[i].value.load(Ordering::Acquire))
    }

    /// From the main thread: reaches the plug-in at the top of the next block.
    pub fn set(&self, i: usize, v: f32) {
        let c = &self.cells[i];
        c.value.store(v.to_bits(), Ordering::Release);
        c.dirty.store(true, Ordering::Release);
    }

    /// On the audio thread: a pending main-thread value into the port.
    pub fn apply_pending(&self, i: usize) {
        let c = &self.cells[i];
        if c.dirty.swap(false, Ordering::AcqRel) {
            unsafe { *c.buf.get() = f32::from_bits(c.value.load(Ordering::Acquire)) };
        }
    }

    /// On the audio thread: a block event's value, into the port and the shared value.
    pub fn set_now(&self, i: usize, v: f32) {
        let c = &self.cells[i];
        unsafe { *c.buf.get() = v };
        c.value.store(v.to_bits(), Ordering::Release);
    }

    /// On the audio thread, after `run`: what an output control holds.
    pub fn publish(&self, i: usize) -> f32 {
        let c = &self.cells[i];
        let v = unsafe { *c.buf.get() };
        c.value.store(v.to_bits(), Ordering::Release);
        v
    }

    /// Every port's buffer takes the shared value (before the plug-in runs, nothing concurrent).
    pub fn sync_all(&self) {
        for c in self.cells.iter() {
            unsafe { *c.buf.get() = f32::from_bits(c.value.load(Ordering::Acquire)) };
            c.dirty.store(false, Ordering::Release);
        }
    }

    pub fn buf(&self, i: usize) -> *mut f32 {
        self.cells[i].buf.get()
    }

    pub fn patch_value(&self, k: usize) -> f32 {
        f32::from_bits(self.patch[k].value.load(Ordering::Acquire))
    }

    /// From the main thread: a `patch:Set` at the top of the next block.
    pub fn set_patch(&self, k: usize, v: f32) {
        let c = &self.patch[k];
        c.value.store(v.to_bits(), Ordering::Release);
        c.dirty.store(true, Ordering::Release);
    }

    /// On the audio thread: the value a main-thread set left due, once.
    pub fn take_patch(&self, k: usize) -> Option<f32> {
        let c = &self.patch[k];
        c.dirty
            .swap(false, Ordering::AcqRel)
            .then(|| f32::from_bits(c.value.load(Ordering::Acquire)))
    }

    /// On the audio thread: a block event's value, sent now.
    pub fn patch_now(&self, k: usize, v: f32) {
        self.patch[k].value.store(v.to_bits(), Ordering::Release);
    }

    /// On the audio thread: the plug-in said `patch:Set` itself.
    pub fn patch_heard(&self, k: usize, v: f32) {
        let c = &self.patch[k];
        if c.value.swap(v.to_bits(), Ordering::AcqRel) != v.to_bits() {
            c.heard.store(true, Ordering::Release);
        }
    }

    /// On the main thread: the properties the plug-in changed since the last call.
    pub fn take_heard(&self) -> impl Iterator<Item = (usize, f32)> + '_ {
        self.patch
            .iter()
            .enumerate()
            .filter(|(_, c)| c.heard.swap(false, Ordering::AcqRel))
            .map(|(k, c)| (k, f32::from_bits(c.value.load(Ordering::Acquire))))
    }
}
