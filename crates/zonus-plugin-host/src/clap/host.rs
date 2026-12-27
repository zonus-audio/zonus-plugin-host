//! The `clap_host` Zonus presents to one plugin, and the host extensions it answers.
//!
//! One per plugin instance, on the heap and never moved: `create_plugin` is handed its address and
//! a plugin may keep it for its whole life.
//!
//! **Requests are recorded, not acted on.** Most host callbacks are `[thread-safe]`, so the audio
//! thread may be the caller, and deactivating a plugin from inside its own `process` is not
//! something to attempt. They set flags the instance turns into notifications on the main thread.

use super::main_state::MainState;
use super::threads;
use std::cell::UnsafeCell;
use std::ffi::{CStr, c_char, c_void};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, Ordering};
use zonus_clap_ext::*;
use zonus_clap_sys::*;

pub(crate) struct HostContext {
    host: clap_host,
    main_thread: u64,
    /// The thread currently allowed to make audio-thread calls; 0 for none.
    audio_thread: AtomicU64,
    /// The plugin, for the thread pool (it calls back into the plugin).
    pub plugin: AtomicPtr<clap_plugin>,
    /// The instance's main-thread state; null until the instance exists and after it is gone.
    main: AtomicPtr<MainState>,
    pub has_theme: bool,
    pub restart_requested: AtomicBool,
    pub process_requested: AtomicBool,
    pub callback_requested: AtomicBool,
    pub latency_changed: AtomicBool,
    pub params_rescan: AtomicU32,
    pub flush_requested: AtomicBool,
    pub state_dirty: AtomicBool,
    /// `width << 32 | height` of the last `request_resize`, 0 for none.
    pub resize_request: AtomicU64,
    pub log_errors: AtomicU32,
    /// What `transport/1` hands the plugin: the block's positions unrounded. Written by the
    /// processor right before each `process` call and read by the plugin inside it, both on the
    /// thread holding the audio-thread role, one after the other.
    exact_transport: UnsafeCell<clap_zonus_transport>,
}

// Every field is atomic or written once before the plugin sees the host, except
// `exact_transport`, which only the audio-thread role touches (see there).
unsafe impl Send for HostContext {}
unsafe impl Sync for HostContext {}

fn ctx<'a>(h: *const clap_host) -> Option<&'a HostContext> {
    unsafe { (h.as_ref()?.host_data as *const HostContext).as_ref() }
}

/// The instance's main-thread state, only when called on the main thread.
fn main_state<'a>(h: *const clap_host) -> Option<&'a mut MainState> {
    let c = ctx(h)?;
    if !c.is_main_thread() {
        return None;
    }
    unsafe { c.main.load(Ordering::Acquire).as_mut() }
}

impl HostContext {
    /// A new context whose main thread is the calling one: the instance is created, used and
    /// dropped there (`PluginInstance` is not `Send`). Built in its final allocation, because the
    /// plugin keeps the address: moving it (a `Box` turned into an `Arc` moves) would leave
    /// `host_data` pointing at freed memory.
    pub fn new(has_theme: bool) -> std::sync::Arc<HostContext> {
        let mut c = std::sync::Arc::new(HostContext {
            host: clap_host {
                clap_version: CLAP_VERSION,
                host_data: std::ptr::null_mut(),
                name: c"Zonus".as_ptr(),
                vendor: c"Zonus".as_ptr(),
                url: c"https://github.com/zonus-audio/zonus".as_ptr(),
                version: c"0.10".as_ptr(),
                get_extension: Some(get_extension),
                request_restart: Some(request_restart),
                request_process: Some(request_process),
                request_callback: Some(request_callback),
            },
            main_thread: threads::current(),
            audio_thread: AtomicU64::new(0),
            plugin: AtomicPtr::new(std::ptr::null_mut()),
            main: AtomicPtr::new(std::ptr::null_mut()),
            has_theme,
            restart_requested: AtomicBool::new(false),
            process_requested: AtomicBool::new(false),
            callback_requested: AtomicBool::new(false),
            latency_changed: AtomicBool::new(false),
            params_rescan: AtomicU32::new(0),
            flush_requested: AtomicBool::new(false),
            state_dirty: AtomicBool::new(false),
            resize_request: AtomicU64::new(0),
            log_errors: AtomicU32::new(0),
            // Never written yet: no call's steady time matches it (`transport/1`).
            exact_transport: UnsafeCell::new(clap_zonus_transport {
                steady_time: i64::MIN,
                ..Default::default()
            }),
        });
        let me = std::sync::Arc::as_ptr(&c);
        if let Some(only) = std::sync::Arc::get_mut(&mut c) {
            only.host.host_data = me as *mut c_void;
        }
        c
    }

