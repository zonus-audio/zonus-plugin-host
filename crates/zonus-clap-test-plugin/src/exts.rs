//! The standard CLAP extensions the test plugins offer.

use crate::plugin::{GAIN, Gui, INTERNAL, Kind, LATENCY, MODE, PEAK, Plugin, TAIL};
use crate::probe::{self, Counter};
use std::ffi::{CStr, c_char, c_void};
use zonus_clap_sys::*;

pub fn find(kind: Kind, id: &CStr) -> Option<*const c_void> {
    fn p<T>(t: &'static T) -> Option<*const c_void> {
        Some((t as *const T).cast())
    }
    let effect = kind != Kind::Notes;
    match id {
        x if x == cstr(CLAP_EXT_AUDIO_PORTS) => p(&AUDIO_PORTS),
        x if x == cstr(CLAP_EXT_NOTE_PORTS) => p(&NOTE_PORTS),
        x if effect && x == cstr(CLAP_EXT_PARAMS) => p(&PARAMS),
        x if effect && x == cstr(CLAP_EXT_STATE) => p(&STATE),
        x if effect && x == cstr(CLAP_EXT_STATE_CONTEXT) => p(&STATE_CONTEXT),
        x if effect && x == cstr(CLAP_EXT_LATENCY) => p(&LATENCY_EXT),
        x if effect && x == cstr(CLAP_EXT_TAIL) => p(&TAIL_EXT),
        x if effect && x == cstr(CLAP_EXT_GUI) => p(&GUI),
        x if effect && x == cstr(CLAP_EXT_TIMER_SUPPORT) => p(&TIMER),
        x if effect && x == cstr(CLAP_EXT_POSIX_FD_SUPPORT) => p(&POSIX_FD),
        x if effect && x == cstr(CLAP_EXT_THREAD_POOL) => p(&THREAD_POOL),
        _ => None,
    }
}

fn copy_name(dst: &mut [c_char], src: &str) {
    let n = src.len().min(dst.len() - 1);
    for (d, s) in dst.iter_mut().zip(src.bytes().take(n)) {
        *d = s as c_char;
    }
    dst[n] = 0;
}

// --- audio-ports --------------------------------------------------------------------------------

unsafe extern "C" fn ports_count(p: *const clap_plugin, is_input: bool) -> u32 {
    let me = unsafe { Plugin::get(p) };
    me.host.expect_main("audio_ports.count");
    match (me.is_effect(), is_input) {
        (false, _) => 0,
        (true, true) => 2,
        (true, false) => 1,
    }
}

unsafe extern "C" fn ports_get(
    p: *const clap_plugin,
    index: u32,
    is_input: bool,
    info: *mut clap_audio_port_info,
) -> bool {
    let me = unsafe { Plugin::get(p) };
    me.host.expect_main("audio_ports.get");
    let (name, id, main) = match (me.is_effect(), is_input, index) {
        (true, true, 0) => ("Main In", 0, true),
        (true, true, 1) => ("Sidechain", 1, false),
        (true, false, 0) => ("Main Out", 2, true),
        _ => return false,
    };
    let info = unsafe { &mut *info };
    info.id = id;
    copy_name(&mut info.name, name);
    info.flags = if main { CLAP_AUDIO_PORT_IS_MAIN } else { 0 };
    info.channel_count = 2;
    info.port_type = cstr(CLAP_PORT_STEREO).as_ptr();
    info.in_place_pair = CLAP_INVALID_ID;
    true
}

static AUDIO_PORTS: clap_plugin_audio_ports = clap_plugin_audio_ports {
    count: Some(ports_count),
    get: Some(ports_get),
};

// --- note-ports ---------------------------------------------------------------------------------

unsafe extern "C" fn notes_count(p: *const clap_plugin, is_input: bool) -> u32 {
    let me = unsafe { Plugin::get(p) };
    me.host.expect_main("note_ports.count");
    // The effects take notes in but make none; the doubler both.
    u32::from(is_input || me.kind == Kind::Notes)
}

