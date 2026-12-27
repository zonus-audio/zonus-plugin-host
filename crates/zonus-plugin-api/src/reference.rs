//! How a project names a hosted plug-in: its format and its id, with the name, vendor and version
//! beside them. Deliberately no file path: a path breaks when a plug-in moves, and a shared
//! project would carry the names of its author's folders.

use crate::{Format, PluginDescriptor, PluginError, PluginResult};
use std::fmt;

impl Format {
    /// The name a project and the scan cache store the format under.
    pub const fn name(self) -> &'static str {
        match self {
            Format::Clap => "clap",
            Format::Vst3 => "vst3",
            Format::Au => "au",
            Format::Lv2 => "lv2",
            Format::Jsfx => "jsfx",
            Format::Fake => "fake",
        }
    }

    /// The format of a stored [`name`](Self::name). `None` for anything else, [`Format::Fake`]
    /// included: no project holds one.
    pub fn from_name(name: &str) -> Option<Format> {
        [
            Format::Clap,
            Format::Vst3,
            Format::Au,
            Format::Lv2,
            Format::Jsfx,
        ]
        .into_iter()
        .find(|f| f.name() == name)
    }
}

/// A hosted plug-in as a project stores it, made from the [`PluginDescriptor`] of a scan.
///
/// `format` and `id` alone say which plug-in it is; what `id` holds in each format is described at
/// [`PluginDescriptor::id`]. `version` picks among several installed files that offer it, and
/// `name` and `vendor` are for showing a plug-in this machine does not have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginRef {
    pub format: Format,
    pub id: String,
    pub name: String,
    pub vendor: String,
    pub version: String,
}

impl From<&PluginDescriptor> for PluginRef {
    fn from(d: &PluginDescriptor) -> Self {
        Self {
            format: d.format,
            id: d.id.clone(),
            name: d.name.clone(),
            vendor: d.vendor.clone(),
            version: d.version.clone(),
        }
    }
}

impl PluginRef {
    /// Whether `d` is the plug-in this names, in any version.
    pub fn names(&self, d: &PluginDescriptor) -> bool {
        self.format == d.format && self.id == d.id
    }

    /// The plug-in this names among `known`, which is in scan order: the one of the same version,
    /// else the first.
    pub fn resolve<'a>(&self, known: &'a [PluginDescriptor]) -> PluginResult<&'a PluginDescriptor> {
        let mut offered = known.iter().filter(|d| self.names(d));
        let first = offered
            .next()
            .ok_or_else(|| PluginError::NotFound(format!("{self} is not on this machine")))?;
        if first.version == self.version {
            return Ok(first);
        }
        Ok(offered.find(|d| d.version == self.version).unwrap_or(first))
    }
}

/// For a person: `Gain by Example (vst3)`; the id stands in for a missing name.
impl fmt::Display for PluginRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = if self.name.is_empty() {
            &self.id
        } else {
            &self.name
        };
        write!(f, "{name}")?;
        if !self.vendor.is_empty() {
            write!(f, " by {}", self.vendor)?;
        }
        write!(f, " ({})", self.format.name())
    }
}
