//! One running plug-in: the lilv instance, the features it was given, its worker.

use super::ports::{Kind, Port};
pub(crate) use super::shared::Shared;
use super::urid::{as_data, map, map_feature, unmap_feature};
use super::worker::Worker;
use std::ffi::{CStr, c_char, c_void};
use zonus_lv2_sys::*;
use zonus_plugin_api::{PluginError, PluginResult};

/// The values behind the `options:options` feature.
struct OptionValues {
    min_block: i32,
    max_block: i32,
    nominal_block: i32,
    sequence_size: i32,
    rate: f32,
}

/// The features one instance was given; boxed, so every pointer in it stays put.
struct HostFeatures {
    values: OptionValues,
    options: Vec<LV2_Options_Option>,
    log: LV2_Log_Log,
    log_storage: [*mut c_void; 2],
    list: Vec<LV2_Feature>,
    ptrs: Vec<*const LV2_Feature>,
}

/// The features this host offers; a plug-in that requires one not here is refused.
pub(crate) const SUPPORTED: [&[u8]; 9] = [
    LV2_URID__map,
    LV2_URID__unmap,
    LV2_OPTIONS__options,
    LV2_BUF_SIZE__boundedBlockLength,
    LV2_WORKER__schedule,
    LV2_LOG__log,
    LV2_STATE__loadDefaultState,
    LV2_CORE__isLive,
    LV2_CORE__inPlaceBroken,
];

unsafe extern "C" fn log_sink(_: *mut c_void, kind: LV2_URID, message: *const c_char) {
    // Errors and warnings only; a plug-in's notes and traces would flood the console.
    if kind == map(LV2_LOG__Error) || kind == map(LV2_LOG__Warning) {
        let m = unsafe { CStr::from_ptr(message) }.to_string_lossy();
        eprint!("[lv2] {m}");
    }
}

fn feature(uri: &'static [u8], data: *mut c_void) -> LV2_Feature {
    LV2_Feature {
        URI: uri.as_ptr().cast(),
        data,
    }
}

impl HostFeatures {
    fn new(
        rate: f64,
        min_block: u32,
        max_block: u32,
        sequence_size: usize,
        worker: &Worker,
    ) -> Box<Self> {
        let mut f = Box::new(HostFeatures {
            values: OptionValues {
                min_block: min_block as i32,
                max_block: max_block as i32,
                nominal_block: max_block as i32,
                sequence_size: sequence_size as i32,
                rate: rate as f32,
            },
            options: Vec::new(),
            log: LV2_Log_Log {
                handle: std::ptr::null_mut(),
                printf: None,
                vprintf: None,
            },
            log_storage: [std::ptr::null_mut(); 2],
            list: Vec::new(),
            ptrs: Vec::new(),
        });
        let int = map(LV2_ATOM__Int);
        let v = &f.values;
        let opt = |key: &'static [u8], kind: LV2_URID, value: *const c_void| LV2_Options_Option {
            context: LV2_OPTIONS_INSTANCE,
            subject: 0,
            key: map(key),
            size: 4,
            type_: kind,
            value,
        };
        let options = vec![
            opt(
                LV2_BUF_SIZE__minBlockLength,
                int,
                (&v.min_block as *const i32).cast(),
            ),
            opt(
                LV2_BUF_SIZE__maxBlockLength,
                int,
                (&v.max_block as *const i32).cast(),
            ),
            opt(
                LV2_BUF_SIZE__nominalBlockLength,
                int,
                (&v.nominal_block as *const i32).cast(),
            ),
            opt(
                LV2_BUF_SIZE__sequenceSize,
                int,
                (&v.sequence_size as *const i32).cast(),
            ),
            opt(
                LV2_PARAMETERS__sampleRate,
                map(LV2_ATOM__Float),
                (&v.rate as *const f32).cast(),
            ),
            LV2_Options_Option {
                context: LV2_OPTIONS_INSTANCE,
                subject: 0,
                key: 0,
                size: 0,
                type_: 0,
                value: std::ptr::null(),
            },
        ];
        f.options = options;
        let me = &mut *f;
        unsafe {
            zonus_lv2_log_init(
                &mut me.log,
                &mut me.log_storage,
                log_sink,
                std::ptr::null_mut(),
            )
        };
        me.list = vec![
            feature(LV2_URID__map, as_data(map_feature())),
            feature(LV2_URID__unmap, as_data(unmap_feature())),
            feature(LV2_OPTIONS__options, as_data(me.options.as_ptr())),
            feature(LV2_BUF_SIZE__boundedBlockLength, std::ptr::null_mut()),
            feature(LV2_WORKER__schedule, as_data(worker.schedule_feature())),
            feature(LV2_LOG__log, as_data(&me.log)),
            feature(LV2_STATE__loadDefaultState, std::ptr::null_mut()),
        ];
        me.ptrs = me.list.iter().map(|f| f as *const LV2_Feature).collect();
        me.ptrs.push(std::ptr::null());
        f
    }
}

