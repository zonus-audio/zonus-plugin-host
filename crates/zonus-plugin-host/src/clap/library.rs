//! One loaded `.clap` file: the shared library, its `clap_entry`, and its plugin factory.

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_void};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use zonus_clap_sys::*;
use zonus_plugin_api::{Format, PluginDescriptor};

/// A loaded CLAP library, shared by everything that uses it.
///
/// **Reference-counted, not opened per caller.** `clap_entry`'s `init` and `deinit` come in
/// matched pairs, and the spec allows repeated pairs; a plugin must tolerate them. This host
/// counts per file anyway and joins an existing open rather than initialising again: the
/// difference between a plugin that counts correctly and one that does not is invisible until it
/// is somebody else's machine. Two tracks loading the same plugin at once is ordinary, so the
/// lookup and the insert are under one mutex.
pub struct ClapLibrary {
    path: PathBuf,
    entry: *const clap_plugin_entry,
    factory: *const clap_plugin_factory,
    // Dropped last (fields drop in declaration order after `Drop::drop`): deinit runs first.
    _lib: libloading::Library,
}

// The entry and the plugin factory are thread-safe by the CLAP spec ("every method must be
// thread-safe"); the pointers stay valid for as long as the library is loaded, which `self` is.
unsafe impl Send for ClapLibrary {}
unsafe impl Sync for ClapLibrary {}

fn cache() -> &'static Mutex<HashMap<PathBuf, Weak<ClapLibrary>>> {
    static CACHE: std::sync::OnceLock<Mutex<HashMap<PathBuf, Weak<ClapLibrary>>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(unix)]
fn load(binary: &Path) -> Result<libloading::Library, String> {
    use libloading::os::unix::{Library, RTLD_LOCAL, RTLD_NOW};
    // RTLD_LOCAL, deliberately. A plugin is entitled to its own copy of anything,
    // and global symbols would let the first one loaded answer for every one after it.
    unsafe { Library::open(Some(binary), RTLD_LOCAL | RTLD_NOW) }
        .map(Into::into)
        .map_err(|e| e.to_string())
}

#[cfg(windows)]
fn load(binary: &Path) -> Result<libloading::Library, String> {
    unsafe { libloading::os::windows::Library::new(binary) }
        .map(Into::into)
        .map_err(|e| e.to_string())
}