unsafe extern "C" fn notes_get(
    p: *const clap_plugin,
    index: u32,
    is_input: bool,
    info: *mut clap_note_port_info,
) -> bool {
    let me = unsafe { Plugin::get(p) };
    me.host.expect_main("note_ports.get");
    if index != 0 || (!is_input && me.kind != Kind::Notes) {
        return false;
    }
    let info = unsafe { &mut *info };
    info.id = if is_input { 0 } else { 1 };
    // The doubler speaks CLAP notes and MIDI; the effects MIDI only, so the host's MIDI path runs.
    info.supported_dialects = if me.kind == Kind::Notes {
        CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI
    } else {
        CLAP_NOTE_DIALECT_MIDI
    };
    info.preferred_dialect = if me.kind == Kind::Notes {
        CLAP_NOTE_DIALECT_CLAP
    } else {
        CLAP_NOTE_DIALECT_MIDI
    };
    copy_name(
        &mut info.name,
        if is_input { "Notes In" } else { "Notes Out" },
    );
    true
}

static NOTE_PORTS: clap_plugin_note_ports = clap_plugin_note_ports {
    count: Some(notes_count),
    get: Some(notes_get),
};

// --- params -------------------------------------------------------------------------------------

/// (id, name, module, min, max, default, flags)
type ParamRow = (clap_id, &'static str, &'static str, f64, f64, f64, u32);
const PARAM_ROWS: [ParamRow; 4] = [
    (
        GAIN,
        "Gain",
        "Level",
        0.0,
        2.0,
        1.0,
        CLAP_PARAM_IS_AUTOMATABLE,
    ),
    (
        MODE,
        "Sidechain",
        "",
        0.0,
        1.0,
        0.0,
        CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED,
    ),
    (
        INTERNAL,
        "Internal",
        "",
        0.0,
        10.0,
        0.0,
        CLAP_PARAM_IS_HIDDEN,
    ),
    (PEAK, "Peak", "Meter", 0.0, 4.0, 0.0, CLAP_PARAM_IS_READONLY),
];

unsafe extern "C" fn params_count(p: *const clap_plugin) -> u32 {
    unsafe { Plugin::get(p) }.host.expect_main("params.count");
    PARAM_ROWS.len() as u32
}

unsafe extern "C" fn params_info(
    p: *const clap_plugin,
    index: u32,
    info: *mut clap_param_info,
) -> bool {
    unsafe { Plugin::get(p) }
        .host
        .expect_main("params.get_info");
    let Some(&(id, name, module, min, max, default, flags)) = PARAM_ROWS.get(index as usize) else {
        return false;
    };
    let info = unsafe { &mut *info };
    info.id = id;
    info.flags = flags;
    // The cookie is the row index plus one: the host must hand it back on every event.
    info.cookie = (index as usize + 1) as *mut c_void;
    copy_name(&mut info.name, name);
    copy_name(&mut info.module, module);
    info.min_value = min;
    info.max_value = max;
    info.default_value = default;
    true
}

pub fn value_of(me: &Plugin, id: clap_id) -> Option<f64> {
    Some(match id {
        GAIN => me.gain.get(),
        MODE => me.mode.get(),
        INTERNAL => me.internal.get(),
        PEAK => me.peak.get(),
        _ => return None,
    })
}

unsafe extern "C" fn params_value(p: *const clap_plugin, id: clap_id, out: *mut f64) -> bool {
    let me = unsafe { Plugin::get(p) };
    me.host.expect_main("params.get_value");
    value_of(me, id).map(|v| unsafe { *out = v }).is_some()
}

unsafe extern "C" fn params_to_text(
    p: *const clap_plugin,
    id: clap_id,
    value: f64,
    out: *mut c_char,
    size: u32,
) -> bool {
    let me = unsafe { Plugin::get(p) };
    me.host.expect_main("params.value_to_text");
    let text = match id {
        GAIN => format!("{:.1} dB", 20.0 * value.max(1e-9).log10()),
        MODE => (if value >= 0.5 { "On" } else { "Off" }).to_string(),
        _ => return false,
    };
    copy_name(
        unsafe { std::slice::from_raw_parts_mut(out, size as usize) },
        &text,
    );
    true
}

