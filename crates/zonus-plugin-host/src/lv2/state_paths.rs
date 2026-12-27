//! The files a plug-in's state names (`state:mapPath`).
//!
//! The LV2 standard has a plug-in pass every path through the host on its way into a state and
//! back, so that the host decides what the state holds:
//!
//! - a file inside the plug-in's own bundle is named by its path there, which every other copy of
//!   the plug-in has too;
//! - any other file (a sample the person chose) keeps its absolute path, the one exception the
//!   project format makes: the plug-in finds it again on this machine, and on another one only if
//!   it is at the same place there.

use std::ffi::{CStr, c_char, c_void};
use std::path::{Component, Path, PathBuf};
use zonus_lv2_sys::*;

fn in_state(bundle: &Path, path: &str) -> String {
    let file = Path::new(path);
    if !file.is_absolute() {
        return path.into();
    }
    // The plug-in may have reached its bundle through a link.
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    if let Ok(inside) = real(file).strip_prefix(real(bundle)) {
        let names: Vec<_> = inside
            .components()
            .filter_map(|c| match c {
                Component::Normal(n) => Some(n.to_string_lossy()),
                _ => None,
            })
            .collect();
        return names.join("/");
    }
    path.into()
}

fn on_disk(bundle: &Path, path: &str) -> PathBuf {
    if path.is_empty() {
        return PathBuf::new();
    }
    // An absolute path (a file outside the bundle) stays what it is.
    bundle.join(path)
}

unsafe extern "C" {
    /// C's: the caller frees what it gets with `state:freePath`, which is lilv's own and calls
    /// `free`, or with `free` itself.
    fn strdup(s: *const c_char) -> *mut c_char;
}

unsafe fn mapped(
    handle: *mut c_void,
    path: *const c_char,
    map: impl Fn(&Path, &str) -> String,
) -> *mut c_char {
    if handle.is_null() || path.is_null() {
        return std::ptr::null_mut();
    }
    let bundle = unsafe { &*(handle as *const PathBuf) };
    let text = map(bundle, &unsafe { CStr::from_ptr(path) }.to_string_lossy());
    std::ffi::CString::new(text).map_or(std::ptr::null_mut(), |c| unsafe { strdup(c.as_ptr()) })
}

unsafe extern "C" fn abstract_path(handle: *mut c_void, path: *const c_char) -> *mut c_char {
    unsafe { mapped(handle, path, in_state) }
}

unsafe extern "C" fn absolute_path(handle: *mut c_void, path: *const c_char) -> *mut c_char {
    unsafe {
        mapped(handle, path, |bundle, p| {
            on_disk(bundle, p).to_string_lossy().into_owned()
        })
    }
}

/// An instance's features with this `state:mapPath` among them, for one save or restore.
pub(crate) struct WithPaths {
    list: Vec<*const LV2_Feature>,
    // What the list points to, boxed so that it stays put.
    _feature: Box<LV2_Feature>,
    _map: Box<LV2_State_Map_Path>,
    _bundle: Box<PathBuf>,
}

impl WithPaths {
    /// `features` is a null-terminated list that outlives this one.
    pub unsafe fn new(bundle: &Path, features: *const *const LV2_Feature) -> Self {
        let mut bundle = Box::new(bundle.to_path_buf());
        let mut map = Box::new(LV2_State_Map_Path {
            handle: (&mut *bundle as *mut PathBuf).cast(),
            abstract_path: Some(abstract_path),
            absolute_path: Some(absolute_path),
        });
        let feature = Box::new(LV2_Feature {
            URI: uri(LV2_STATE__mapPath).as_ptr(),
            data: (&mut *map as *mut LV2_State_Map_Path).cast(),
        });
        let mut list = Vec::new();
        let mut at = features;
        unsafe {
            while !at.is_null() && !(*at).is_null() {
                list.push(*at);
                at = at.add(1);
            }
        }
        list.push(&*feature);
        list.push(std::ptr::null());
        Self {
            list,
            _feature: feature,
            _map: map,
            _bundle: bundle,
        }
    }

    pub fn features(&self) -> *const *const LV2_Feature {
        self.list.as_ptr()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_state_names_the_bundle_s_files_by_their_place_in_it_and_others_by_their_path() {
        let bundle = Path::new("/Users/somebody/.lv2/thing.lv2");
        let kept = in_state(bundle, "/Users/somebody/.lv2/thing.lv2/samples/kick.wav");
        assert_eq!(kept, "samples/kick.wav");
        assert_eq!(
            on_disk(Path::new("/usr/lib/lv2/thing.lv2"), &kept),
            Path::new("/usr/lib/lv2/thing.lv2/samples/kick.wav"),
            "another copy finds its own"
        );
        let elsewhere = "/Users/somebody/Music/kick.wav";
        assert_eq!(in_state(bundle, elsewhere), elsewhere);
        assert_eq!(on_disk(bundle, elsewhere), Path::new(elsewhere));
        assert_eq!(in_state(bundle, "samples/kick.wav"), "samples/kick.wav");
        assert_eq!(
            (in_state(bundle, ""), on_disk(bundle, "")),
            Default::default()
        );
    }
}
