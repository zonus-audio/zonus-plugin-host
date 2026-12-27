//! A Device box becoming a plugin instance: what the runtime asks for, and how the box's saved
//! parameter values reach the instance.
//!
//! The engine builds its runtime from boxes and may not name a plugin host, so it asks a
//! [`DeviceFactory`] the app hands it. The caller keeps the order: create, load the box's
//! `state` when it has one (all a hosted plug-in keeps, or what a native device's parameters do not
//! carry), then apply the box's `param.<key>` values over it, because they are the truth.

use crate::{ParamInfo, PluginInstance, PluginRef, PluginResult};

/// What a Device box names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceRequest<'a> {
    /// A Zonus device by its registry id (`deviceId`).
    Native { device_id: &'a str },
    /// A hosted plug-in by the reference the project stores (`plugin`).
    Hosted { plugin: &'a PluginRef },
}

/// Makes the instances a runtime needs, on the main thread. `PluginError::NotFound` means "this
/// machine cannot make it": the runtime keeps a stand-in so the chain sounds as it did
/// (missing-devices-design).
pub trait DeviceFactory {
    fn create(&mut self, request: &DeviceRequest<'_>) -> PluginResult<Box<dyn PluginInstance>>;
}

/// How a Device box stores its `param.<key>` values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SavedValues {
    /// A native device's: the parameter's real value.
    Plain,
    /// A hosted plug-in's: normalised 0..1.
    Normalised,
}

/// The plain value of a normalised one: clamped to 0..1, and a stepped parameter rounded to the
/// value the plugin is going to hold anyway (the C++ CLAP host's lesson: a switch set to 0.35 read
/// back 0.35 here and 0 from the plugin).
pub fn plain_from_normalised(info: &ParamInfo, normalised: f64) -> f64 {
    let v = info.min + normalised.clamp(0.0, 1.0) * (info.max - info.min);
    if info.flags.stepped {
        v.round()
            .clamp(info.min.min(info.max), info.max.max(info.min))
    } else {
        v
    }
}

/// Applies a box's saved values, by stable key, as the C++ app does: a key the instance does not
/// have is skipped. Returns how many were applied. Main thread, outside any block.
pub fn apply_saved_params<'k>(
    instance: &mut dyn PluginInstance,
    values: impl IntoIterator<Item = (&'k str, f64)>,
    kind: SavedValues,
) -> usize {
    let params = instance.params();
    let mut applied = 0;
    for (key, value) in values {
        let Some(info) = params.iter().find(|p| p.key == key) else {
            continue;
        };
        let plain = match kind {
            SavedValues::Plain => value,
            SavedValues::Normalised => plain_from_normalised(info, value),
        };
        instance.set_param(info.id, plain);
        applied += 1;
    }
    applied
}