unsafe extern "C" fn params_from_text(
    p: *const clap_plugin,
    id: clap_id,
    text: *const c_char,
    out: *mut f64,
) -> bool {
    let me = unsafe { Plugin::get(p) };
    me.host.expect_main("params.text_to_value");
    let text = unsafe { CStr::from_ptr(text) }.to_string_lossy();
    let v = match id {
        GAIN => text
            .trim()
            .trim_end_matches("dB")
            .trim()
            .parse::<f64>()
            .ok()
            .map(|db| 10f64.powf(db / 20.0)),
        MODE => match text.trim() {
            "On" => Some(1.0),
            "Off" => Some(0.0),
            _ => None,
        },
        _ => None,
    };
    v.map(|v| unsafe { *out = v }).is_some()
}

unsafe extern "C" fn params_flush(
    p: *const clap_plugin,
    input: *const clap_input_events,
    _out: *const clap_output_events,
) {
    let me = unsafe { Plugin::get(p) };
    // [active ? audio-thread : main-thread]
    if me.active {
        me.host.expect_audio("params.flush");
    } else {
        me.host.expect_main("params.flush");
    }
    probe::bump(Counter::Flushes);
    let l = unsafe { &*input };
    let n = unsafe { l.size.map_or(0, |f| f(input)) };
    for i in 0..n {
        let e = unsafe { l.get.map_or(std::ptr::null(), |f| f(input, i)) };
        if !e.is_null() {
            crate::process::apply_param(me, e);
        }
    }
}

static PARAMS: clap_plugin_params = clap_plugin_params {
    count: Some(params_count),
    get_info: Some(params_info),
    get_value: Some(params_value),
    value_to_text: Some(params_to_text),
    text_to_value: Some(params_from_text),
    flush: Some(params_flush),
};

// --- latency, tail ------------------------------------------------------------------------------

unsafe extern "C" fn latency_get(p: *const clap_plugin) -> u32 {
    unsafe { Plugin::get(p) }.host.expect_main("latency.get");
    LATENCY
}
static LATENCY_EXT: clap_plugin_latency = clap_plugin_latency {
    get: Some(latency_get),
};

unsafe extern "C" fn tail_get(_: *const clap_plugin) -> u32 {
    TAIL
}
static TAIL_EXT: clap_plugin_tail = clap_plugin_tail {
    get: Some(tail_get),
};

// --- state, state-context -----------------------------------------------------------------------

const MAGIC: &[u8; 4] = b"ZTG1";

fn save_to(me: &Plugin, stream: *const clap_ostream, prefix: &[u8]) -> bool {
    let mut bytes = prefix.to_vec();
    bytes.extend_from_slice(MAGIC);
    for v in [me.gain.get(), me.mode.get(), me.internal.get()] {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    let s = unsafe { &*stream };
    let Some(write) = s.write else { return false };
    // Three bytes at a time: the host must append, not assume one write.
    for chunk in bytes.chunks(3) {
        if unsafe { write(stream, chunk.as_ptr().cast(), chunk.len() as u64) } != chunk.len() as i64
        {
            return false;
        }
    }
    true
}

fn load_from(me: &Plugin, stream: *const clap_istream, prefix: &[u8]) -> bool {
    let s = unsafe { &*stream };
    let Some(read) = s.read else { return false };
    let mut bytes = Vec::new();
    let mut buf = [0u8; 5];
    // Five bytes at a time, until the host says 0 (end of stream).
    loop {
        let n = unsafe { read(stream, buf.as_mut_ptr().cast(), buf.len() as u64) };
        if n < 0 {
            return false;
        }
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&buf[..n as usize]);
    }
    let Some(rest) = bytes
        .strip_prefix(prefix)
        .and_then(|b| b.strip_prefix(MAGIC.as_slice()))
    else {
        return false;
    };
    if rest.len() != 24 {
        return false;
    }
    let f = |i: usize| f64::from_le_bytes(rest[i * 8..i * 8 + 8].try_into().unwrap());
    me.gain.set(f(0));
    me.mode.set(f(1));
    me.internal.set(f(2));
    true
}

