//! A plug-in's ports as the host uses them: audio grouped into a main port and a sidechain,
//! input controls as parameters (keyed `sym:<symbol>`), atom sequences
//! carrying MIDI, the transport and `patch:` messages.

use super::world::{Node, World, text};
use zonus_lv2_sys::*;
use zonus_plugin_api::{ParamFlags, ParamId, ParamInfo};

/// `lv2:isSideChain` (lv2core 1.18, without a constant in the C headers).
const IS_SIDE_CHAIN: &[u8] = b"http://lv2plug.in/ns/lv2core#isSideChain\0";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    AudioIn {
        side: bool,
    },
    AudioOut {
        side: bool,
    },
    ControlIn,
    ControlOut,
    AtomIn {
        midi: bool,
        time: bool,
    },
    AtomOut {
        midi: bool,
    },
    CvIn,
    CvOut,
    /// A port of a type the host does not know; left unconnected (lilv reports it optional or
    /// the plug-in was refused before).
    Other,
}

/// What a control (a control port, or a `patch:writable` property) declares about its values.
#[derive(Debug, Clone, Default)]
pub(crate) struct Control {
    pub name: String,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub toggled: bool,
    pub integer: bool,
    pub enumeration: bool,
    pub scale_points: Vec<(f32, String)>,
    /// `lv2:sampleRate`: the bounds are fractions of the sample rate (the values are Hz).
    pub sample_rate: bool,
}

impl Control {
    /// Plain bounds and default at `rate`: a missing or inverted range reads as 0..1.
    pub fn range(&self, rate: f64) -> (f64, f64, f64) {
        let k = if self.sample_rate { rate } else { 1.0 };
        let (min, max) = if self.min.is_finite() && self.max.is_finite() && self.max > self.min {
            (f64::from(self.min) * k, f64::from(self.max) * k)
        } else {
            (0.0, 1.0)
        };
        let default = if self.default.is_finite() {
            (f64::from(self.default) * k).clamp(min, max)
        } else {
            min
        };
        (min, max, default)
    }

    pub fn info(&self, id: ParamId, key: String, rate: f64, flags: ParamFlags) -> ParamInfo {
        let (min, max, default) = self.range(rate);
        ParamInfo {
            id,
            key,
            name: self.name.clone(),
            module: String::new(),
            min,
            max,
            default,
            flags: ParamFlags {
                stepped: self.toggled || self.integer || self.enumeration,
                ..flags
            },
        }
    }

