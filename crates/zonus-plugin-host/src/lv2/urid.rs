//! The URID map every LV2 instance shares (`urid:map`, `urid:unmap`): one table for the process,
//! so a URI has the same number in every instance and in the host's own events.

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_void};
use std::sync::{Mutex, OnceLock};
use zonus_lv2_sys::*;

#[derive(Default)]
struct Table {
    ids: HashMap<CString, LV2_URID>,
    /// By id - 1; never shrinks, so a pointer handed out by `unmap` stays valid.
    uris: Vec<CString>,
}

fn table() -> &'static Mutex<Table> {
    static T: OnceLock<Mutex<Table>> = OnceLock::new();
    T.get_or_init(Mutex::default)
}

/// The number of a URI, assigning the next one on first sight.
pub fn map_cstr(uri: &CStr) -> LV2_URID {
    let mut t = table().lock().unwrap();
    if let Some(id) = t.ids.get(uri) {
        return *id;
    }
    let owned = uri.to_owned();
    t.uris.push(owned.clone());
    let id = t.uris.len() as LV2_URID;
    t.ids.insert(owned, id);
    id
}

/// The number of one of the LV2 headers' URI constants.
pub fn map(uri: &'static [u8]) -> LV2_URID {
    map_cstr(zonus_lv2_sys::uri(uri))
}

/// The URI of a number, or `None` for one never assigned.
pub fn unmap(id: LV2_URID) -> Option<String> {
    let t = table().lock().unwrap();
    let i = (id as usize).checked_sub(1)?;
    t.uris.get(i).map(|u| u.to_string_lossy().into_owned())
}

unsafe extern "C" fn map_fn(_: LV2_URID_Map_Handle, uri: *const c_char) -> LV2_URID {
    if uri.is_null() {
        return 0;
    }
    map_cstr(unsafe { CStr::from_ptr(uri) })
}

unsafe extern "C" fn unmap_fn(_: LV2_URID_Unmap_Handle, id: LV2_URID) -> *const c_char {
    let t = table().lock().unwrap();
    (id as usize)
        .checked_sub(1)
        .and_then(|i| t.uris.get(i))
        .map_or(std::ptr::null(), |u| u.as_ptr())
}

struct Features(LV2_URID_Map, LV2_URID_Unmap);
unsafe impl Sync for Features {}

static FEATURES: Features = Features(
    LV2_URID_Map {
        handle: std::ptr::null_mut(),
        map: Some(map_fn),
    },
    LV2_URID_Unmap {
        handle: std::ptr::null_mut(),
        unmap: Some(unmap_fn),
    },
);

/// The `urid:map` feature's data. A plug-in never writes it; the C API only wants it mutable.
pub fn map_feature() -> *mut LV2_URID_Map {
    (&FEATURES.0 as *const LV2_URID_Map).cast_mut()
}

/// The `urid:unmap` feature's data.
pub fn unmap_feature() -> *mut LV2_URID_Unmap {
    (&FEATURES.1 as *const LV2_URID_Unmap).cast_mut()
}

pub(crate) fn as_data<T>(p: *const T) -> *mut c_void {
    p.cast_mut().cast()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_uri_keeps_its_number_and_unmaps_back() {
        let a = map(LV2_ATOM__Sequence);
        let b = map(LV2_MIDI__MidiEvent);
        assert_ne!(a, 0);
        assert_ne!(a, b);
        assert_eq!(map(LV2_ATOM__Sequence), a);
        assert_eq!(
            unmap(b).as_deref(),
            Some("http://lv2plug.in/ns/ext/midi#MidiEvent")
        );
        let through_c = unsafe { map_fn(std::ptr::null_mut(), c"urn:zonus:x".as_ptr()) };
        assert_eq!(map_cstr(c"urn:zonus:x"), through_c);
        let back = unsafe { CStr::from_ptr(unmap_fn(std::ptr::null_mut(), through_c)) };
        assert_eq!(back, c"urn:zonus:x");
        assert!(unsafe { unmap_fn(std::ptr::null_mut(), 0) }.is_null());
    }
}
