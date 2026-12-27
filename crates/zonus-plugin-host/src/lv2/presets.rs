//! A plug-in's presets (`pset:Preset` resources its bundle relates to it): listed by label,
//! loaded as lilv states into the instance.

use super::live::{Live, Shared};
use super::ports::Port;
use super::state;
use super::urid::map_feature;
use super::world::{Node, World, text};
use std::ffi::CString;
use zonus_lv2_sys::*;
use zonus_plugin_api::{PluginError, PluginResult};

const RDFS_LABEL: &[u8] = b"http://www.w3.org/2000/01/rdf-schema#label\0";

/// `(URI, label)` of every preset, ordered by label.
pub(crate) fn list(world: &World, plugin: *const LilvPlugin) -> Vec<(String, String)> {
    let kind = world.node(LV2_PRESETS__Preset);
    let related = unsafe { lilv_plugin_get_related(plugin, kind.ptr()) };
    if related.is_null() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut it = unsafe { lilv_nodes_begin(related) };
    while !unsafe { lilv_nodes_is_end(related, it) } {
        let node = unsafe { lilv_nodes_get(related, it) };
        unsafe { lilv_world_load_resource(world.ptr(), node) };
        let uri = text(node);
        let label = world
            .value(node, RDFS_LABEL)
            .map_or_else(|| uri.clone(), |l| text(l.ptr()));
        out.push((uri, label));
        it = unsafe { lilv_nodes_next(related, it) };
    }
    unsafe { lilv_nodes_free(related) };
    out.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    out
}

/// Restores the preset `uri` into the instance.
pub(crate) fn load(
    world: &World,
    plugin: *const LilvPlugin,
    uri: &str,
    live: &Live,
    ports: &[Port],
    shared: &Shared,
) -> PluginResult<()> {
    if !list(world, plugin).iter().any(|(u, _)| u == uri) {
        return Err(PluginError::NotFound(format!("no preset {uri}")));
    }
    let c = CString::new(uri).map_err(|_| PluginError::NotFound(uri.into()))?;
    let node: Node = world.uri(&c);
    let st = unsafe { lilv_state_new_from_world(world.ptr(), map_feature(), node.ptr()) };
    if st.is_null() {
        return Err(PluginError::BadState(format!(
            "{uri}: not a state lilv can read"
        )));
    }
    state::restore(st, live, ports, shared);
    unsafe { lilv_state_free(st) };
    Ok(())
}
