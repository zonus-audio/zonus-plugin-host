//! State as Turtle, the LV2 standard's own form: lilv's state of the instance (the input controls'
//! values plus whatever the plug-in stores through `state:interface`), described as a preset of the
//! plug-in. The files it names go through [`state_paths`](super::state_paths).

use super::live::{Live, Shared};
use super::ports::{Kind, Port};
use super::state_paths::WithPaths;
use super::urid::{map, map_feature, unmap_feature};
use super::world::World;
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_void};
use std::path::Path;
use zonus_lv2_sys::*;
use zonus_plugin_api::{PluginError, PluginResult};

/// What a saved state calls itself. Turtle's subject needs a name, and nothing looks this one up.
const STATE_URI: &CStr = c"urn:zonus:state";

struct PortValues<'a> {
    shared: &'a Shared,
    by_symbol: HashMap<&'a str, usize>,
    /// What `get_port_value` hands lilv, which copies it before the next call.
    scratch: f32,
}

impl<'a> PortValues<'a> {
    fn new(ports: &'a [Port], shared: &'a Shared) -> Self {
        let by_symbol = ports
            .iter()
            .filter(|p| p.kind == Kind::ControlIn)
            .map(|p| (p.symbol.as_str(), p.index as usize))
            .collect();
        Self {
            shared,
            by_symbol,
            scratch: 0.0,
        }
    }
}

unsafe extern "C" fn get_port_value(
    symbol: *const c_char,
    user: *mut c_void,
    size: *mut u32,
    kind: *mut u32,
) -> *const c_void {
    let pv = unsafe { &mut *(user as *mut PortValues) };
    let sym = unsafe { CStr::from_ptr(symbol) }.to_string_lossy();
    let Some(&i) = pv.by_symbol.get(sym.as_ref()) else {
        unsafe { (*size, *kind) = (0, 0) };
        return std::ptr::null();
    };
    pv.scratch = pv.shared.value(i);
    unsafe { (*size, *kind) = (4, map(LV2_ATOM__Float)) };
    (&pv.scratch as *const f32).cast()
}

unsafe extern "C" fn set_port_value(
    symbol: *const c_char,
    user: *mut c_void,
    value: *const c_void,
    size: u32,
    kind: u32,
) {
    let pv = unsafe { &*(user as *const PortValues) };
    let sym = unsafe { CStr::from_ptr(symbol) }.to_string_lossy();
    let Some(&i) = pv.by_symbol.get(sym.as_ref()) else {
        return;
    };
    let read = |n: usize| unsafe { std::slice::from_raw_parts(value.cast::<u8>(), n) };
    let v = match (kind, size) {
        (k, 4) if k == map(LV2_ATOM__Float) => f32::from_ne_bytes(read(4).try_into().unwrap()),
        (k, 8) if k == map(LV2_ATOM__Double) => {
            f64::from_ne_bytes(read(8).try_into().unwrap()) as f32
        }
        (k, 4) if k == map(LV2_ATOM__Int) => i32::from_ne_bytes(read(4).try_into().unwrap()) as f32,
        (k, 8) if k == map(LV2_ATOM__Long) => {
            i64::from_ne_bytes(read(8).try_into().unwrap()) as f32
        }
        _ => return,
    };
    pv.shared.set(i, v);
}