    /// The value as the plug-in names it: a scale point's label, On/Off, a whole number.
    pub fn format(&self, value: f64) -> String {
        if let Some((_, label)) = self
            .scale_points
            .iter()
            .find(|(v, _)| (f64::from(*v) - value).abs() < 1e-6)
        {
            return label.clone();
        }
        if self.toggled {
            return if value > 0.5 { "On" } else { "Off" }.into();
        }
        if self.integer || self.enumeration {
            return format!("{}", value.round() as i64);
        }
        let s = format!("{value:.3}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }

    pub fn parse(&self, text: &str) -> Option<f64> {
        let t = text.trim();
        if let Some((v, _)) = self
            .scale_points
            .iter()
            .find(|(_, l)| l.eq_ignore_ascii_case(t))
        {
            return Some(f64::from(*v));
        }
        if self.toggled {
            match t.to_ascii_lowercase().as_str() {
                "on" => return Some(1.0),
                "off" => return Some(0.0),
                _ => {}
            }
        }
        t.parse().ok()
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Port {
    pub index: u32,
    pub symbol: String,
    pub kind: Kind,
    pub control: Control,
    /// `lv2:reportsLatency` / designation `lv2:latency`: the plug-in's latency in frames.
    pub latency: bool,
    /// Designation `lv2:enabled`: the plug-in's own bypass, inverted.
    pub enabled: bool,
    /// Designation `lv2:freeWheeling`: the host sets it; not a parameter.
    pub free_wheeling: bool,
    /// Designation `lv2:control`: the atom input `patch:Set` messages go to.
    pub control_input: bool,
    /// An atom port that takes `patch:Message`s.
    pub patch: bool,
    pub hidden: bool,
    pub automatable: bool,
    /// `rsz:minimumSize` of an atom port, bytes.
    pub min_size: usize,
}

impl Port {
    pub fn is_param(&self) -> bool {
        self.kind == Kind::ControlIn && !self.free_wheeling
    }

    pub fn param(&self, rate: f64) -> ParamInfo {
        self.control.info(
            ParamId(self.index),
            format!("sym:{}", self.symbol),
            rate,
            ParamFlags {
                automatable: self.automatable,
                stepped: false,
                bypass: self.enabled,
                hidden: self.hidden,
                read_only: false,
            },
        )
    }

    /// Its default value at `rate`.
    pub fn default_at(&self, rate: f64) -> f32 {
        if self.control.default.is_finite() || self.control.sample_rate {
            self.control.range(rate).2 as f32
        } else {
            0.0
        }
    }
}

/// Every port of a plug-in, by index.
pub(crate) fn read_ports(world: &World, plugin: *const LilvPlugin) -> Vec<Port> {
    let n = unsafe { lilv_plugin_get_num_ports(plugin) } as usize;
    let (mut mins, mut maxs, mut defs) = (vec![f32::NAN; n], vec![f32::NAN; n], vec![f32::NAN; n]);
    unsafe {
        lilv_plugin_get_port_ranges_float(
            plugin,
            mins.as_mut_ptr(),
            maxs.as_mut_ptr(),
            defs.as_mut_ptr(),
        )
    };
    let u = |c: &'static [u8]| world.node(c);
    let (input, output) = (u(LV2_CORE__InputPort), u(LV2_CORE__OutputPort));
    let (audio, control, cv, atom) = (
        u(LV2_CORE__AudioPort),
        u(LV2_CORE__ControlPort),
        u(LV2_CORE__CVPort),
        u(LV2_ATOM__AtomPort),
    );
    let side = u(IS_SIDE_CHAIN);
    let (toggled, integer, enumeration, sample_rate) = (
        u(LV2_CORE__toggled),
        u(LV2_CORE__integer),
        u(LV2_CORE__enumeration),
        u(LV2_CORE__sampleRate),
    );
    let reports_latency = u(LV2_CORE__reportsLatency);
    let (not_on_gui, not_automatic) =
        (u(LV2_PORT_PROPS__notOnGUI), u(LV2_PORT_PROPS__notAutomatic));
    let designation = u(LV2_CORE__designation);
    let (latency, enabled, free_wheeling, control_designation) = (
        u(LV2_CORE__latency),
        u(LV2_CORE__enabled),
        u(LV2_CORE__freeWheeling),
        u(LV2_CORE__control),
    );
    let (midi, time, patch) = (
        u(LV2_MIDI__MidiEvent),
        u(LV2_TIME__Position),
        u(LV2_PATCH__Message),
    );
    let min_size = u(LV2_RESIZE_PORT__minimumSize);

    (0..n)
        .map(|i| {
            let port = unsafe { lilv_plugin_get_port_by_index(plugin, i as u32) };
            let is = |class: &Node| unsafe { lilv_port_is_a(plugin, port, class.ptr()) };
            let has = |prop: &Node| unsafe { lilv_port_has_property(plugin, port, prop.ptr()) };
            let supports = |ev: &Node| unsafe { lilv_port_supports_event(plugin, port, ev.ptr()) };
            let get = |pred: &Node| Node(unsafe { lilv_port_get(plugin, port, pred.ptr()) });
            let designated = get(&designation);
            let designated_as = |d: &Node| {
                !designated.is_null() && unsafe { lilv_node_equals(designated.ptr(), d.ptr()) }
            };
            let (is_in, is_out) = (is(&input), is(&output));
            let kind = if is(&audio) {
                if is_in {
                    Kind::AudioIn { side: has(&side) }
                } else {
                    Kind::AudioOut { side: has(&side) }
                }
            } else if is(&control) {
                if is_in {
                    Kind::ControlIn
                } else {
                    Kind::ControlOut
                }
            } else if is(&atom) {
                if is_in {
                    Kind::AtomIn {
                        midi: supports(&midi),
                        time: supports(&time),
                    }
                } else {
                    Kind::AtomOut {
                        midi: supports(&midi),
                    }
                }
            } else if is(&cv) {
                if is_in { Kind::CvIn } else { Kind::CvOut }
            } else {
                Kind::Other
            };
            let _ = is_out;
            let size = get(&min_size);
            let min_size = if size.is_null() || !unsafe { lilv_node_is_int(size.ptr()) } {
                0
            } else {
                unsafe { lilv_node_as_int(size.ptr()) }.max(0) as usize
            };
            Port {
                index: i as u32,
                symbol: text(unsafe { lilv_port_get_symbol(plugin, port) }),
                kind,
                control: Control {
                    name: {
                        let n = Node(unsafe { lilv_port_get_name(plugin, port) });
                        text(n.ptr())
                    },
                    min: mins[i],
                    max: maxs[i],
                    default: defs[i],
                    toggled: has(&toggled),
                    integer: has(&integer),
                    enumeration: has(&enumeration),
                    scale_points: scale_points(plugin, port),
                    sample_rate: has(&sample_rate),
                },
                latency: has(&reports_latency) || designated_as(&latency),
                enabled: designated_as(&enabled),
                free_wheeling: designated_as(&free_wheeling),
                control_input: designated_as(&control_designation),
                patch: supports(&patch),
                hidden: has(&not_on_gui),
                automatable: !has(&not_automatic),
                min_size,
            }
        })
        .collect()
}

fn scale_points(plugin: *const LilvPlugin, port: *const LilvPort) -> Vec<(f32, String)> {
    let points = unsafe { lilv_port_get_scale_points(plugin, port) };
    if points.is_null() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut it = unsafe { lilv_scale_points_begin(points) };
    while !unsafe { lilv_scale_points_is_end(points, it) } {
        let p = unsafe { lilv_scale_points_get(points, it) };
        let value = unsafe { lilv_scale_point_get_value(p) };
        if unsafe { lilv_node_is_float(value) || lilv_node_is_int(value) } {
            out.push((
                unsafe { lilv_node_as_float(value) },
                text(unsafe { lilv_scale_point_get_label(p) }),
            ));
        }
        it = unsafe { lilv_scale_points_next(points, it) };
    }
    unsafe { lilv_scale_points_free(points) };
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out
}
