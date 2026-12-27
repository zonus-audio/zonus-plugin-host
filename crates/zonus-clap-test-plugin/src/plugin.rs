//! One plugin instance and its core callbacks.

use crate::host::Host;
use crate::probe::{self, Counter};
use std::ffi::{CStr, CString, c_char, c_void};
use std::sync::atomic::{AtomicU64, Ordering};
use zonus_clap_sys::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Gain,
    Notes,
    Device,
}

pub const GAIN: clap_id = 10;
pub const MODE: clap_id = 20;
pub const INTERNAL: clap_id = 30;
pub const PEAK: clap_id = 40;
pub const LATENCY: u32 = 7;
pub const TAIL: u32 = 100;

/// A parameter value both threads touch: CLAP lets `get_value` run beside `process`.
#[derive(Default)]
pub struct Value(AtomicU64);

impl Value {
    pub fn new(v: f64) -> Self {
        Self(AtomicU64::new(v.to_bits()))
    }
    pub fn get(&self) -> f64 {
        f64::from_bits(self.0.load(Ordering::Relaxed))
    }
    pub fn set(&self, v: f64) {
        self.0.store(v.to_bits(), Ordering::Relaxed)
    }
}

#[derive(Default)]
pub struct Gui {
    pub created: bool,
    pub width: u32,
    pub height: u32,
    pub timer: Option<clap_id>,
    #[cfg(unix)]
    pub fd: Option<(
        std::os::unix::net::UnixStream,
        std::os::unix::net::UnixStream,
    )>,
}

#[repr(C)]
pub struct Plugin {
    /// First, so a `*const clap_plugin` is a `*const Plugin`.
    pub raw: clap_plugin,
    pub kind: Kind,
    pub host: Host,
    pub gain: Value,
    pub mode: Value,
    pub internal: Value,
    pub peak: Value,
    pub active: bool,
    pub processing: bool,
    pub gui: Gui,
    /// User presets: (name, gain, mode).
    pub user_presets: Vec<(String, f64, f64)>,
    /// Strings handed to the host stay alive here until the call that may invalidate them.
    pub strings: Vec<CString>,
    pub drag_key: CString,
    pub theme_json: String,
    pub theme_revision: u64,
    /// The host's `transport/1` struct, asked for once in `init`; null when it offers none.
    pub exact_transport: *const zonus_clap_ext::clap_zonus_transport,
}

impl Plugin {
    pub fn create(
        kind: Kind,
        desc: &'static clap_plugin_descriptor,
        host: *const clap_host,
    ) -> *const clap_plugin {
        let p = Box::new(Plugin {
            raw: clap_plugin {
                desc,
                plugin_data: std::ptr::null_mut(),
                init: Some(init),
                destroy: Some(destroy),
                activate: Some(activate),
                deactivate: Some(deactivate),
                start_processing: Some(start_processing),
                stop_processing: Some(stop_processing),
                reset: Some(reset),
                process: Some(crate::process::process),
                get_extension: Some(get_extension),
                on_main_thread: Some(on_main_thread),
            },
            kind,
            host: Host(host),
            gain: Value::new(1.0),
            mode: Value::new(0.0),
            internal: Value::new(0.0),
            peak: Value::new(0.0),
            active: false,
            processing: false,
            gui: Gui::default(),
            user_presets: Vec::new(),
            strings: Vec::new(),
            drag_key: CString::default(),
            theme_json: String::new(),
            theme_revision: 0,
            exact_transport: std::ptr::null(),
        });
        let raw = Box::into_raw(p);
        unsafe { (*raw).raw.plugin_data = raw.cast() };
        probe::bump(Counter::Created);
        raw.cast()
    }

    /// # Safety
    /// `p` must be a plugin this crate created and has not destroyed.
    pub unsafe fn get<'a>(p: *const clap_plugin) -> &'a mut Plugin {
        unsafe { &mut *(p as *mut Plugin) }
    }

    pub fn is_effect(&self) -> bool {
        self.kind != Kind::Notes
    }

    pub fn keep(&mut self, s: &str) -> *const c_char {
        self.strings.push(CString::new(s).unwrap_or_default());
        self.strings.last().map_or(std::ptr::null(), |c| c.as_ptr())
    }
}

unsafe extern "C" fn init(p: *const clap_plugin) -> bool {
    let me = unsafe { Plugin::get(p) };
    me.host.expect_main("init");
    if let Some(get) = me
        .host
        .ext::<zonus_clap_ext::clap_host_zonus_transport>(zonus_clap_ext::id::TRANSPORT)
        .and_then(|t| t.get)
    {
        me.exact_transport = unsafe { get(me.host.0) };
    }
    if me.kind == Kind::Device {
        crate::zonus::remember_host(me);
        crate::zonus::read_theme(me);
    }
    true
}

unsafe extern "C" fn destroy(p: *const clap_plugin) {
    let me = unsafe { Plugin::get(p) };
    me.host.expect_main("destroy");
    probe::bump(Counter::Destroyed);
    drop(unsafe { Box::from_raw(p as *mut Plugin) });
}

unsafe extern "C" fn activate(p: *const clap_plugin, rate: f64, min: u32, max: u32) -> bool {
    let me = unsafe { Plugin::get(p) };
    me.host.expect_main("activate");
    probe::journal(format!("activate {rate} {min} {max}"));
    if me.active || rate <= 0.0 || max == 0 || min > max {
        return false;
    }
    me.active = true;
    // Both allowed while being activated, and both exercise a host path.
    me.host.latency_changed();
    me.host.request_callback();
    true
}

unsafe extern "C" fn deactivate(p: *const clap_plugin) {
    let me = unsafe { Plugin::get(p) };
    me.host.expect_main("deactivate");
    probe::journal("deactivate".into());
    me.active = false;
}

unsafe extern "C" fn start_processing(p: *const clap_plugin) -> bool {
    let me = unsafe { Plugin::get(p) };
    me.host.expect_audio("start_processing");
    me.processing = true;
    true
}

unsafe extern "C" fn stop_processing(p: *const clap_plugin) {
    let me = unsafe { Plugin::get(p) };
    me.host.expect_audio("stop_processing");
    me.processing = false;
}

unsafe extern "C" fn reset(p: *const clap_plugin) {
    let me = unsafe { Plugin::get(p) };
    me.host.expect_audio("reset");
    me.peak.set(0.0);
}

unsafe extern "C" fn on_main_thread(p: *const clap_plugin) {
    let me = unsafe { Plugin::get(p) };
    me.host.expect_main("on_main_thread");
    probe::bump(Counter::OnMainThread);
}

unsafe extern "C" fn get_extension(p: *const clap_plugin, id: *const c_char) -> *const c_void {
    if id.is_null() {
        return std::ptr::null();
    }
    let me = unsafe { Plugin::get(p) };
    let id = unsafe { CStr::from_ptr(id) };
    crate::exts::find(me.kind, id)
        .or_else(|| {
            (me.kind == Kind::Device)
                .then(|| crate::zonus::find(id))
                .flatten()
        })
        .unwrap_or(std::ptr::null())
}