/// The instance's state as Turtle. Holds the run lock: `state:interface` is in the
/// instantiation threading class, never beside `run`.
pub(crate) fn save(
    world: &World,
    plugin: *const LilvPlugin,
    bundle: &Path,
    live: &Live,
    ports: &[Port],
    shared: &Shared,
) -> PluginResult<Vec<u8>> {
    let _run = shared.run_lock.lock().unwrap();
    let paths = unsafe { WithPaths::new(bundle, live.features()) };
    let mut pv = PortValues::new(ports, shared);
    let state = unsafe {
        lilv_state_new_from_instance(
            plugin,
            live.ptr(),
            map_feature(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            Some(get_port_value),
            (&mut pv as *mut PortValues).cast(),
            LV2_STATE_IS_POD | LV2_STATE_IS_PORTABLE,
            paths.features(),
        )
    };
    if state.is_null() {
        return Err(PluginError::BadState("lilv made no state".into()));
    }
    let text = unsafe {
        lilv_state_to_string(
            world.ptr(),
            map_feature(),
            unmap_feature(),
            state,
            STATE_URI.as_ptr(),
            std::ptr::null(),
        )
    };
    unsafe { lilv_state_free(state) };
    if text.is_null() {
        return Err(PluginError::BadState("lilv wrote no state".into()));
    }
    let bytes = unsafe { CStr::from_ptr(text) }.to_bytes().to_vec();
    unsafe { lilv_free(text.cast()) };
    Ok(bytes)
}

/// Restores a state `save` wrote. Everything that can be wrong with it is found before the plug-in
/// is told anything: text that is not whole Turtle, no state in it, another plug-in's state.
pub(crate) fn load(
    world: &World,
    plugin: *const LilvPlugin,
    bundle: &Path,
    bytes: &[u8],
    live: &Live,
    ports: &[Port],
    shared: &Shared,
) -> PluginResult<()> {
    let bad = || PluginError::BadState(format!("not an LV2 state ({} bytes)", bytes.len()));
    let text = CString::new(bytes).map_err(|_| bad())?;
    if !is_turtle(&text) {
        return Err(bad());
    }
    let state = unsafe { lilv_state_new_from_string(world.ptr(), map_feature(), text.as_ptr()) };
    if state.is_null() {
        return Err(bad());
    }
    let of = unsafe { lilv_state_get_plugin_uri(state) };
    let ours = !of.is_null() && unsafe { lilv_node_equals(of, lilv_plugin_get_uri(plugin)) };
    if ours {
        let paths = unsafe { WithPaths::new(bundle, live.features()) };
        restore_with(state, live, ports, shared, paths.features());
    }
    unsafe { lilv_state_free(state) };
    if ours {
        Ok(())
    } else {
        Err(PluginError::BadState(
            "it is the state of another plug-in".into(),
        ))
    }
}

/// The plug-in's own default state (`state:loadDefaultState`), when it has one.
pub(crate) fn load_default(
    world: &World,
    plugin: *const LilvPlugin,
    live: &Live,
    ports: &[Port],
    shared: &Shared,
) {
    let wants = unsafe {
        let f = world.node(LV2_STATE__loadDefaultState);
        lilv_plugin_has_feature(plugin, f.ptr())
    };
    if !wants {
        return;
    }
    let state = unsafe {
        lilv_state_new_from_world(world.ptr(), map_feature(), lilv_plugin_get_uri(plugin))
    };
    if !state.is_null() {
        restore(state, live, ports, shared);
        unsafe { lilv_state_free(state) };
    }
}

/// A state from one instance into another (a new sample rate re-instantiates).
pub(crate) fn carry(
    plugin: *const LilvPlugin,
    from: &Live,
    to: &Live,
    ports: &[Port],
    shared: &Shared,
) {
    let mut pv = PortValues::new(ports, shared);
    let state = unsafe {
        lilv_state_new_from_instance(
            plugin,
            from.ptr(),
            map_feature(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            Some(get_port_value),
            (&mut pv as *mut PortValues).cast(),
            LV2_STATE_IS_POD,
            from.features(),
        )
    };
    if !state.is_null() {
        restore(state, to, ports, shared);
        unsafe { lilv_state_free(state) };
    }
}

/// Restores a state of the bundle's, or one just taken from an instance: its paths are lilv's.
pub(crate) fn restore(state: *const LilvState, live: &Live, ports: &[Port], shared: &Shared) {
    restore_with(state, live, ports, shared, live.features());
}

fn restore_with(
    state: *const LilvState,
    live: &Live,
    ports: &[Port],
    shared: &Shared,
    features: *const *const LV2_Feature,
) {
    let _run = shared.run_lock.lock().unwrap();
    let pv = PortValues::new(ports, shared);
    unsafe {
        lilv_state_restore(
            state,
            live.ptr(),
            Some(set_port_value),
            (&pv as *const PortValues).cast_mut().cast(),
            0,
            features,
        )
    };
}
