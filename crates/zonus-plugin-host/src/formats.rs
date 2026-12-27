//! The one list of formats this host offers, read by the app and by the scanner alike: were there
//! two, both halves of a mismatch would fail silently (a format only the app knows finds nothing in
//! a scan, one only the scanner knows finds plug-ins that cannot be opened).

use crate::au::AuFormat;
use crate::clap::{self, ClapFormat, ClapLibrary, HostTheme};
use crate::jsfx::{self, JsfxFormat};
use crate::lv2::{self, Lv2Format};
use crate::vst3::{self, Vst3Format, Vst3Module};
use std::path::{Path, PathBuf};
use zonus_plugin_api::*;

/// Every format hosted, in scan order. Audio Units are found only on macOS, JSFX is built there
/// only for now, and LV2 on macOS and Linux.
pub const FORMATS: [Format; 5] = [
    Format::Clap,
    Format::Vst3,
    Format::Au,
    Format::Jsfx,
    Format::Lv2,
];

/// Every format as `zonus-plugin-api` sees it.
pub fn all_formats(theme: Option<HostTheme>) -> Vec<Box<dyn PluginFormat>> {
    vec![
        Box::new(theme.map_or_else(ClapFormat::new, ClapFormat::with_theme)),
        Box::new(Vst3Format::new()),
        Box::new(AuFormat::new()),
        Box::new(JsfxFormat::new()),
        Box::new(Lv2Format::new()),
    ]
}

/// The format a file is: by its extension, else (a JSFX has any name) by its content.
pub fn format_of(path: &Path) -> Option<Format> {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase());
    match ext.as_deref() {
        Some("clap") => Some(Format::Clap),
        Some("vst3") => Some(Format::Vst3),
        Some("lv2") if lv2::is_bundle(path) => Some(Format::Lv2),
        _ if jsfx::looks_like_jsfx(path) => Some(Format::Jsfx),
        _ => None,
    }
}

/// The default folders of every format.
pub fn default_search_paths() -> Vec<PathBuf> {
    let mut p = clap::default_search_paths();
    p.extend(vst3::default_search_paths());
    p.extend(jsfx::default_search_paths());
    p.extend(lv2::default_search_paths());
    p
}

/// Every plug-in file of every format under `dirs`.
pub fn find_plugin_files(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut f = clap::find_clap_files(dirs, true);
    f.extend(vst3::find_vst3_files(dirs, true));
    f.extend(lv2::find_lv2_bundles(dirs, true));
    // A JSFX is found by its content; a plug-in bundle is not searched for one.
    let not_bundles: Vec<PathBuf> = dirs
        .iter()
        .filter(|d| format_of(d).is_none_or(|f| f == Format::Jsfx))
        .cloned()
        .collect();
    f.extend(jsfx::find_jsfx_files(&not_bundles, true));
    f.sort();
    f.dedup();
    f
}

/// What is in one file. Loads it: the scanner's child does this, never the app. `searched` are the
/// folders the scan was given; a JSFX is named by its place in one ([`jsfx::effect_id`]).
pub fn scan_file(path: &Path, searched: &[PathBuf]) -> PluginResult<Vec<PluginDescriptor>> {
    match format_of(path) {
        Some(Format::Clap) => ClapFormat::scan_file(path),
        Some(Format::Vst3) => Vst3Format::scan_file(path),
        Some(Format::Jsfx) => JsfxFormat::scan_file(path, searched),
        Some(Format::Lv2) => Lv2Format::scan_file(path),
        _ => Err(PluginError::NotFound(format!(
            "{}: not a plug-in format this host knows",
            path.display()
        ))),
    }
}

/// Every plug-in under `dirs`, read in this process, plus the Audio Unit registry: for tools and
/// tests that name their own few folders (the oracle). Loads each file here, so the app never
/// calls it; it scans out of process ([`crate::scan`]). A file that fails is left out.
pub fn scan_in_process(dirs: &[PathBuf]) -> Vec<PluginDescriptor> {
    let mut found: Vec<PluginDescriptor> = find_plugin_files(dirs)
        .iter()
        .filter_map(|f| scan_file(f, dirs).ok())
        .flatten()
        .collect();
    found.extend(AuFormat::list());
    found
}

/// The loadable binary of a plug-in file, for the scan cache's change test.
pub fn binary_inside(path: &Path) -> Option<PathBuf> {
    match format_of(path)? {
        Format::Vst3 => Vst3Module::binary_inside(path),
        Format::Jsfx => Some(path.to_path_buf()),
        Format::Lv2 => Lv2Format::binary_inside(path),
        _ => ClapLibrary::binary_inside(path),
    }
}

/// An instance of a described plug-in.
pub fn instantiate(
    desc: &PluginDescriptor,
    theme: Option<HostTheme>,
) -> PluginResult<Box<dyn PluginInstance>> {
    match desc.format {
        Format::Clap => theme
            .map_or_else(ClapFormat::new, ClapFormat::with_theme)
            .instantiate(desc),
        Format::Vst3 => Vst3Format::new().instantiate(desc),
        Format::Au => AuFormat::new().instantiate(desc),
        Format::Jsfx => JsfxFormat::new().instantiate(desc),
        Format::Lv2 => Lv2Format::new().instantiate(desc),
        f => Err(PluginError::NotFound(format!(
            "{}: {f:?} is not hosted yet",
            desc.name
        ))),
    }
}