    pub fn raw(&self) -> *const clap_host {
        &self.host
    }

    pub fn set_main(&self, m: *mut MainState) {
        self.main.store(m, Ordering::Release);
    }

    pub fn is_main_thread(&self) -> bool {
        threads::current() == self.main_thread
    }

    /// Recorded on the way into every block: from there on this thread is the audio thread, which
    /// makes `start_processing` legal and `is_audio_thread` true for whatever the plugin asks.
    pub fn note_audio_thread(&self) {
        self.audio_thread
            .store(threads::current(), Ordering::Relaxed);
    }

    pub fn is_audio_thread(&self) -> bool {
        self.audio_thread.load(Ordering::Relaxed) == threads::current()
    }

    /// [audio-thread] The positions `transport/1` gives for the `process` call about to be made.
    ///
    /// # Safety
    /// Only the processor calls this, holding the audio-thread role and outside the plugin's
    /// `process`: the plugin reads the struct inside `process` only, so the two never overlap.
    pub unsafe fn set_exact_transport(&self, t: clap_zonus_transport) {
        unsafe { *self.exact_transport.get() = t };
    }

    /// Runs `f` holding the audio-thread **role**. CLAP's `[audio-thread]` does not mean a thread
    /// with a particular name: it means the one thread the host currently allows to make
    /// audio-thread calls, with no other running concurrently. `stop_processing` and a `flush`
    /// of an activated plugin carry it, and they happen on the main thread once the processor is
    /// back, when no block can be running or start.
    pub fn as_audio_thread<R>(&self, f: impl FnOnce() -> R) -> R {
        let previous = self
            .audio_thread
            .swap(threads::current(), Ordering::Relaxed);
        let r = f();
        self.audio_thread.store(previous, Ordering::Relaxed);
        r
    }
}

// --- clap_host ----------------------------------------------------------------------------------

unsafe extern "C" fn request_restart(h: *const clap_host) {
    if let Some(c) = ctx(h) {
        c.restart_requested.store(true, Ordering::Release);
    }
}

unsafe extern "C" fn request_process(h: *const clap_host) {
    if let Some(c) = ctx(h) {
        c.process_requested.store(true, Ordering::Release);
    }
}

unsafe extern "C" fn request_callback(h: *const clap_host) {
    if let Some(c) = ctx(h) {
        c.callback_requested.store(true, Ordering::Release);
    }
}

unsafe extern "C" fn get_extension(h: *const clap_host, id: *const c_char) -> *const c_void {
    let Some(c) = ctx(h) else {
        return std::ptr::null();
    };
    if id.is_null() {
        return std::ptr::null();
    }
    fn p<T>(t: &'static T) -> *const c_void {
        (t as *const T).cast()
    }
    // A null answer is how a host says "I do not offer that", and every plugin copes with it. So
    // the list is exactly what is built.
    let id = unsafe { CStr::from_ptr(id) };
    match id {
        x if x == cstr(CLAP_EXT_THREAD_CHECK) => p(&THREAD_CHECK),
        x if x == cstr(CLAP_EXT_LOG) => p(&LOG),
        x if x == cstr(CLAP_EXT_GUI) => p(&GUI),
        x if x == cstr(CLAP_EXT_PARAMS) => p(&PARAMS),
        x if x == cstr(CLAP_EXT_LATENCY) => p(&LATENCY),
        x if x == cstr(CLAP_EXT_TAIL) => p(&TAIL),
        x if x == cstr(CLAP_EXT_STATE) => p(&STATE),
        x if x == cstr(CLAP_EXT_TIMER_SUPPORT) => p(&TIMER),
        x if cfg!(unix) && x == cstr(CLAP_EXT_POSIX_FD_SUPPORT) => p(&POSIX_FD),
        x if x == cstr(CLAP_EXT_THREAD_POOL) => p(&THREAD_POOL),
        x if x == cstr(CLAP_EXT_NOTE_PORTS) => p(&NOTE_PORTS),
        x if x == cstr(CLAP_EXT_AUDIO_PORTS) => p(&AUDIO_PORTS),
        x if x == id::KEY_FORWARD => p(&KEY_FORWARD),
        x if x == id::TRANSPORT => p(&TRANSPORT),
        x if c.has_theme && x == id::THEME => p(&THEME),
        _ => std::ptr::null(),
    }
}

// --- thread-check, log --------------------------------------------------------------------------

unsafe extern "C" fn is_main_thread(h: *const clap_host) -> bool {
    ctx(h).is_some_and(HostContext::is_main_thread)
}

unsafe extern "C" fn is_audio_thread(h: *const clap_host) -> bool {
    ctx(h).is_some_and(HostContext::is_audio_thread)
}

