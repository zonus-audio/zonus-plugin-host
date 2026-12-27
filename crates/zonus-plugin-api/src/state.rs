//! A plug-in's state: named parts of raw bytes, as the plug-in's format hands them over. How they
//! are written into a project (base64, JSON) is the app's business.

use crate::{PluginError, PluginResult};

/// The parts of one plug-in's state, in the order they were added.
///
/// | format | parts |
/// |---|---|
/// | CLAP | [`DATA`](Self::DATA): what the state extension wrote |
/// | VST3 | [`COMPONENT`](Self::COMPONENT) and, from a separate controller that keeps a state, [`CONTROLLER`](Self::CONTROLLER) |
/// | AU | [`DATA`](Self::DATA): the class info as a binary property list |
/// | LV2 | [`DATA`](Self::DATA): the state in Turtle |
/// | JSFX | [`SLIDERS`](Self::SLIDERS): per slider its index (`u32`) and value (`f64`), little-endian; [`DATA`](Self::DATA): what `@serialize` wrote |
///
/// A part may be empty: that is what the plug-in wrote, and not the same as a missing one. Parts
/// a format does not know are ignored by it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PluginState {
    parts: Vec<(String, Vec<u8>)>,
}

impl PluginState {
    pub const DATA: &'static str = "data";
    pub const COMPONENT: &'static str = "component";
    pub const CONTROLLER: &'static str = "controller";
    pub const SLIDERS: &'static str = "sliders";

    /// A state without parts.
    pub fn new() -> Self {
        Self::default()
    }

    /// This state with `name` added (or replaced).
    pub fn with(mut self, name: impl Into<String>, bytes: impl Into<Vec<u8>>) -> Self {
        self.set(name, bytes);
        self
    }

    /// Adds a part, or replaces the bytes of the one with this name where it stands.
    pub fn set(&mut self, name: impl Into<String>, bytes: impl Into<Vec<u8>>) {
        let (name, bytes) = (name.into(), bytes.into());
        match self.parts.iter_mut().find(|(n, _)| *n == name) {
            Some(part) => part.1 = bytes,
            None => self.parts.push((name, bytes)),
        }
    }

    pub fn get(&self, name: &str) -> Option<&[u8]> {
        self.iter().find(|(n, _)| *n == name).map(|(_, b)| b)
    }

    /// A part the format cannot do without: [`PluginError::BadState`] when it is missing.
    pub fn require(&self, name: &str) -> PluginResult<&[u8]> {
        self.get(name)
            .ok_or_else(|| PluginError::BadState(format!("it has no part named {name:?}")))
    }

    /// Every part, in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &[u8])> {
        self.parts.iter().map(|(n, b)| (n.as_str(), b.as_slice()))
    }

    /// Whether it has no parts at all.
    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }

    /// The bytes of all parts together.
    pub fn byte_len(&self) -> usize {
        self.parts.iter().map(|(_, b)| b.len()).sum()
    }
}

impl<N: Into<String>, B: Into<Vec<u8>>> FromIterator<(N, B)> for PluginState {
    fn from_iter<I: IntoIterator<Item = (N, B)>>(parts: I) -> Self {
        let mut state = Self::new();
        for (name, bytes) in parts {
            state.set(name, bytes);
        }
        state
    }
}
