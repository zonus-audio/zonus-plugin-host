//! The Zonus extensions of `org.zonus.test.device`, and the two library-wide factories.

use crate::plugin::{GAIN, INTERNAL, MODE, PEAK, Plugin};
use crate::probe::{self, Counter};
use std::ffi::{CStr, CString, c_char, c_void};
use std::sync::Mutex;
use zonus_clap_ext::*;
use zonus_clap_sys::*;

pub const PERSISTENT_ID: &CStr = c"zonus.test-device";
const KEYS: [(clap_id, &CStr); 4] = [
    (GAIN, c"gain"),
    (MODE, c"mode"),
    (INTERNAL, c"internal"),
    (PEAK, c"peak"),
];

/// (name, description, tags, values)
type FactoryPreset = (
    &'static CStr,
    Option<&'static CStr>,
    &'static [&'static CStr],
    &'static [(&'static CStr, f64)],
);
pub const FACTORY: [FactoryPreset; 2] = [
    (c"Unity", None, &[], &[(c"gain", 1.0)]),
    (
        c"Quiet",
        Some(c"Half the level."),
        &[c"quiet"],
        &[(c"gain", 0.5), (c"mode", 0.0)],
    ),
];

pub fn find(id: &CStr) -> Option<*const c_void> {
    fn p<T>(t: &'static T) -> Option<*const c_void> {
        Some((t as *const T).cast())
    }
    match id {
        x if x == id::DEVICE => p(&DEVICE),
        x if x == id::PARAM_KEYS => p(&PARAM_KEYS),
        x if x == id::PRESETS => p(&PRESETS),
        x if x == id::GAIN_REDUCTION => p(&GAIN_REDUCTION),
        x if x == id::SIDECHAIN => p(&SIDECHAIN),
        x if x == id::MINI_VIEW => p(&MINI_VIEW),
        x if x == id::THEME => p(&THEME),
        _ => None,
    }
}

fn main_call(p: *const clap_plugin, what: &str) -> &'static mut Plugin {
    let me = unsafe { Plugin::get(p) };
    me.host.expect_main(what);
    me
}

// --- device, param-keys -------------------------------------------------------------------------

unsafe extern "C" fn persistent_id(p: *const clap_plugin) -> *const c_char {
    main_call(p, "zonus.device.persistent_id");
    PERSISTENT_ID.as_ptr()
}
static DEVICE: clap_plugin_zonus_device = clap_plugin_zonus_device {
    persistent_id: Some(persistent_id),
};

unsafe extern "C" fn key_of(p: *const clap_plugin, id: clap_id) -> *const c_char {
    main_call(p, "zonus.param_keys.key");
    KEYS.iter()
        .find(|(i, _)| *i == id)
        .map_or(std::ptr::null(), |(_, k)| k.as_ptr())
}

unsafe extern "C" fn find_key(
    p: *const clap_plugin,
    key: *const c_char,
    out: *mut clap_id,
) -> bool {
    main_call(p, "zonus.param_keys.find");
    let key = unsafe { CStr::from_ptr(key) };
    KEYS.iter()
        .find(|(_, k)| *k == key)
        .map(|(i, _)| unsafe { *out = *i })
        .is_some()
}
static PARAM_KEYS: clap_plugin_zonus_param_keys = clap_plugin_zonus_param_keys {
    key: Some(key_of),
    find: Some(find_key),
};

// --- presets ------------------------------------------------------------------------------------