unsafe extern "C" fn state_save(p: *const clap_plugin, stream: *const clap_ostream) -> bool {
    let me = unsafe { Plugin::get(p) };
    me.host.expect_main("state.save");
    save_to(me, stream, b"")
}

unsafe extern "C" fn state_load(p: *const clap_plugin, stream: *const clap_istream) -> bool {
    let me = unsafe { Plugin::get(p) };
    me.host.expect_main("state.load");
    load_from(me, stream, b"")
}

static STATE: clap_plugin_state = clap_plugin_state {
    save: Some(state_save),
    load: Some(state_load),
};

unsafe extern "C" fn context_save(
    p: *const clap_plugin,
    stream: *const clap_ostream,
    ctx: u32,
) -> bool {
    let me = unsafe { Plugin::get(p) };
    me.host.expect_main("state_context.save");
    save_to(me, stream, &[b'C', ctx as u8])
}

unsafe extern "C" fn context_load(
    p: *const clap_plugin,
    stream: *const clap_istream,
    ctx: u32,
) -> bool {
    let me = unsafe { Plugin::get(p) };
    me.host.expect_main("state_context.load");
    load_from(me, stream, &[b'C', ctx as u8])
}

static STATE_CONTEXT: clap_plugin_state_context = clap_plugin_state_context {
    save: Some(context_save),
    load: Some(context_load),
};

// --- gui, timer-support, posix-fd-support -------------------------------------------------------

pub fn platform_api() -> &'static CStr {
    if cfg!(target_os = "macos") {
        cstr(CLAP_WINDOW_API_COCOA)
    } else if cfg!(windows) {
        cstr(CLAP_WINDOW_API_WIN32)
    } else {
        cstr(CLAP_WINDOW_API_X11)
    }
}

fn gui_call(p: *const clap_plugin, what: &str) -> &'static mut Plugin {
    let me = unsafe { Plugin::get(p) };
    me.host.expect_main(what);
    probe::journal(what.to_string());
    me
}

unsafe extern "C" fn gui_supported(
    p: *const clap_plugin,
    api: *const c_char,
    floating: bool,
) -> bool {
    let me = unsafe { Plugin::get(p) };
    me.host.expect_main("gui.is_api_supported");
    !floating && !api.is_null() && unsafe { CStr::from_ptr(api) } == platform_api()
}

unsafe extern "C" fn gui_create(p: *const clap_plugin, api: *const c_char, floating: bool) -> bool {
    let me = gui_call(p, "gui.create");
    if floating
        || me.gui.created
        || api.is_null()
        || unsafe { CStr::from_ptr(api) } != platform_api()
    {
        return false;
    }
    me.gui = Gui {
        created: true,
        width: 300,
        height: 200,
        ..Gui::default()
    };
    me.gui.timer = me.host.register_timer(10);
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::fd::AsRawFd;
        if let Ok((mut a, b)) = std::os::unix::net::UnixStream::pair() {
            let _ = a.write_all(b"x");
            if me.host.register_fd(b.as_raw_fd()) {
                me.gui.fd = Some((a, b));
            }
        }
    }
    true
}

unsafe extern "C" fn gui_destroy(p: *const clap_plugin) {
    let me = gui_call(p, "gui.destroy");
    if let Some(id) = me.gui.timer.take() {
        me.host.unregister_timer(id);
    }
    #[cfg(unix)]
    if let Some((_, b)) = me.gui.fd.take() {
        use std::os::fd::AsRawFd;
        me.host.unregister_fd(b.as_raw_fd());
    }
    me.gui = Gui::default();
}

unsafe extern "C" fn gui_set_scale(p: *const clap_plugin, scale: f64) -> bool {
    gui_call(p, &format!("gui.set_scale {scale}"));
    true
}