static THREAD_CHECK: clap_host_thread_check = clap_host_thread_check {
    is_main_thread: Some(is_main_thread),
    is_audio_thread: Some(is_audio_thread),
};

unsafe extern "C" fn log(h: *const clap_host, severity: clap_log_severity, msg: *const c_char) {
    if msg.is_null() {
        return;
    }
    // Kept, not swallowed: a plugin warning about its host is the cheapest diagnosis there is (it
    // caught two defects in the C++ host on its first runs). Errors and host-misbehaving reports
    // are counted too, so a test can assert there were none.
    let level = match severity as u32 {
        CLAP_LOG_HOST_MISBEHAVING | CLAP_LOG_PLUGIN_MISBEHAVING => "misbehaving",
        CLAP_LOG_FATAL | CLAP_LOG_ERROR => "error",
        CLAP_LOG_WARNING => "warning",
        _ => "info",
    };
    if (level == "misbehaving" || level == "error")
        && let Some(c) = ctx(h)
    {
        c.log_errors.fetch_add(1, Ordering::Relaxed);
    }
    if level != "info" || std::env::var_os("ZONUS_CLAP_LOG").is_some() {
        eprintln!(
            "CLAP plugin [{level}]: {}",
            unsafe { CStr::from_ptr(msg) }.to_string_lossy()
        );
    }
}

static LOG: clap_host_log = clap_host_log { log: Some(log) };

// --- gui ----------------------------------------------------------------------------------------

unsafe extern "C" fn gui_resize_hints_changed(_: *const clap_host) {}

/// `[thread-safe]`: recorded, and turned into `EditorResized` on the main thread.
unsafe extern "C" fn gui_request_resize(h: *const clap_host, w: u32, height: u32) -> bool {
    let Some(c) = ctx(h) else { return false };
    c.resize_request
        .store((u64::from(w) << 32) | u64::from(height), Ordering::Release);
    true
}

/// An embedded editor is shown and hidden by the host's own window, so there is nothing for a
/// plugin to ask for; a hopeful `true` would have it believe a window appeared when none did.
unsafe extern "C" fn gui_request_show(_: *const clap_host) -> bool {
    false
}

unsafe extern "C" fn gui_request_hide(_: *const clap_host) -> bool {
    false
}

/// Only a floating window can close itself.
unsafe extern "C" fn gui_closed(_: *const clap_host, _: bool) {}

static GUI: clap_host_gui = clap_host_gui {
    resize_hints_changed: Some(gui_resize_hints_changed),
    request_resize: Some(gui_request_resize),
    request_show: Some(gui_request_show),
    request_hide: Some(gui_request_hide),
    closed: Some(gui_closed),
};

// --- params, latency, tail, state ---------------------------------------------------------------

unsafe extern "C" fn params_rescan(h: *const clap_host, flags: clap_param_rescan_flags) {
    if let Some(c) = ctx(h) {
        c.params_rescan.fetch_or(flags, Ordering::AcqRel);
    }
}

unsafe extern "C" fn params_clear(_: *const clap_host, _: clap_id, _: clap_param_clear_flags) {}

unsafe extern "C" fn params_request_flush(h: *const clap_host) {
    if let Some(c) = ctx(h) {
        c.flush_requested.store(true, Ordering::Release);
    }
}

static PARAMS: clap_host_params = clap_host_params {
    rescan: Some(params_rescan),
    clear: Some(params_clear),
    request_flush: Some(params_request_flush),
};

unsafe extern "C" fn latency_changed(h: *const clap_host) {
    if let Some(c) = ctx(h) {
        c.latency_changed.store(true, Ordering::Release);
    }
}

static LATENCY: clap_host_latency = clap_host_latency {
    changed: Some(latency_changed),
};

unsafe extern "C" fn tail_changed(_: *const clap_host) {}

static TAIL: clap_host_tail = clap_host_tail {
    changed: Some(tail_changed),
};

unsafe extern "C" fn state_mark_dirty(h: *const clap_host) {
    if let Some(c) = ctx(h) {
        c.state_dirty.store(true, Ordering::Release);
    }
}

static STATE: clap_host_state = clap_host_state {
    mark_dirty: Some(state_mark_dirty),
};

// --- timer-support, posix-fd-support ------------------------------------------------------------

unsafe extern "C" fn register_timer(h: *const clap_host, period_ms: u32, id: *mut clap_id) -> bool {
    let Some(m) = main_state(h) else { return false };
    if id.is_null() {
        return false;
    }
    unsafe { *id = m.register_timer(period_ms) };
    true
}

unsafe extern "C" fn unregister_timer(h: *const clap_host, id: clap_id) -> bool {
    main_state(h).is_some_and(|m| m.unregister_timer(id))
}

