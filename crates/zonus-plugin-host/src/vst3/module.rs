//! One loaded `.vst3` module: the library, its entry and exit, and its plugin factory.

use super::class_id::{ByteOrder, cid_text};
use std::collections::HashMap;
use std::ffi::{c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use vst3::Steinberg::*;
use vst3::{ComPtr, ComRef};
use zonus_plugin_api::{Format, PluginDescriptor};

/// A loaded VST3 module, shared by everything that uses it, reference-counted per file like a
/// CLAP library: the module's entry runs once while it is loaded, its exit when the last owner
/// goes.
pub struct Vst3Module {
    path: PathBuf,
    factory: Option<ComPtr<IPluginFactory>>,
    exit: Option<unsafe extern "system" fn() -> bool>,
    #[cfg(target_os = "macos")]
    bundle_ref: *const c_void,
    // Dropped last: the factory is released and the exit runs before the library is unloaded.
    _lib: libloading::Library,
}

unsafe impl Send for Vst3Module {}
unsafe impl Sync for Vst3Module {}

fn cache() -> &'static Mutex<HashMap<PathBuf, Weak<Vst3Module>>> {
    static C: OnceLock<Mutex<HashMap<PathBuf, Weak<Vst3Module>>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(target_os = "macos")]
mod cf {
    use std::ffi::c_void;
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        pub fn CFURLCreateFromFileSystemRepresentation(
            alloc: *const c_void,
            buf: *const u8,
            len: isize,
            dir: u8,
        ) -> *const c_void;
        pub fn CFBundleCreate(alloc: *const c_void, url: *const c_void) -> *const c_void;
        pub fn CFRelease(cf: *const c_void);
    }
}

pub(crate) fn text(buf: &[c_char]) -> String {
    let bytes: Vec<u8> = buf
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| *c as u8)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The architecture folder of a VST3 bundle on Windows and Linux.
fn arch_dir() -> &'static str {
    match (cfg!(windows), cfg!(target_arch = "aarch64")) {
        (true, true) => "arm64-win",
        (true, false) => "x86_64-win",
        (false, true) => "aarch64-linux",
        (false, false) => "x86_64-linux",
    }
}

