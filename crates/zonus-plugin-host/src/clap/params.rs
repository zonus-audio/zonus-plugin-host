//! The parameters of one instance, and the two lock-free paths their values take.
//!
//! **Host to plugin, without a queue and without a capacity to overflow** (as the C++ host): each
//! parameter owns its latest value set from the main thread atomically, and a flag saying it
//! moved. Two turns of one knob before a block collapse into the one value the plugin should end
//! up at, which is what a host wants. They reach the plugin at the top of the next block, or by
//! `flush` when nothing is processing. The engine's own changes (automation) travel inside the
//! block as sample-accurate events instead.
//!
//! **Plugin to host** the same way: what the plugin reported in a block is stored atomically with
//! a flag, and the main thread turns the flags into notifications.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use zonus_clap_sys::*;
use zonus_plugin_api::{ParamFlags, ParamId, ParamInfo};

pub(crate) const GESTURE_BEGIN: u8 = 1;
pub(crate) const GESTURE_END: u8 = 2;

pub(crate) struct ParamTable {
    /// The parameters people see: hidden ones are left out (a plugin marks a parameter hidden to
    /// say it is not for people, an internal exposed so that state round-trips; listing it would
    /// put it in the automation menu, indistinguishable from the ones that mean something).
    pub infos: Vec<ParamInfo>,
    pub cookies: Vec<usize>,
    /// `(clap id, index)`, sorted by id, for lookups on the audio thread without allocating.
    by_id: Vec<(clap_id, usize)>,
    pending: Vec<AtomicU64>,
    dirty: Vec<AtomicBool>,
    any_dirty: AtomicBool,
    from_plugin: Vec<AtomicU64>,
    changed: Vec<AtomicBool>,
    gesture: Vec<AtomicU8>,
    any_changed: AtomicBool,
}

fn name_of(buf: &[std::ffi::c_char]) -> String {
    let bytes: Vec<u8> = buf
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| *c as u8)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

impl ParamTable {
    /// Reads every parameter from the plugin. `key` gives the stable key (the Zonus `param-keys`
    /// extension), `None` for formats without one, where the numeric id as text stands in.
    ///
    /// # Safety
    /// `plugin` and `params` must be valid, on the main thread.
    pub unsafe fn read(
        plugin: *const clap_plugin,
        params: Option<&clap_plugin_params>,
        key: &dyn Fn(clap_id) -> Option<String>,
    ) -> ParamTable {
        let mut rows: Vec<(ParamInfo, usize)> = Vec::new();
        if let Some(p) = params
            && let (Some(count), Some(get_info)) = (p.count, p.get_info)
        {
            for i in 0..unsafe { count(plugin) } {
                let mut info = clap_param_info::default();
                if !unsafe { get_info(plugin, i, &mut info) }
                    || info.flags & CLAP_PARAM_IS_HIDDEN != 0
                {
                    continue;
                }
                let name = name_of(&info.name);
                let flags = ParamFlags {
                    automatable: info.flags & CLAP_PARAM_IS_AUTOMATABLE != 0,
                    stepped: info.flags & CLAP_PARAM_IS_STEPPED != 0,
                    bypass: info.flags & CLAP_PARAM_IS_BYPASS != 0,
                    hidden: false,
                    read_only: info.flags & CLAP_PARAM_IS_READONLY != 0,
                };
                rows.push((
                    ParamInfo {
                        id: ParamId(info.id),
                        key: key(info.id).unwrap_or_else(|| info.id.to_string()),
                        name: if name.is_empty() {
                            format!("Parameter {}", i + 1)
                        } else {
                            name
                        },
                        module: name_of(&info.module),
                        min: info.min_value,
                        max: info.max_value,
                        default: info.default_value,
                        flags,
                    },
                    info.cookie as usize,
                ));
            }
        }
        let n = rows.len();
        let mut by_id: Vec<(clap_id, usize)> = rows
            .iter()
            .enumerate()
            .map(|(i, r)| (r.0.id.0, i))
            .collect();
        by_id.sort_unstable();
        let atomics = |v: u64| (0..n).map(|_| AtomicU64::new(v)).collect::<Vec<_>>();
        let flags = || (0..n).map(|_| AtomicBool::new(false)).collect::<Vec<_>>();
        ParamTable {
            cookies: rows.iter().map(|r| r.1).collect(),
            infos: rows.into_iter().map(|r| r.0).collect(),
            by_id,
            pending: atomics(0),
            dirty: flags(),
            any_dirty: AtomicBool::new(false),
            from_plugin: atomics(0),
            changed: flags(),
            gesture: (0..n).map(|_| AtomicU8::new(0)).collect(),
            any_changed: AtomicBool::new(false),
        }
    }

    pub fn index_of(&self, id: clap_id) -> Option<usize> {
        self.by_id
            .binary_search_by_key(&id, |e| e.0)
            .ok()
            .map(|i| self.by_id[i].1)
    }

    pub fn clap_id(&self, index: usize) -> clap_id {
        self.infos[index].id.0
    }

    /// Main thread: a value set by a person, for the next block or flush.
    pub fn set_pending(&self, index: usize, value: f64) {
        self.pending[index].store(value.to_bits(), Ordering::Relaxed);
        self.dirty[index].store(true, Ordering::Release);
        self.any_dirty.store(true, Ordering::Release);
    }

    /// Takes every pending value, in parameter order: `f(index, value)`. Allocation-free.
    pub fn drain_pending(&self, mut f: impl FnMut(usize, f64)) {
        if !self.any_dirty.swap(false, Ordering::AcqRel) {
            return;
        }
        for (i, d) in self.dirty.iter().enumerate() {
            if d.swap(false, Ordering::AcqRel) {
                f(i, f64::from_bits(self.pending[i].load(Ordering::Relaxed)));
            }
        }
    }

    /// Audio thread (or flush): what the plugin reported.
    pub fn plugin_set(&self, index: usize, value: f64) {
        self.from_plugin[index].store(value.to_bits(), Ordering::Relaxed);
        self.changed[index].store(true, Ordering::Release);
        self.any_changed.store(true, Ordering::Release);
    }

    pub fn plugin_gesture(&self, index: usize, bit: u8) {
        self.gesture[index].fetch_or(bit, Ordering::AcqRel);
        self.any_changed.store(true, Ordering::Release);
    }

    /// Main thread: `f(index, gesture bits, Some(value) if the value moved)`.
    pub fn drain_changed(&self, mut f: impl FnMut(usize, u8, Option<f64>)) {
        if !self.any_changed.swap(false, Ordering::AcqRel) {
            return;
        }
        for i in 0..self.infos.len() {
            let g = self.gesture[i].swap(0, Ordering::AcqRel);
            let v = self.changed[i]
                .swap(false, Ordering::AcqRel)
                .then(|| f64::from_bits(self.from_plugin[i].load(Ordering::Relaxed)));
            if g != 0 || v.is_some() {
                f(i, g, v);
            }
        }
    }
}
