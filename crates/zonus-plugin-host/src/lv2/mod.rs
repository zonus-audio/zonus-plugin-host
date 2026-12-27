//! LV2 (P7) through lilv and suil (vendored in `zonus-lv2-sys`): a description names the plug-in by
//! its URI, parameters are keyed `sym:<port symbol>`, state is lilv's Turtle.
//!
//! A plug-in is a bundle, a `<name>.lv2` folder with a `manifest.ttl`, which may describe several.
//! Each instance has a lilv world of its own that loads only its bundle. Built natively on macOS
//! and Linux; on Windows (its machine is not here yet) the format finds nothing.

#[cfg(not(windows))]
mod editor;
#[cfg(not(windows))]
mod events;
#[cfg(not(windows))]
mod instance;
#[cfg(not(windows))]
mod live;
#[cfg(not(windows))]
mod params;
#[cfg(not(windows))]
mod ports;
#[cfg(not(windows))]
mod presets;
#[cfg(not(windows))]
mod processor;
#[cfg(not(windows))]
mod ring;
#[cfg(not(windows))]
mod shared;
#[cfg(not(windows))]
mod state;
#[cfg(not(windows))]
mod state_paths;
#[cfg(not(windows))]
pub mod urid;
#[cfg(not(windows))]
mod worker;
#[cfg(not(windows))]
mod world;

#[cfg(not(windows))]
pub use instance::Lv2Instance;

use std::path::{Path, PathBuf};
use zonus_plugin_api::*;

/// Whether a path is an LV2 bundle: a folder named `*.lv2` holding a `manifest.ttl`.
pub fn is_bundle(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("lv2"))
        && path.join("manifest.ttl").is_file()
}

/// Every bundle under `dirs` (a bundle is not searched inside).
pub fn find_lv2_bundles(dirs: &[PathBuf], recursive: bool) -> Vec<PathBuf> {
    fn walk(dir: &Path, recursive: bool, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let p = e.path();
            if is_bundle(&p) {
                out.push(p);
            } else if recursive && p.is_dir() {
                walk(&p, recursive, out);
            }
        }
    }
    let mut found = Vec::new();
    for d in dirs {
        if is_bundle(d) {
            found.push(d.clone());
        } else {
            walk(d, recursive, &mut found);
        }
    }
    found.sort();
    found.dedup();
    found
}

/// lilv's default `LV2_PATH` for the platform, the folders that exist.
pub fn default_search_paths() -> Vec<PathBuf> {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .unwrap_or_default();
    let dirs: Vec<PathBuf> = if cfg!(target_os = "macos") {
        vec![
            home.join(".lv2"),
            home.join("Library/Audio/Plug-Ins/LV2"),
            "/usr/local/lib/lv2".into(),
            "/usr/lib/lv2".into(),
            "/Library/Audio/Plug-Ins/LV2".into(),
        ]
    } else if cfg!(windows) {
        ["APPDATA", "COMMONPROGRAMFILES"]
            .iter()
            .filter_map(|v| std::env::var_os(v).map(|d| PathBuf::from(d).join("LV2")))
            .collect()
    } else {
        vec![
            home.join(".lv2"),
            "/usr/local/lib/lv2".into(),
            "/usr/lib/lv2".into(),
        ]
    };
    dirs.into_iter().filter(|d| d.is_dir()).collect()
}

#[derive(Clone, Default)]
pub struct Lv2Format;

impl Lv2Format {
    pub fn new() -> Self {
        Self
    }

    /// The plug-ins one bundle describes. Reads Turtle only; nothing is loaded.
    pub fn scan_file(bundle: &Path) -> PluginResult<Vec<PluginDescriptor>> {
        #[cfg(not(windows))]
        return scan::describe(bundle);
        #[cfg(windows)]
        Err(PluginError::NotFound(format!(
            "{}: LV2 is not hosted on Windows yet",
            bundle.display()
        )))
    }

    /// The library the bundle's (first) plug-in loads, for the scan cache's change test.
    pub fn binary_inside(bundle: &Path) -> Option<PathBuf> {
        #[cfg(not(windows))]
        return scan::library(bundle);
        #[cfg(windows)]
        {
            let _ = bundle;
            None
        }
    }

