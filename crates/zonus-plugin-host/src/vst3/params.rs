//! A VST3 instance's parameters: their plain view (the API's), the conversions the audio thread
//! may use, and the lock-free paths of values between the threads (as the CLAP host's table).
//!
//! VST3 carries normalised values everywhere; plain values come from the controller
//! (`normalizedParamToPlain`), a main-thread call. So each parameter's curve is sampled once on the
//! main thread, and the audio thread converts through it: exact for the linear mappings almost
//! every plugin uses, close for the rest.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use vst3::Steinberg::Vst::*;
use vst3::{ComRef, Steinberg::*};
use zonus_plugin_api::{ParamFlags, ParamId, ParamInfo};

const SAMPLES: usize = 257;

pub(crate) struct Vst3Params {
    pub infos: Vec<ParamInfo>,
    by_id: Vec<(ParamID, usize)>,
    curves: Vec<[f64; SAMPLES]>,
    pending: Vec<AtomicU64>,
    dirty: Vec<AtomicBool>,
    any_dirty: AtomicBool,
    from_plugin: Vec<AtomicU64>,
    changed: Vec<AtomicBool>,
    any_changed: AtomicBool,
}

pub(crate) fn wtext(s: &[TChar]) -> String {
    let v: Vec<u16> = s.iter().take_while(|c| **c != 0).copied().collect();
    String::from_utf16_lossy(&v)
}

impl Vst3Params {
    /// Reads every parameter the controller declares, leaving out the hidden ones (not for
    /// people). Main thread.
    pub fn read(controller: Option<ComRef<'_, IEditController>>) -> Self {
        let mut infos = Vec::new();
        let mut curves = Vec::new();
        if let Some(c) = controller {
            for i in 0..unsafe { c.getParameterCount() } {
                let mut p: ParameterInfo = unsafe { std::mem::zeroed() };
                if unsafe { c.getParameterInfo(i, &mut p) } != kResultOk {
                    continue;
                }
                let flag = |f: i32| p.flags & f != 0;
                if flag(ParameterInfo_::ParameterFlags_::kIsHidden) {
                    continue;
                }
                let mut curve = [0.0; SAMPLES];
                for (k, v) in curve.iter_mut().enumerate() {
                    *v = unsafe { c.normalizedParamToPlain(p.id, k as f64 / (SAMPLES - 1) as f64) };
                }
                let title = wtext(&p.title);
                infos.push(ParamInfo {
                    id: ParamId(p.id),
                    key: p.id.to_string(),
                    name: if title.is_empty() {
                        format!("Parameter {}", i + 1)
                    } else {
                        title
                    },
                    module: String::new(),
                    min: curve[0],
                    max: curve[SAMPLES - 1],
                    default: unsafe { c.normalizedParamToPlain(p.id, p.defaultNormalizedValue) },
                    flags: ParamFlags {
                        automatable: flag(ParameterInfo_::ParameterFlags_::kCanAutomate),
                        stepped: p.stepCount > 0,
                        bypass: flag(ParameterInfo_::ParameterFlags_::kIsBypass),
                        hidden: false,
                        read_only: flag(ParameterInfo_::ParameterFlags_::kIsReadOnly),
                    },
                });
                curves.push(curve);
            }
        }
        let n = infos.len();
        let mut by_id: Vec<(ParamID, usize)> =
            infos.iter().enumerate().map(|(i, p)| (p.id.0, i)).collect();
        by_id.sort_unstable();
        let atomics = || (0..n).map(|_| AtomicU64::new(0)).collect::<Vec<_>>();
        let flags = || (0..n).map(|_| AtomicBool::new(false)).collect::<Vec<_>>();
        Self {
            infos,
            by_id,
            curves,
            pending: atomics(),
            dirty: flags(),
            any_dirty: AtomicBool::new(false),
            from_plugin: atomics(),
            changed: flags(),
            any_changed: AtomicBool::new(false),
        }
    }

    pub fn index_of(&self, id: ParamID) -> Option<usize> {
        self.by_id
            .binary_search_by_key(&id, |e| e.0)
            .ok()
            .map(|i| self.by_id[i].1)
    }

    /// Plain from normalised, through the sampled curve.
    pub fn to_plain(&self, index: usize, normalised: f64) -> f64 {
        let c = &self.curves[index];
        let x = normalised.clamp(0.0, 1.0) * (SAMPLES - 1) as f64;
        let k = (x.floor() as usize).min(SAMPLES - 2);
        c[k] + (c[k + 1] - c[k]) * (x - k as f64)
    }

    /// Normalised from plain, through the sampled curve (rising or falling).
    pub fn to_normalised(&self, index: usize, plain: f64) -> f64 {
        let c = &self.curves[index];
        let rising = c[SAMPLES - 1] >= c[0];
        let below = |v: f64| if rising { v < plain } else { v > plain };
        let k = c.partition_point(|v| below(*v));
        if k == 0 {
            return 0.0;
        }
        if k >= SAMPLES {
            return 1.0;
        }
        let (a, b) = (c[k - 1], c[k]);
        let t = if b == a { 0.0 } else { (plain - a) / (b - a) };
        ((k - 1) as f64 + t.clamp(0.0, 1.0)) / (SAMPLES - 1) as f64
    }

    pub fn set_pending(&self, index: usize, normalised: f64) {
        self.pending[index].store(normalised.to_bits(), Ordering::Relaxed);
        self.dirty[index].store(true, Ordering::Release);
        self.any_dirty.store(true, Ordering::Release);
    }

    /// `f(id, normalised)` for every pending value. Allocation-free.
    pub fn drain_pending(&self, mut f: impl FnMut(ParamID, f64)) {
        if !self.any_dirty.swap(false, Ordering::AcqRel) {
            return;
        }
        for (i, d) in self.dirty.iter().enumerate() {
            if d.swap(false, Ordering::AcqRel) {
                f(
                    self.infos[i].id.0,
                    f64::from_bits(self.pending[i].load(Ordering::Relaxed)),
                );
            }
        }
    }

    pub fn plugin_set(&self, index: usize, normalised: f64) {
        self.from_plugin[index].store(normalised.to_bits(), Ordering::Relaxed);
        self.changed[index].store(true, Ordering::Release);
        self.any_changed.store(true, Ordering::Release);
    }

    /// `f(index, normalised)` for every value the processor reported since the last call.
    pub fn drain_changed(&self, mut f: impl FnMut(usize, f64)) {
        if !self.any_changed.swap(false, Ordering::AcqRel) {
            return;
        }
        for i in 0..self.infos.len() {
            if self.changed[i].swap(false, Ordering::AcqRel) {
                f(
                    i,
                    f64::from_bits(self.from_plugin[i].load(Ordering::Relaxed)),
                );
            }
        }
    }
}