unsafe extern "C" fn gui_get_size(p: *const clap_plugin, w: *mut u32, h: *mut u32) -> bool {
    let me = unsafe { Plugin::get(p) };
    me.host.expect_main("gui.get_size");
    if !me.gui.created {
        return false;
    }
    unsafe {
        *w = me.gui.width;
        *h = me.gui.height;
    }
    true
}

unsafe extern "C" fn gui_can_resize(p: *const clap_plugin) -> bool {
    unsafe { Plugin::get(p) }.host.expect_main("gui.can_resize");
    true
}

unsafe extern "C" fn gui_adjust(p: *const clap_plugin, w: *mut u32, h: *mut u32) -> bool {
    unsafe { Plugin::get(p) }
        .host
        .expect_main("gui.adjust_size");
    // Multiples of ten, at least 100: the host must use what comes back.
    unsafe {
        *w = (*w / 10 * 10).max(100);
        *h = (*h / 10 * 10).max(100);
    }
    true
}

unsafe extern "C" fn gui_set_size(p: *const clap_plugin, w: u32, h: u32) -> bool {
    let me = gui_call(p, &format!("gui.set_size {w}x{h}"));
    me.gui.width = w;
    me.gui.height = h;
    true
}

unsafe extern "C" fn gui_set_parent(p: *const clap_plugin, window: *const clap_window) -> bool {
    let me = gui_call(p, "gui.set_parent");
    let ok = !window.is_null()
        && unsafe { !(*window).api.is_null() && CStr::from_ptr((*window).api) == platform_api() };
    ok && me.gui.created && unsafe { !(*window).__bindgen_anon_1.ptr.is_null() }
}

unsafe extern "C" fn gui_show(p: *const clap_plugin) -> bool {
    gui_call(p, "gui.show");
    true
}

unsafe extern "C" fn gui_hide(p: *const clap_plugin) -> bool {
    gui_call(p, "gui.hide");
    true
}

static GUI: clap_plugin_gui = clap_plugin_gui {
    is_api_supported: Some(gui_supported),
    get_preferred_api: None,
    create: Some(gui_create),
    destroy: Some(gui_destroy),
    set_scale: Some(gui_set_scale),
    get_size: Some(gui_get_size),
    can_resize: Some(gui_can_resize),
    get_resize_hints: None,
    adjust_size: Some(gui_adjust),
    set_size: Some(gui_set_size),
    set_parent: Some(gui_set_parent),
    set_transient: None,
    suggest_title: None,
    show: Some(gui_show),
    hide: Some(gui_hide),
};

unsafe extern "C" fn on_timer(p: *const clap_plugin, id: clap_id) {
    let me = unsafe { Plugin::get(p) };
    me.host.expect_main("timer_support.on_timer");
    if me.gui.timer == Some(id) {
        probe::bump(Counter::TimerTicks);
    }
}
static TIMER: clap_plugin_timer_support = clap_plugin_timer_support {
    on_timer: Some(on_timer),
};

unsafe extern "C" fn on_fd(p: *const clap_plugin, fd: i32, _flags: clap_posix_fd_flags_t) {
    let me = unsafe { Plugin::get(p) };
    me.host.expect_main("posix_fd_support.on_fd");
    #[cfg(unix)]
    if let Some((_, b)) = me.gui.fd.as_mut() {
        use std::io::Read;
        use std::os::fd::AsRawFd;
        let mut byte = [0u8; 1];
        if b.as_raw_fd() == fd && b.read(&mut byte).is_ok_and(|n| n == 1) {
            probe::bump(Counter::FdReads);
        }
    }
    let _ = fd;
}
static POSIX_FD: clap_plugin_posix_fd_support = clap_plugin_posix_fd_support { on_fd: Some(on_fd) };

unsafe extern "C" fn pool_exec(_: *const clap_plugin, _task: u32) {
    probe::add(Counter::PoolTasks, 1);
}
static THREAD_POOL: clap_plugin_thread_pool = clap_plugin_thread_pool {
    exec: Some(pool_exec),
};
