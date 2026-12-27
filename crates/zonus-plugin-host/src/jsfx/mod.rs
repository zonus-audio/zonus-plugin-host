//! JSFX (P7) through ysfx (JoepVanlier's fork, the Apache-2.0 library, vendored in
//! `zonus-ysfx-sys`): REAPER's effects as plain source, compiled and run here.
//!
//! An effect is named by its path inside its effects folder ([`effect_id`]), which is the same on
//! every machine that has it; `PluginDescriptor::path` is the file it is loaded from here.
//!
//! `@gfx` is not a native view: the instance is a [`SoftwareView`](zonus_plugin_api::view::SoftwareView)
//! (`PluginInstance::software_view`, `Some` when the script has `@gfx`): it renders frames into
//! pixels the app owns and takes the mouse and the keys, and the app draws the frames through
//! `zonus-ui`. ysfx is built on macOS only for now (P7's Windows and Linux work waits for their
//! machines); elsewhere the format finds nothing.

#[cfg(target_os = "macos")]
mod instance;
#[cfg(target_os = "macos")]
pub use instance::JsfxInstance;

use std::io::Read;
use std::path::{Path, PathBuf};
use zonus_plugin_api::*;

/// Whether a file reads like a JSFX: a `desc:` line in its first 2 kB. REAPER's own effects carry
/// no extension, so the content is all there is to go by, and reading only the head is what keeps
/// a scan of a whole tree affordable.
pub fn looks_like_jsfx(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() || meta.len() == 0 || meta.len() > 4 * 1024 * 1024 {
        return false;
    }
    let mut head = [0u8; 2048];
    let n = std::fs::File::open(path)
        .and_then(|mut f| f.read(&mut head))
        .unwrap_or(0);
    String::from_utf8_lossy(&head[..n])
        .lines()
        .any(|l| l.trim_start().to_ascii_lowercase().starts_with("desc:"))
}

/// Every file that reads like a JSFX under `dirs`, any name, any extension.
pub fn find_jsfx_files(dirs: &[PathBuf], recursive: bool) -> Vec<PathBuf> {
    fn walk(dir: &Path, recursive: bool, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                // A plug-in or application bundle holds binaries, not effects: not read.
                let bundle = p.extension().is_some_and(|e| {
                    ["clap", "vst3", "component", "lv2", "app", "bundle"]
                        .iter()
                        .any(|b| e.eq_ignore_ascii_case(b))
                });
                if recursive && !bundle {
                    walk(&p, recursive, out);
                }
            } else if looks_like_jsfx(&p) {
                out.push(p);
            }
        }
    }
    let mut found = Vec::new();
    for d in dirs {
        if d.is_file() {
            if looks_like_jsfx(d) {
                found.push(d.clone());
            }
        } else {
            walk(d, recursive, &mut found);
        }
    }
    found.sort();
    found.dedup();
    found
}

/// REAPER's resource folder's `Effects`, where the effects a session names already are, and ours.
pub fn default_search_paths() -> Vec<PathBuf> {
    let home =
        std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    let Some(home) = home else { return Vec::new() };
    let (reaper, ours) = if cfg!(target_os = "macos") {
        (
            home.join("Library/Application Support/REAPER/Effects"),
            home.join("Library/Application Support/Zonus/Effects"),
        )
    } else if cfg!(windows) {
        let appdata =
            std::env::var_os("APPDATA").map_or_else(|| home.join("AppData/Roaming"), PathBuf::from);
        (
            appdata.join("REAPER/Effects"),
            appdata.join("Zonus/Effects"),
        )
    } else {
        (
            home.join(".config/REAPER/Effects"),
            home.join(".config/Zonus/Effects"),
        )
    };
    [reaper, ours].into_iter().filter(|p| p.is_dir()).collect()
}

/// The effects folder a file belongs to, `searched` being the folders the scan was given: one of
/// the [default folders](default_search_paths) when it is in one, else the outermost searched
/// folder it is in, so that naming a folder inside another beside it changes nothing, else (a file
/// given by itself) the folder it is in.
fn effects_folder(file: &Path, searched: &[PathBuf]) -> PathBuf {
    let holds = |d: &&PathBuf| file != d.as_path() && file.starts_with(d);
    default_search_paths()
        .iter()
        .find(holds)
        .or_else(|| {
            searched
                .iter()
                .filter(holds)
                .min_by_key(|d| d.components().count())
        })
        .cloned()
        .or_else(|| file.parent().map(Path::to_path_buf))
        .unwrap_or_default()
}

/// An effect's id: its path inside its effects folder, with `/` on every system. `searched` are the
/// folders the scan was given.
pub fn effect_id(file: &Path, searched: &[PathBuf]) -> String {
    let folder = effects_folder(file, searched);
    file.strip_prefix(&folder)
        .unwrap_or(file)
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

#[derive(Clone, Default)]
pub struct JsfxFormat;

impl JsfxFormat {
    pub fn new() -> Self {
        Self
    }

    /// One file: compiled to read its description (a JSFX that reads like one and will not
    /// compile is not a plug-in, and not an error here either). `searched` are the folders the scan
    /// was given, for the [`effect_id`].
    pub fn scan_file(path: &Path, searched: &[PathBuf]) -> PluginResult<Vec<PluginDescriptor>> {
        if !looks_like_jsfx(path) {
            return Err(PluginError::NotFound(format!(
                "{}: not a JSFX",
                path.display()
            )));
        }
        #[cfg(target_os = "macos")]
        return Ok(vec![instance::describe(path, effect_id(path, searched))?]);
        #[cfg(not(target_os = "macos"))]
        let _ = searched;
        #[cfg(not(target_os = "macos"))]
        Err(PluginError::NotFound(format!(
            "{}: JSFX is hosted on macOS only for now",
            path.display()
        )))
    }

    #[cfg(target_os = "macos")]
    pub fn instantiate_jsfx(&self, d: &PluginDescriptor) -> PluginResult<JsfxInstance> {
        JsfxInstance::create(d)
    }
}

impl PluginFormat for JsfxFormat {
    fn format(&self) -> Format {
        Format::Jsfx
    }

    fn scan(&self, paths: &[PathBuf]) -> Vec<PluginResult<PluginDescriptor>> {
        let dirs = if paths.is_empty() {
            default_search_paths()
        } else {
            paths.to_vec()
        };
        find_jsfx_files(&dirs, true)
            .iter()
            .map(|f| Self::scan_file(f, &dirs).map(|mut v| v.remove(0)))
            .collect()
    }

    fn instantiate(&self, d: &PluginDescriptor) -> PluginResult<Box<dyn PluginInstance>> {
        #[cfg(target_os = "macos")]
        return Ok(Box::new(self.instantiate_jsfx(d)?));
        #[cfg(not(target_os = "macos"))]
        Err(PluginError::NotFound(format!(
            "{}: JSFX is hosted on macOS only for now",
            d.name
        )))
    }
}