impl ClapLibrary {
    /// The loadable binary of a `.clap`. On macOS a `.clap` is a bundle: the binary is inside
    /// `Contents/MacOS`, usually named after the bundle but not required to be, so the directory
    /// is read rather than guessed. Elsewhere the `.clap` is the binary.
    pub fn binary_inside(path: &Path) -> Option<PathBuf> {
        if cfg!(target_os = "macos") && path.is_dir() {
            let macos = path.join("Contents").join("MacOS");
            let named = macos.join(path.file_stem()?);
            if named.is_file() {
                return Some(named);
            }
            let mut files: Vec<PathBuf> = std::fs::read_dir(&macos)
                .ok()?
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.is_file()
                        && !p
                            .file_name()
                            .is_some_and(|n| n.to_string_lossy().starts_with('.'))
                })
                .collect();
            files.sort();
            return files.into_iter().next();
        }
        Some(path.to_path_buf())
    }

    /// Opens (or joins) the library at `path`, or says why not, in words a person can act on.
    pub fn open(path: &Path) -> Result<Arc<ClapLibrary>, String> {
        let mut cache = cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(alive) = cache.get(path).and_then(Weak::upgrade) {
            return Ok(alive);
        }
        // Told apart deliberately: "it is not there" and "there is nothing to load inside it"
        // send a person to two different places.
        if !path.exists() {
            return Err(format!("does not exist: {}", path.display()));
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let binary = Self::binary_inside(path)
            .filter(|b| b.is_file())
            .ok_or_else(|| {
                let inside = if path.is_dir() {
                    " inside Contents/MacOS"
                } else {
                    ""
                };
                format!("{name} holds no loadable binary{inside}")
            })?;
        let lib = load(&binary).map_err(|e| format!("could not be loaded: {e}"))?;
        // One exported symbol, by name, and that is the whole of the CLAP entry protocol.
        let entry = unsafe { lib.get::<*const clap_plugin_entry>(b"clap_entry\0") }
            .map(|s| *s)
            .ok()
            .filter(|e| !e.is_null())
            .ok_or("exports no clap_entry symbol: it is a shared library, but not a CLAP")?;
        let e = unsafe { &*entry };
        // Refused rather than attempted. The version is the plugin's statement about which ABI its
        // structs are laid out for; reading a 2.x struct through 1.x definitions is not a failure
        // that reports itself, it is a wrong answer or a crash.
        if !clap_version_is_compatible(e.clap_version) {
            return Err(format!(
                "speaks CLAP {}.{}, which this host cannot host (built against {CLAP_VERSION_MAJOR}.{CLAP_VERSION_MINOR})",
                e.clap_version.major, e.clap_version.minor
            ));
        }
        // init() takes the path of the .clap itself (the BUNDLE on macOS, not the binary inside
        // it), because that is what a plugin resolves its own resources against.
        let c_path =
            CString::new(path.to_string_lossy().as_bytes()).map_err(|_| "path holds a NUL")?;
        if !e.init.is_some_and(|init| unsafe { init(c_path.as_ptr()) }) {
            return Err("refused to initialise".into());
        }
        let factory = e.get_factory.map_or(std::ptr::null(), |f| unsafe {
            f(cstr(CLAP_PLUGIN_FACTORY_ID).as_ptr())
        }) as *const clap_plugin_factory;
        if factory.is_null() {
            if let Some(deinit) = e.deinit {
                unsafe { deinit() };
            }
            return Err("offers no plugin factory".into());
        }
        let lib = Arc::new(ClapLibrary {
            path: path.to_path_buf(),
            entry,
            factory,
            _lib: lib,
        });
        cache.insert(path.to_path_buf(), Arc::downgrade(&lib));
        Ok(lib)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn plugin_factory(&self) -> &clap_plugin_factory {
        unsafe { &*self.factory }
    }

    /// Any factory the library offers (`clap_plugin_entry.get_factory`), or null.
    pub fn factory(&self, id: &CStr) -> *const c_void {
        unsafe {
            (*self.entry)
                .get_factory
                .map_or(std::ptr::null(), |f| f(id.as_ptr()))
        }
    }

    /// Every plugin in the file. A descriptor without an id or a name (the two mandatory fields)
    /// is skipped: there is nothing to list.
    pub fn descriptors(&self) -> Vec<PluginDescriptor> {
        let f = self.plugin_factory();
        let (Some(count), Some(get)) = (f.get_plugin_count, f.get_plugin_descriptor) else {
            return Vec::new();
        };
        (0..unsafe { count(f) })
            .filter_map(|i| unsafe { get(f, i).as_ref() })
            .filter_map(|d| descriptor_from(d, &self.path))
            .collect()
    }
}

impl Drop for ClapLibrary {
    fn drop(&mut self) {
        {
            let mut cache = cache().lock().unwrap_or_else(|e| e.into_inner());
            if cache.get(&self.path).is_some_and(|w| w.strong_count() == 0) {
                cache.remove(&self.path);
            }
        }
        if let Some(deinit) = unsafe { (*self.entry).deinit } {
            unsafe { deinit() };
        }
    }
}

pub(crate) fn text(p: *const std::ffi::c_char) -> String {
    if p.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

/// CLAP's feature list: a NULL-terminated array of strings from a published vocabulary.
pub(crate) fn features_of(d: &clap_plugin_descriptor) -> Vec<String> {
    let mut out = Vec::new();
    let mut f = d.features;
    while !f.is_null() && !unsafe { *f }.is_null() {
        out.push(text(unsafe { *f }));
        f = unsafe { f.add(1) };
    }
    out
}

pub(crate) fn descriptor_from(d: &clap_plugin_descriptor, path: &Path) -> Option<PluginDescriptor> {
    if d.id.is_null() || d.name.is_null() {
        return None;
    }
    Some(PluginDescriptor {
        format: Format::Clap,
        id: text(d.id),
        name: text(d.name),
        vendor: text(d.vendor),
        version: text(d.version),
        features: features_of(d),
        description: text(d.description),
        path: path.to_path_buf(),
    })
}
