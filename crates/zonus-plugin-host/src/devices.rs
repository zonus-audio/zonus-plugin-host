//! The C++ devices' CLAP bundle (`ZonusDevices.clap`, lane E) as the runtime's
//! [`DeviceFactory`], and hosted CLAP plug-ins beside it.
//!
//! A native Device box names a registry id (`deviceId`); the bundle's plugin for it is
//! `eu.zonus.devices.<id>` (deliberately not the per-device products' ids, which expose
//! normalised parameters). A hosted box names a plug-in by its `PluginRef`, resolved among the
//! plug-ins a scan found and opened through the one list of formats.

use crate::clap::{ClapFormat, ClapLibrary, HostTheme};
use crate::formats;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use zonus_plugin_api::devices::{DeviceFactory, DeviceRequest};
use zonus_plugin_api::{PluginDescriptor, PluginError, PluginInstance, PluginResult};

/// The bundle's plugin-id prefix: `<prefix><registry id>`.
pub const DEVICE_ID_PREFIX: &str = "eu.zonus.devices.";

/// The bundle's file name.
pub const BUNDLE_NAME: &str = "ZonusDevices.clap";

/// Where the app finds the bundle: `ZONUS_DEVICES_CLAP` first (development, tests), then beside
/// the binary, then a macOS app's `Contents/PlugIns` (the binary being in `Contents/MacOS`).
pub fn find_bundle(exe_dir: &Path) -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("ZONUS_DEVICES_CLAP")
        .map(PathBuf::from)
        .filter(|p| p.exists())
    {
        return Some(p);
    }
    [
        exe_dir.join(BUNDLE_NAME),
        exe_dir.join("../PlugIns").join(BUNDLE_NAME),
    ]
    .into_iter()
    .find(|p| p.exists())
}

pub struct BundleDeviceFactory {
    library: Arc<ClapLibrary>,
    descriptors: Vec<PluginDescriptor>,
    format: ClapFormat,
    theme: Option<HostTheme>,
    prefix: String,
    known: Vec<PluginDescriptor>,
}

impl BundleDeviceFactory {
    /// Opens the bundle (it stays loaded for as long as the factory or an instance lives).
    pub fn open(bundle: &Path) -> PluginResult<Self> {
        let library = ClapLibrary::open(bundle)
            .map_err(|why| PluginError::LoadFailed(format!("{}: {why}", bundle.display())))?;
        let descriptors = library.descriptors();
        Ok(Self {
            library,
            descriptors,
            format: ClapFormat::new(),
            theme: None,
            prefix: DEVICE_ID_PREFIX.into(),
            known: Vec::new(),
        })
    }

    /// Instances get the host theme extension with this theme.
    pub fn with_theme(mut self, theme: HostTheme) -> Self {
        self.format = ClapFormat::with_theme(theme.clone());
        self.theme = Some(theme);
        self
    }

    /// The plug-ins a scan found (`ScanCache::plugins`), in scan order, among which a hosted box's
    /// reference resolves.
    pub fn with_known_plugins(mut self, known: Vec<PluginDescriptor>) -> Self {
        self.known = known;
        self
    }

    /// Another plugin-id prefix (tests run against a bundle of their own).
    pub fn with_id_prefix(mut self, prefix: &str) -> Self {
        self.prefix = prefix.into();
        self
    }

    pub fn library(&self) -> &Arc<ClapLibrary> {
        &self.library
    }

    /// The registry ids of every device in the bundle, sorted.
    pub fn device_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .descriptors
            .iter()
            .filter_map(|d| d.id.strip_prefix(&self.prefix).map(str::to_string))
            .collect();
        ids.sort();
        ids
    }
}

impl DeviceFactory for BundleDeviceFactory {
    fn create(&mut self, request: &DeviceRequest<'_>) -> PluginResult<Box<dyn PluginInstance>> {
        match *request {
            DeviceRequest::Native { device_id } => {
                let id = format!("{}{device_id}", self.prefix);
                let desc = self
                    .descriptors
                    .iter()
                    .find(|d| d.id == id)
                    .ok_or_else(|| {
                        PluginError::NotFound(format!("the device bundle has no {device_id}"))
                    })?;
                Ok(Box::new(self.format.instantiate_clap(desc)?))
            }
            DeviceRequest::Hosted { plugin } => {
                formats::instantiate(plugin.resolve(&self.known)?, self.theme.clone())
            }
        }
    }
}