fn user_values(gain: f64, mode: f64) -> [(&'static CStr, f64); 2] {
    [(c"gain", gain), (c"mode", mode)]
}

unsafe extern "C" fn preset_count(p: *const clap_plugin, kind: u32) -> u32 {
    let me = main_call(p, "zonus.presets.count");
    me.strings.clear();
    match kind {
        CLAP_ZONUS_PRESET_FACTORY => FACTORY.len() as u32,
        CLAP_ZONUS_PRESET_USER => me.user_presets.len() as u32,
        _ => 0,
    }
}

unsafe extern "C" fn preset_name(p: *const clap_plugin, kind: u32, index: u32) -> *const c_char {
    let me = main_call(p, "zonus.presets.name");
    match kind {
        CLAP_ZONUS_PRESET_FACTORY => FACTORY
            .get(index as usize)
            .map_or(std::ptr::null(), |f| f.0.as_ptr()),
        _ => match me.user_presets.get(index as usize).map(|u| u.0.clone()) {
            Some(name) => me.keep(&name),
            None => std::ptr::null(),
        },
    }
}

unsafe extern "C" fn preset_description(
    p: *const clap_plugin,
    kind: u32,
    index: u32,
) -> *const c_char {
    main_call(p, "zonus.presets.description");
    match kind {
        CLAP_ZONUS_PRESET_FACTORY => FACTORY
            .get(index as usize)
            .and_then(|f| f.1)
            .map_or(std::ptr::null(), |d| d.as_ptr()),
        _ => std::ptr::null(),
    }
}

unsafe extern "C" fn tag_count(p: *const clap_plugin, kind: u32, index: u32) -> u32 {
    main_call(p, "zonus.presets.tag_count");
    match kind {
        CLAP_ZONUS_PRESET_FACTORY => FACTORY.get(index as usize).map_or(0, |f| f.2.len() as u32),
        _ => 0,
    }
}

unsafe extern "C" fn tag(p: *const clap_plugin, kind: u32, index: u32, tag: u32) -> *const c_char {
    main_call(p, "zonus.presets.tag");
    match kind {
        CLAP_ZONUS_PRESET_FACTORY => FACTORY
            .get(index as usize)
            .and_then(|f| f.2.get(tag as usize))
            .map_or(std::ptr::null(), |t| t.as_ptr()),
        _ => std::ptr::null(),
    }
}

unsafe extern "C" fn value_count(p: *const clap_plugin, kind: u32, index: u32) -> u32 {
    let me = main_call(p, "zonus.presets.value_count");
    match kind {
        CLAP_ZONUS_PRESET_FACTORY => FACTORY.get(index as usize).map_or(0, |f| f.3.len() as u32),
        _ => u32::from(me.user_presets.get(index as usize).is_some()) * 2,
    }
}

unsafe extern "C" fn value(
    p: *const clap_plugin,
    kind: u32,
    index: u32,
    entry: u32,
    key: *mut *const c_char,
    v: *mut f64,
) -> bool {
    let me = main_call(p, "zonus.presets.value");
    let found = match kind {
        CLAP_ZONUS_PRESET_FACTORY => FACTORY
            .get(index as usize)
            .and_then(|f| f.3.get(entry as usize).copied()),
        _ => me
            .user_presets
            .get(index as usize)
            .and_then(|u| user_values(u.1, u.2).get(entry as usize).copied()),
    };
    found
        .map(|(k, x)| unsafe {
            *key = k.as_ptr();
            *v = x;
        })
        .is_some()
}

unsafe extern "C" fn save_user(p: *const clap_plugin, name: *const c_char) -> bool {
    let me = main_call(p, "zonus.presets.save_user");
    let name = unsafe { CStr::from_ptr(name) }
        .to_string_lossy()
        .into_owned();
    me.user_presets.retain(|u| u.0 != name);
    let (g, m) = (me.gain.get(), me.mode.get());
    me.user_presets.push((name, g, m));
    true
}

unsafe extern "C" fn delete_user(p: *const clap_plugin, name: *const c_char) -> bool {
    let me = main_call(p, "zonus.presets.delete_user");
    let name = unsafe { CStr::from_ptr(name) }.to_string_lossy();
    let before = me.user_presets.len();
    me.user_presets.retain(|u| u.0 != name);
    me.user_presets.len() != before
}

static PRESETS: clap_plugin_zonus_presets = clap_plugin_zonus_presets {
    count: Some(preset_count),
    name: Some(preset_name),
    description: Some(preset_description),
    tag_count: Some(tag_count),
    tag: Some(tag),
    value_count: Some(value_count),
    value: Some(value),
    save_user: Some(save_user),
    delete_user: Some(delete_user),
};

// --- gain-reduction, sidechain ------------------------------------------------------------------

unsafe extern "C" fn gr_has(p: *const clap_plugin) -> bool {
    main_call(p, "zonus.gain_reduction.has");
    true
}
unsafe extern "C" fn gr_db(_: *const clap_plugin) -> f32 {
    -2.5
}
static GAIN_REDUCTION: clap_plugin_zonus_gain_reduction = clap_plugin_zonus_gain_reduction {
    has: Some(gr_has),
    get_db: Some(gr_db),
};

unsafe extern "C" fn sidechain_in_use(p: *const clap_plugin, port: u32) -> bool {
    let me = main_call(p, "zonus.sidechain.in_use");
    port == 1 && me.mode.get() >= 0.5
}
static SIDECHAIN: clap_plugin_zonus_sidechain = clap_plugin_zonus_sidechain {
    in_use: Some(sidechain_in_use),
};

// --- mini-view ----------------------------------------------------------------------------------

unsafe extern "C" fn mv_has(p: *const clap_plugin) -> bool {
    main_call(p, "zonus.mini_view.has");
    true
}
unsafe extern "C" fn mv_live(p: *const clap_plugin) -> bool {
    main_call(p, "zonus.mini_view.is_live");
    false
}
/// Every pixel B=0x10, G=gain×100, R=0x30, A=0xFF: the host's byte order shows.
unsafe extern "C" fn mv_render(
    p: *const clap_plugin,
    px: *mut u8,
    w: u32,
    h: u32,
    stride: u32,
    _bg: u32,
) -> bool {
    let me = main_call(p, "zonus.mini_view.render");
    if w == 0 || h == 0 || stride < w * 4 {
        return false;
    }
    let g = (me.gain.get() * 100.0).clamp(0.0, 255.0) as u8;
    for y in 0..h as usize {
        let row =
            unsafe { std::slice::from_raw_parts_mut(px.add(y * stride as usize), w as usize * 4) };
        for c in row.chunks_mut(4) {
            c.copy_from_slice(&[0x10, g, 0x30, 0xFF]);
        }
    }
    true
}
unsafe extern "C" fn mv_handle_at(p: *const clap_plugin, w: u32, h: u32, x: i32, y: i32) -> i32 {
    main_call(p, "zonus.mini_view.handle_at");
    if (x - (w / 2) as i32).abs() <= 4 && (y - (h / 2) as i32).abs() <= 4 {
        0
    } else {
        -1
    }
}
unsafe extern "C" fn mv_drag_to(
    p: *const clap_plugin,
    handle: i32,
    w: u32,
    _h: u32,
    x: i32,
    _y: i32,
    keys: *mut *const c_char,
    values: *mut f64,
    max: u32,
) -> u32 {
    let me = main_call(p, "zonus.mini_view.drag_to");
    if handle != 0 || max == 0 || w == 0 {
        return 0;
    }
    me.drag_key = CString::from(c"gain");
    unsafe {
        *keys = me.drag_key.as_ptr();
        *values = (2.0 * f64::from(x) / f64::from(w)).clamp(0.0, 2.0);
    }
    1
}
static MINI_VIEW: clap_plugin_zonus_mini_view = clap_plugin_zonus_mini_view {
    has: Some(mv_has),
    is_live: Some(mv_live),
    render: Some(mv_render),
    handle_at: Some(mv_handle_at),
    drag_to: Some(mv_drag_to),
};

// --- theme, key-forward -------------------------------------------------------------------------

pub fn remember_host(me: &Plugin) {
    if let Ok(mut h) = LAST_DEVICE_HOST.lock() {
        *h = me.host.0 as usize;
    }
}

pub fn read_theme(me: &mut Plugin) {
    let Some(theme) = me.host.ext::<clap_host_zonus_theme>(id::THEME) else {
        return;
    };
    if let (Some(get), Some(rev)) = (theme.get, theme.revision) {
        let json = unsafe { get(me.host.0) };
        me.theme_revision = unsafe { rev(me.host.0) };
        me.theme_json = if json.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(json) }
                .to_string_lossy()
                .into_owned()
        };
        probe::journal(format!("theme {} {}", me.theme_revision, me.theme_json));
    }
}

