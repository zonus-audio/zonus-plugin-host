//! `patch:writable` properties as parameters: keyed `des:<property URI>`,
//! ordered by URI after the control ports, of the number types (int, long, float, double,
//! bool), set by `patch:Set` messages into the plug-in's control input.

use super::ports::Control;
use super::urid::map_cstr;
use super::world::{Node, World, text};
use std::ffi::CString;
use zonus_lv2_sys::*;
use zonus_plugin_api::{ParamFlags, ParamId, ParamInfo};

#[derive(Debug, Clone)]
pub(crate) struct PatchParam {
    pub uri: String,
    /// The property's URID, what `patch:property` carries.
    pub urid: u32,
    /// Its `rdfs:range`, the atom type `patch:value` is written as.
    pub kind: u32,
    pub control: Control,
}

impl PatchParam {
    pub fn param(&self, id: ParamId, rate: f64) -> ParamInfo {
        self.control.info(
            id,
            format!("des:{}", self.uri),
            rate,
            ParamFlags {
                automatable: true,
                ..ParamFlags::default()
            },
        )
    }
}

/// A value as an atom of `kind` (int, long, double, bool; float otherwise): (type, length).
pub(crate) fn encode(kind: u32, v: f32, buf: &mut [u8; 8]) -> (u32, usize) {
    use super::urid::map;
    if kind == map(LV2_ATOM__Int) {
        buf[..4].copy_from_slice(&(v.round() as i32).to_ne_bytes());
        (kind, 4)
    } else if kind == map(LV2_ATOM__Long) {
        buf.copy_from_slice(&(v.round() as i64).to_ne_bytes());
        (kind, 8)
    } else if kind == map(LV2_ATOM__Double) {
        buf.copy_from_slice(&f64::from(v).to_ne_bytes());
        (kind, 8)
    } else if kind == map(LV2_ATOM__Bool) {
        buf[..4].copy_from_slice(&i32::from(v > 0.5).to_ne_bytes());
        (kind, 4)
    } else {
        buf[..4].copy_from_slice(&v.to_ne_bytes());
        (map(LV2_ATOM__Float), 4)
    }
}

/// A number atom's value (int, long, float, double, bool).
pub(crate) fn decode(kind: u32, v: &[u8]) -> Option<f32> {
    use super::urid::map;
    let a = |n: usize| v.get(..n);
    Some(if kind == map(LV2_ATOM__Float) {
        f32::from_ne_bytes(a(4)?.try_into().ok()?)
    } else if kind == map(LV2_ATOM__Double) {
        f64::from_ne_bytes(a(8)?.try_into().ok()?) as f32
    } else if kind == map(LV2_ATOM__Int) || kind == map(LV2_ATOM__Bool) {
        i32::from_ne_bytes(a(4)?.try_into().ok()?) as f32
    } else if kind == map(LV2_ATOM__Long) {
        i64::from_ne_bytes(a(8)?.try_into().ok()?) as f32
    } else {
        return None;
    })
}

const RDFS_LABEL: &[u8] = b"http://www.w3.org/2000/01/rdf-schema#label\0";
const RDFS_RANGE: &[u8] = b"http://www.w3.org/2000/01/rdf-schema#range\0";
const RDF_VALUE: &[u8] = b"http://www.w3.org/1999/02/22-rdf-syntax-ns#value\0";

fn number(n: Option<Node>, fallback: f32) -> f32 {
    n.filter(|n| unsafe { lilv_node_is_float(n.ptr()) || lilv_node_is_int(n.ptr()) })
        .map_or(fallback, |n| unsafe { lilv_node_as_float(n.ptr()) })
}

/// The plug-in's writable properties of those types, ordered by URI.
pub(crate) fn read_patch_params(world: &World, plugin: *const LilvPlugin) -> Vec<PatchParam> {
    let uri = unsafe { lilv_plugin_get_uri(plugin) };
    let mut uris = world.values(uri, LV2_PATCH__writable);
    uris.sort();
    let supported: [&[u8]; 5] = [
        LV2_ATOM__Int,
        LV2_ATOM__Long,
        LV2_ATOM__Float,
        LV2_ATOM__Double,
        LV2_ATOM__Bool,
    ];
    uris.into_iter()
        .filter_map(|u| {
            let c = CString::new(u.as_str()).ok()?;
            let node = world.uri(&c);
            let range = text(world.value(node.ptr(), RDFS_RANGE)?.ptr());
            let kind = supported
                .iter()
                .find(|s| zonus_lv2_sys::uri(s).to_string_lossy() == range)?;
            let has = |prop: &'static [u8]| {
                world
                    .values(node.ptr(), LV2_CORE__portProperty)
                    .iter()
                    .any(|p| *p == zonus_lv2_sys::uri(prop).to_string_lossy())
            };
            let min = number(world.value(node.ptr(), LV2_CORE__minimum), 0.0);
            let max = number(world.value(node.ptr(), LV2_CORE__maximum), 1.0);
            let points = world.nodes(node.ptr(), LV2_CORE__scalePoint);
            let mut scale_points: Vec<(f32, String)> = points
                .iter()
                .filter_map(|p| {
                    let label = world.value(p.ptr(), RDFS_LABEL)?;
                    Some((
                        number(world.value(p.ptr(), RDF_VALUE), 0.0),
                        text(label.ptr()),
                    ))
                })
                .collect();
            scale_points.sort_by(|a, b| a.0.total_cmp(&b.0));
            let is = |t: &[u8]| *kind == t;
            Some(PatchParam {
                urid: map_cstr(&c),
                kind: map_cstr(zonus_lv2_sys::uri(kind)),
                control: Control {
                    name: world
                        .value(node.ptr(), RDFS_LABEL)
                        .map_or_else(|| u.clone(), |l| text(l.ptr())),
                    min,
                    max,
                    default: number(
                        world.value(node.ptr(), LV2_CORE__default),
                        (min + max) * 0.5,
                    ),
                    toggled: is(LV2_ATOM__Bool) || has(LV2_CORE__toggled),
                    integer: is(LV2_ATOM__Int) || is(LV2_ATOM__Long),
                    enumeration: has(LV2_CORE__enumeration),
                    scale_points,
                    sample_rate: false,
                },
                uri: u,
            })
        })
        .collect()
}