impl Vst3Module {
    /// The loadable binary of a `.vst3`: inside `Contents/MacOS` on macOS (usually named after
    /// the bundle, not required to be), inside `Contents/<arch>` elsewhere; a plain file is its own.
    pub fn binary_inside(path: &Path) -> Option<PathBuf> {
        if !path.is_dir() {
            return Some(path.to_path_buf());
        }
        let stem = path.file_stem()?.to_string_lossy().into_owned();
        let dir = if cfg!(target_os = "macos") {
            path.join("Contents/MacOS")
        } else {
            path.join("Contents").join(arch_dir())
        };
        let named = if cfg!(target_os = "macos") {
            dir.join(&stem)
        } else if cfg!(windows) {
            dir.join(format!("{stem}.vst3"))
        } else {
            dir.join(format!("{stem}.so"))
        };
        if named.is_file() {
            return Some(named);
        }
        let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file())
            .collect();
        files.sort();
        files.into_iter().next()
    }

    pub fn open(path: &Path) -> Result<Arc<Vst3Module>, String> {
        let mut cache = cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(alive) = cache.get(path).and_then(Weak::upgrade) {
            return Ok(alive);
        }
        if !path.exists() {
            return Err(format!("does not exist: {}", path.display()));
        }
        let binary = Self::binary_inside(path)
            .filter(|b| b.is_file())
            .ok_or_else(|| {
                format!(
                    "{} holds no loadable binary",
                    path.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default()
                )
            })?;
        #[cfg(unix)]
        let (lib, handle) = {
            use libloading::os::unix::{Library, RTLD_LOCAL, RTLD_NOW};
            // RTLD_LOCAL for the same reason as a CLAP: a plugin's own copy of a library stays its own.
            let lib = unsafe { Library::open(Some(&binary), RTLD_LOCAL | RTLD_NOW) }
                .map_err(|e| format!("could not be loaded: {e}"))?;
            let handle = lib.into_raw();
            (
                libloading::Library::from(unsafe { Library::from_raw(handle) }),
                handle,
            )
        };
        #[cfg(windows)]
        let (lib, handle) = {
            let lib = unsafe { libloading::os::windows::Library::new(&binary) }
                .map_err(|e| format!("could not be loaded: {e}"))?;
            (
                libloading::Library::from(lib),
                std::ptr::null_mut::<c_void>(),
            )
        };
        let _ = handle;
        type EntryFn = unsafe extern "system" fn(*mut c_void) -> bool;
        type PlainFn = unsafe extern "system" fn() -> bool;
        let sym = |name: &[u8]| {
            unsafe { lib.get::<*const c_void>(name) }
                .ok()
                .map(|s| *s)
                .filter(|p| !p.is_null())
        };
        #[cfg(target_os = "macos")]
        let bundle_ref = {
            let p = path.as_os_str().as_encoded_bytes();
            let url = unsafe {
                cf::CFURLCreateFromFileSystemRepresentation(
                    std::ptr::null(),
                    p.as_ptr(),
                    p.len() as isize,
                    1,
                )
            };
            let b = if url.is_null() {
                std::ptr::null()
            } else {
                unsafe { cf::CFBundleCreate(std::ptr::null(), url) }
            };
            if !url.is_null() {
                unsafe { cf::CFRelease(url) };
            }
            b
        };
        // The module entry: bundleEntry(CFBundleRef) on macOS, InitDll() on Windows,
        // ModuleEntry(handle) on Linux. Older SDKs spelled the macOS one with a capital.
        let (entry_ok, exit) = if cfg!(target_os = "macos") {
            let entry = sym(b"bundleEntry\0").or_else(|| sym(b"BundleEntry\0"));
            let exit = sym(b"bundleExit\0").or_else(|| sym(b"BundleExit\0"));
            #[cfg(target_os = "macos")]
            let arg = bundle_ref as *mut c_void;
            #[cfg(not(target_os = "macos"))]
            let arg = std::ptr::null_mut();
            (
                entry.is_none_or(|e| unsafe {
                    std::mem::transmute::<*const c_void, EntryFn>(e)(arg)
                }),
                exit,
            )
        } else if cfg!(windows) {
            let entry = sym(b"InitDll\0");
            (
                entry.is_none_or(|e| unsafe { std::mem::transmute::<*const c_void, PlainFn>(e)() }),
                sym(b"ExitDll\0"),
            )
        } else {
            let entry = sym(b"ModuleEntry\0");
            (
                entry.is_none_or(|e| unsafe {
                    std::mem::transmute::<*const c_void, EntryFn>(e)(handle)
                }),
                sym(b"ModuleExit\0"),
            )
        };
        let exit = exit.map(|e| unsafe { std::mem::transmute::<*const c_void, PlainFn>(e) });
        let release_bundle = || {
            #[cfg(target_os = "macos")]
            if !bundle_ref.is_null() {
                unsafe { cf::CFRelease(bundle_ref) };
            }
        };
        if !entry_ok {
            release_bundle();
            return Err("its module entry refused to initialise".into());
        }
        type FactoryFn = unsafe extern "system" fn() -> *mut IPluginFactory;
        let factory = sym(b"GetPluginFactory\0")
            .map(|f| unsafe { std::mem::transmute::<*const c_void, FactoryFn>(f)() })
            .and_then(|p| unsafe { ComPtr::from_raw(p) });
        if factory.is_none() {
            if let Some(exit) = exit {
                unsafe { exit() };
            }
            release_bundle();
            return Err(
                "exports no GetPluginFactory: it is a shared library, but not a VST3".into(),
            );
        }
        let module = Arc::new(Vst3Module {
            path: path.to_path_buf(),
            factory,
            exit,
            #[cfg(target_os = "macos")]
            bundle_ref,
            _lib: lib,
        });
        cache.insert(path.to_path_buf(), Arc::downgrade(&module));
        Ok(module)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn factory(&self) -> ComRef<'_, IPluginFactory> {
        self.factory
            .as_ref()
            .expect("present while open")
            .as_com_ref()
    }

    /// Every class of category "Audio Module Class": the plugins in the file.
    pub fn descriptors(&self) -> Vec<PluginDescriptor> {
        let f = self.factory();
        let f2 = f.cast::<IPluginFactory2>();
        let mut factory_info: PFactoryInfo = unsafe { std::mem::zeroed() };
        let vendor = if unsafe { f.getFactoryInfo(&mut factory_info) } == kResultOk {
            text(&factory_info.vendor)
        } else {
            String::new()
        };
        let mut out = Vec::new();
        for i in 0..unsafe { f.countClasses() } {
            let mut info: PClassInfo = unsafe { std::mem::zeroed() };
            if unsafe { f.getClassInfo(i, &mut info) } != kResultOk
                || text(&info.category) != "Audio Module Class"
            {
                continue;
            }
            let mut d = PluginDescriptor {
                format: Format::Vst3,
                id: cid_text(&info.cid, ByteOrder::HERE),
                name: text(&info.name),
                vendor: vendor.clone(),
                version: String::new(),
                features: Vec::new(),
                description: String::new(),
                path: self.path.clone(),
            };
            if let Some(f2) = &f2 {
                let mut i2: PClassInfo2 = unsafe { std::mem::zeroed() };
                if unsafe { f2.getClassInfo2(i, &mut i2) } == kResultOk {
                    if !text(&i2.vendor).is_empty() {
                        d.vendor = text(&i2.vendor);
                    }
                    d.version = text(&i2.version);
                    // Subcategories are a '|'-separated list ("Fx|Dynamics", "Instrument|Synth").
                    d.features = text(&i2.subCategories)
                        .split('|')
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect();
                }
            }
            out.push(d);
        }
        out
    }
}

impl Drop for Vst3Module {
    fn drop(&mut self) {
        {
            let mut cache = cache().lock().unwrap_or_else(|e| e.into_inner());
            if cache.get(&self.path).is_some_and(|w| w.strong_count() == 0) {
                cache.remove(&self.path);
            }
        }
        self.factory = None;
        if let Some(exit) = self.exit {
            unsafe { exit() };
        }
        #[cfg(target_os = "macos")]
        if !self.bundle_ref.is_null() {
            unsafe { cf::CFRelease(self.bundle_ref) };
        }
    }
}