    #[cfg(not(windows))]
    pub fn instantiate_lv2(&self, d: &PluginDescriptor) -> PluginResult<Lv2Instance> {
        Lv2Instance::create(d)
    }
}

impl PluginFormat for Lv2Format {
    fn format(&self) -> Format {
        Format::Lv2
    }

    fn scan(&self, paths: &[PathBuf]) -> Vec<PluginResult<PluginDescriptor>> {
        let dirs = if paths.is_empty() {
            default_search_paths()
        } else {
            paths.to_vec()
        };
        find_lv2_bundles(&dirs, true)
            .iter()
            .flat_map(|b| match Self::scan_file(b) {
                Ok(v) => v.into_iter().map(Ok).collect(),
                Err(e) => vec![Err(e)],
            })
            .collect()
    }

    fn instantiate(&self, d: &PluginDescriptor) -> PluginResult<Box<dyn PluginInstance>> {
        #[cfg(not(windows))]
        return Ok(Box::new(self.instantiate_lv2(d)?));
        #[cfg(windows)]
        Err(PluginError::NotFound(format!(
            "{}: LV2 is not hosted on Windows yet",
            d.name
        )))
    }
}

#[cfg(not(windows))]
mod scan {
    use super::world::{World, file_path, text};
    use std::path::{Path, PathBuf};
    use zonus_lv2_sys::*;
    use zonus_plugin_api::*;

    /// CLAP's feature words from the plug-in's classes (`rdf:type`), read directly: the
    /// class hierarchy lives in the LV2 spec bundles, which a world of one bundle has not loaded.
    fn features(world: &World, plugin: *const LilvPlugin) -> Vec<String> {
        let types = world.values(
            unsafe { lilv_plugin_get_uri(plugin) },
            b"http://www.w3.org/1999/02/22-rdf-syntax-ns#type\0",
        );
        let is = |c: &'static [u8]| {
            let want = zonus_lv2_sys::uri(c).to_string_lossy();
            types.iter().any(|t| *t == want)
        };
        let word = if is(LV2_CORE__InstrumentPlugin) || is(LV2_CORE__GeneratorPlugin) {
            "instrument"
        } else if is(b"http://lv2plug.in/ns/lv2core#MIDIPlugin\0") {
            "note-effect"
        } else if is(LV2_CORE__AnalyserPlugin) {
            "analyzer"
        } else {
            "audio-effect"
        };
        vec![word.to_string()]
    }

    fn version(world: &World, plugin: *const LilvPlugin) -> String {
        let uri = unsafe { lilv_plugin_get_uri(plugin) };
        let num = |p: &'static [u8]| {
            world
                .value(uri, p)
                .filter(|n| unsafe { lilv_node_is_int(n.ptr()) })
                .map(|n| unsafe { lilv_node_as_int(n.ptr()) })
        };
        match (num(LV2_CORE__minorVersion), num(LV2_CORE__microVersion)) {
            (Some(minor), Some(micro)) => format!("{minor}.{micro}"),
            (Some(minor), None) => minor.to_string(),
            _ => String::new(),
        }
    }

    pub fn describe(bundle: &Path) -> PluginResult<Vec<PluginDescriptor>> {
        let world = World::with_bundle(bundle)?;
        let found: Vec<PluginDescriptor> = world
            .plugins()
            .into_iter()
            .map(|p| {
                let owned = |n: *mut LilvNode| {
                    let s = text(n);
                    if !n.is_null() {
                        unsafe { lilv_node_free(n) };
                    }
                    s
                };
                PluginDescriptor {
                    format: Format::Lv2,
                    id: text(unsafe { lilv_plugin_get_uri(p) }),
                    name: owned(unsafe { lilv_plugin_get_name(p) }),
                    vendor: owned(unsafe { lilv_plugin_get_author_name(p) }),
                    version: version(&world, p),
                    features: features(&world, p),
                    description: String::new(),
                    path: bundle.to_path_buf(),
                }
            })
            .collect();
        if found.is_empty() {
            return Err(PluginError::NotFound(format!(
                "{}: the bundle describes no plug-in",
                bundle.display()
            )));
        }
        Ok(found)
    }

    pub fn library(bundle: &Path) -> Option<PathBuf> {
        let world = World::with_bundle(bundle).ok()?;
        let p = *world.plugins().first()?;
        file_path(unsafe { lilv_plugin_get_library_uri(p) })
    }
}