unsafe extern "C" fn theme_changed(p: *const clap_plugin) {
    let me = main_call(p, "zonus.theme.changed");
    probe::bump(Counter::ThemeChanged);
    read_theme(me);
}
static THEME: clap_plugin_zonus_theme = clap_plugin_zonus_theme {
    changed: Some(theme_changed),
};

/// The device instance created last, for [`zonus_test_plugin_forward_key`].
pub static LAST_DEVICE_HOST: Mutex<usize> = Mutex::new(0);

/// Forwards a key through the host's `key-forward` extension, as an editor would with a key it
/// does not use. Returns what the host answered; false when the host has no such extension.
#[unsafe(no_mangle)]
pub extern "C" fn zonus_test_plugin_forward_key(key: u32, modifiers: u32, text: u32) -> bool {
    let host = LAST_DEVICE_HOST.lock().map_or(0, |h| *h) as *const clap_host;
    if host.is_null() {
        return false;
    }
    let h = crate::host::Host(host);
    h.expect_main("key_forward");
    h.ext::<clap_host_zonus_key_forward>(id::KEY_FORWARD)
        .and_then(|k| k.forward)
        .is_some_and(|f| unsafe { f(host, key, modifiers, text) })
}

// --- tag-vocabulary factory ---------------------------------------------------------------------

