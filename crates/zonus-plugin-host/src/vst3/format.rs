//! The VST3 format as `zonus-plugin-api` sees it.

use super::instance::Vst3Instance;
use super::module::Vst3Module;
use super::paths::{default_search_paths, find_vst3_files};
use std::path::{Path, PathBuf};
use zonus_plugin_api::*;

#[derive(Clone, Default)]
pub struct Vst3Format;

impl Vst3Format {
    pub fn new() -> Self {
        Self
    }

    /// Every audio module in one file, or why it is not a VST3.
    pub fn scan_file(path: &Path) -> PluginResult<Vec<PluginDescriptor>> {
        let m = Vst3Module::open(path)
            .map_err(|why| PluginError::LoadFailed(format!("{}: {why}", path.display())))?;
        Ok(m.descriptors())
    }

    pub fn instantiate_vst3(&self, descriptor: &PluginDescriptor) -> PluginResult<Vst3Instance> {
        let m = Vst3Module::open(&descriptor.path)
            .map_err(|why| PluginError::LoadFailed(format!("{}: {why}", descriptor.name)))?;
        Vst3Instance::create(m, &descriptor.id)
    }
}

impl PluginFormat for Vst3Format {
    fn format(&self) -> Format {
        Format::Vst3
    }

    fn scan(&self, paths: &[PathBuf]) -> Vec<PluginResult<PluginDescriptor>> {
        let dirs = if paths.is_empty() {
            default_search_paths()
        } else {
            paths.to_vec()
        };
        let mut out = Vec::new();
        for file in find_vst3_files(&dirs, true) {
            match Self::scan_file(&file) {
                Ok(found) => out.extend(found.into_iter().map(Ok)),
                Err(e) => out.push(Err(e)),
            }
        }
        out
    }

    fn instantiate(&self, descriptor: &PluginDescriptor) -> PluginResult<Box<dyn PluginInstance>> {
        Ok(Box::new(self.instantiate_vst3(descriptor)?))
    }
}