/// A lilv instance and everything it points into.
pub(crate) struct Live {
    instance: *mut LilvInstance,
    pub rate: f64,
    pub max_frames: u32,
    pub worker: Worker,
    features: Box<HostFeatures>,
}

impl Drop for Live {
    fn drop(&mut self) {
        self.worker.stop();
        unsafe { lilv_instance_free(self.instance) };
    }
}

impl Live {
    /// Instantiates and connects the control ports; `sequence_size` is each atom buffer's.
    pub fn new(
        plugin: *const LilvPlugin,
        ports: &[Port],
        shared: &Shared,
        rate: f64,
        min_frames: u32,
        max_frames: u32,
        sequence_size: usize,
    ) -> PluginResult<Live> {
        let worker = Worker::new();
        let features = HostFeatures::new(rate, min_frames, max_frames, sequence_size, &worker);
        let instance = unsafe { lilv_plugin_instantiate(plugin, rate, features.ptrs.as_ptr()) };
        if instance.is_null() {
            return Err(PluginError::LoadFailed(
                "the plug-in did not instantiate".into(),
            ));
        }
        let mut live = Live {
            instance,
            rate,
            max_frames,
            worker,
            features,
        };
        shared.sync_all();
        for p in ports {
            if matches!(p.kind, Kind::ControlIn | Kind::ControlOut) {
                live.connect(p.index, shared.buf(p.index as usize).cast());
            }
        }
        let iface = live.extension_data(LV2_WORKER__interface) as *const LV2_Worker_Interface;
        let handle = live.handle();
        live.worker.start(handle, iface);
        Ok(live)
    }

    pub fn ptr(&self) -> *mut LilvInstance {
        self.instance
    }

    pub fn features(&self) -> *const *const LV2_Feature {
        self.features.ptrs.as_ptr()
    }

    pub fn descriptor(&self) -> &LV2_Descriptor {
        unsafe { &*(*self.instance).lv2_descriptor }
    }

    pub fn handle(&self) -> LV2_Handle {
        unsafe { (*self.instance).lv2_handle }
    }

    pub fn connect(&self, port: u32, data: *mut c_void) {
        if let Some(f) = self.descriptor().connect_port {
            unsafe { f(self.handle(), port, data) };
        }
    }

    pub fn activate(&self) {
        if let Some(f) = self.descriptor().activate {
            unsafe { f(self.handle()) };
        }
    }

    pub fn deactivate(&self) {
        if let Some(f) = self.descriptor().deactivate {
            unsafe { f(self.handle()) };
        }
    }

    pub fn run(&self, frames: u32) {
        if let Some(f) = self.descriptor().run {
            unsafe { f(self.handle(), frames) };
        }
    }

    pub fn extension_data(&self, uri: &'static [u8]) -> *const c_void {
        match self.descriptor().extension_data {
            Some(f) => unsafe { f(uri.as_ptr().cast()) },
            None => std::ptr::null(),
        }
    }
}