type Group = (
    &'static CStr,
    &'static CStr,
    &'static [(&'static CStr, &'static CStr)],
);
const GROUPS: [Group; 2] = [
    (
        c"source",
        c"Source",
        &[(c"guitar", c"Guitar"), (c"vocal", c"Vocal")],
    ),
    (c"character", c"Character", &[(c"quiet", c"Quiet")]),
];

unsafe extern "C" fn group_count(_: *const clap_zonus_tag_vocabulary_factory) -> u32 {
    GROUPS.len() as u32
}
unsafe extern "C" fn group(
    _: *const clap_zonus_tag_vocabulary_factory,
    g: u32,
    id: *mut *const c_char,
    name: *mut *const c_char,
) -> bool {
    GROUPS
        .get(g as usize)
        .map(|x| unsafe {
            *id = x.0.as_ptr();
            *name = x.1.as_ptr();
        })
        .is_some()
}
unsafe extern "C" fn group_tag_count(_: *const clap_zonus_tag_vocabulary_factory, g: u32) -> u32 {
    GROUPS.get(g as usize).map_or(0, |x| x.2.len() as u32)
}
unsafe extern "C" fn group_tag(
    _: *const clap_zonus_tag_vocabulary_factory,
    g: u32,
    t: u32,
    id: *mut *const c_char,
    name: *mut *const c_char,
) -> bool {
    GROUPS
        .get(g as usize)
        .and_then(|x| x.2.get(t as usize))
        .map(|x| unsafe {
            *id = x.0.as_ptr();
            *name = x.1.as_ptr();
        })
        .is_some()
}
pub static TAG_VOCABULARY: clap_zonus_tag_vocabulary_factory = clap_zonus_tag_vocabulary_factory {
    group_count: Some(group_count),
    group: Some(group),
    tag_count: Some(group_tag_count),
    tag: Some(group_tag),
};

pub use crate::presets::PRESET_DISCOVERY;
