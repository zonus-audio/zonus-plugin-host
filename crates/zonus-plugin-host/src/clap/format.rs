//! The CLAP format as `zonus-plugin-api` sees it: scanning and instantiating.

use super::instance::ClapInstance;
use super::library::ClapLibrary;
use super::main_state::HostTheme;
use super::paths::{default_search_paths, find_clap_files};
use std::path::PathBuf;
use zonus_plugin_api::*;

/// CLAP hosting. `scan` loads every library it finds, which runs each plugin's own code: it
/// belongs in the scanner process (see [`crate::scan`]), never in the app.
#[derive(Clone, Default)]
pub struct ClapFormat {
    theme: Option<HostTheme>,
}

impl ClapFormat {
    pub fn new() -> Self {
        Self::default()
    }

    /// Instances offer `eu.zonus.theme/1` with this theme.
    pub fn with_theme(theme: HostTheme) -> Self {
        Self { theme: Some(theme) }
    }

    /// Every plugin in one file, or why the file is not a CLAP.
    pub fn scan_file(path: &std::path::Path) -> PluginResult<Vec<PluginDescriptor>> {
        let lib = ClapLibrary::open(path)
            .map_err(|why| PluginError::LoadFailed(format!("{}: {why}", path.display())))?;
        Ok(lib.descriptors())
    }

    /// The instance itself, with what CLAP adds beyond the API (timers, file descriptors).
    pub fn instantiate_clap(&self, descriptor: &PluginDescriptor) -> PluginResult<ClapInstance> {
        let lib = ClapLibrary::open(&descriptor.path)
            .map_err(|why| PluginError::LoadFailed(format!("{}: {why}", descriptor.name)))?;
        ClapInstance::create(lib, &descriptor.id, self.theme.clone())
    }
}

impl PluginFormat for ClapFormat {
    fn format(&self) -> Format {
        Format::Clap
    }

    /// Files under `paths`, or under the default search paths (with `CLAP_PATH`) when empty.
    fn scan(&self, paths: &[PathBuf]) -> Vec<PluginResult<PluginDescriptor>> {
        let dirs = if paths.is_empty() {
            default_search_paths()
        } else {
            paths.to_vec()
        };
        let mut out = Vec::new();
        for file in find_clap_files(&dirs, true) {
            match Self::scan_file(&file) {
                Ok(found) => out.extend(found.into_iter().map(Ok)),
                Err(e) => out.push(Err(e)),
            }
        }
        out
    }

    fn instantiate(&self, descriptor: &PluginDescriptor) -> PluginResult<Box<dyn PluginInstance>> {
        Ok(Box::new(self.instantiate_clap(descriptor)?))
    }
}