static TIMER: clap_host_timer_support = clap_host_timer_support {
    register_timer: Some(register_timer),
    unregister_timer: Some(unregister_timer),
};

unsafe extern "C" fn register_fd(
    h: *const clap_host,
    fd: i32,
    flags: clap_posix_fd_flags_t,
) -> bool {
    main_state(h).is_some_and(|m| m.register_fd(fd, flags))
}

unsafe extern "C" fn modify_fd(h: *const clap_host, fd: i32, flags: clap_posix_fd_flags_t) -> bool {
    main_state(h).is_some_and(|m| m.modify_fd(fd, flags))
}

unsafe extern "C" fn unregister_fd(h: *const clap_host, fd: i32) -> bool {
    main_state(h).is_some_and(|m| m.unregister_fd(fd))
}

static POSIX_FD: clap_host_posix_fd_support = clap_host_posix_fd_support {
    register_fd: Some(register_fd),
    modify_fd: Some(modify_fd),
    unregister_fd: Some(unregister_fd),
};

// --- thread-pool --------------------------------------------------------------------------------

/// `[audio-thread]`. The tasks run here, one after another, before this returns: the spec lets a
/// host run them in parallel or not, and serially on the calling thread is the answer that cannot
/// block, allocate or oversubscribe the machine. A parallel pool is P7 work if a plugin needs it.
unsafe extern "C" fn request_exec(h: *const clap_host, num_tasks: u32) -> bool {
    let Some(c) = ctx(h) else { return false };
    if !c.is_audio_thread() {
        return false;
    }
    let p = c.plugin.load(Ordering::Acquire);
    let Some(plugin) = (unsafe { p.as_ref() }) else {
        return false;
    };
    let Some(get_ext) = plugin.get_extension else {
        return false;
    };
    let pool = unsafe { get_ext(p, cstr(CLAP_EXT_THREAD_POOL).as_ptr()) }
        as *const clap_plugin_thread_pool;
    let Some(exec) = (unsafe { pool.as_ref() }).and_then(|t| t.exec) else {
        return false;
    };
    for task in 0..num_tasks {
        unsafe { exec(p, task) };
    }
    true
}

static THREAD_POOL: clap_host_thread_pool = clap_host_thread_pool {
    request_exec: Some(request_exec),
};

// --- note-ports, audio-ports --------------------------------------------------------------------

unsafe extern "C" fn note_dialects(_: *const clap_host) -> u32 {
    CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI
}

/// The ports changed: the host must restart the plugin to read them again.
unsafe extern "C" fn ports_rescan(h: *const clap_host, _flags: u32) {
    if let Some(c) = ctx(h) {
        c.restart_requested.store(true, Ordering::Release);
    }
}

static NOTE_PORTS: clap_host_note_ports = clap_host_note_ports {
    supported_dialects: Some(note_dialects),
    rescan: Some(ports_rescan),
};

unsafe extern "C" fn audio_rescan_flag_supported(_: *const clap_host, _flag: u32) -> bool {
    // Every change is answered the same way: a restart, then everything is read again.
    true
}

static AUDIO_PORTS: clap_host_audio_ports = clap_host_audio_ports {
    is_rescan_flag_supported: Some(audio_rescan_flag_supported),
    rescan: Some(ports_rescan),
};

// --- Zonus: key-forward, theme ------------------------------------------------------------------

unsafe extern "C" fn forward_key(h: *const clap_host, key: u32, modifiers: u32, text: u32) -> bool {
    main_state(h).is_some_and(|m| m.forward_key(key, modifiers, text))
}

static KEY_FORWARD: clap_host_zonus_key_forward = clap_host_zonus_key_forward {
    forward: Some(forward_key),
};

unsafe extern "C" fn theme_get(h: *const clap_host) -> *const c_char {
    main_state(h).map_or(std::ptr::null(), |m| m.theme_json())
}

unsafe extern "C" fn theme_revision(h: *const clap_host) -> u64 {
    main_state(h).map_or(0, |m| m.theme_revision())
}

// --- Zonus: transport ---------------------------------------------------------------------------

/// [main-thread] by the spec; the answer is the same on any thread, a pointer into this context.
unsafe extern "C" fn transport_get(h: *const clap_host) -> *const clap_zonus_transport {
    ctx(h).map_or(std::ptr::null(), |c| c.exact_transport.get().cast_const())
}

static TRANSPORT: clap_host_zonus_transport = clap_host_zonus_transport {
    get: Some(transport_get),
};

static THEME: clap_host_zonus_theme = clap_host_zonus_theme {
    get: Some(theme_get),
    revision: Some(theme_revision),
};
