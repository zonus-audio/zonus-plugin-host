//! The Audio Unit host (P7, macOS): AUv2 through the C API (`AudioComponent`, `AudioUnit`),
//! components that ask for it (AUv3 extensions) instantiated asynchronously and out of process,
//! editors through the Cocoa view factory. Elsewhere the format lists nothing.

// Apple's constants keep their C names.
#![allow(non_upper_case_globals)]

#[cfg(target_os = "macos")]
mod cf;
#[cfg(target_os = "macos")]
mod editor;
#[cfg(target_os = "macos")]
mod events;
#[cfg(target_os = "macos")]
mod instance;
#[cfg(target_os = "macos")]
mod list;
#[cfg(target_os = "macos")]
mod processor;

#[cfg(target_os = "macos")]
pub use instance::AuInstance;

use zonus_plugin_api::*;

#[derive(Clone, Default)]
pub struct AuFormat;

impl AuFormat {
    pub fn new() -> Self {
        Self
    }

    /// Every Audio Unit the system knows of a kind a DAW hosts. Reads the component registry; no
    /// plug-in code runs.
    pub fn list() -> Vec<PluginDescriptor> {
        #[cfg(target_os = "macos")]
        return list::list();
        #[cfg(not(target_os = "macos"))]
        Vec::new()
    }

    #[cfg(target_os = "macos")]
    pub fn instantiate_au(&self, d: &PluginDescriptor) -> PluginResult<AuInstance> {
        AuInstance::create(d)
    }
}

impl PluginFormat for AuFormat {
    fn format(&self) -> Format {
        Format::Au
    }

    /// Audio Units are not files: `paths` are not used.
    fn scan(&self, _paths: &[std::path::PathBuf]) -> Vec<PluginResult<PluginDescriptor>> {
        Self::list().into_iter().map(Ok).collect()
    }

    fn instantiate(&self, d: &PluginDescriptor) -> PluginResult<Box<dyn PluginInstance>> {
        #[cfg(target_os = "macos")]
        return Ok(Box::new(self.instantiate_au(d)?));
        #[cfg(not(target_os = "macos"))]
        Err(PluginError::NotFound(format!(
            "{}: Audio Units exist only on macOS",
            d.name
        )))
    }
}
