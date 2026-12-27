//! A small LV2 plugin for the LV2 host's tests (`urn:zonus:test:lv2`, described in `bundle/`):
//! stereo audio plus a sidechain, three input controls, a peak meter and a latency report, MIDI
//! in and out through atom sequences, `time:Position`, state, a worker, and a Cocoa UI.
//!
//! Output is `(input + sidechain) * gain`, then the mode (0 normal, 1 swap, 2 mono) and the
//! invert toggle. Each note-on comes back an octave up; a CC 20 schedules work that answers with
//! twice its value. State keeps the count of notes received and the `patch:writable` level
//! (which scales the output); a `cutoff` port has `lv2:sampleRate` bounds; `bundle/presets.ttl`
//! holds one preset. A file it is told to use (`zonus_lv2_test_set_file`) goes into the state as an
//! `atom:Path`, through `state:mapPath`.

mod plugin;
mod probe;
mod ui;

use std::ffi::{CStr, c_char};
use zonus_lv2_sys::*;

pub const URI: &CStr = c"urn:zonus:test:lv2";
pub const UI_URI: &CStr = c"urn:zonus:test:lv2#ui";
pub const NOTES_KEY: &CStr = c"urn:zonus:test:lv2#notes";
pub const LEVEL_KEY: &CStr = c"urn:zonus:test:lv2#level";
pub const FILE_KEY: &CStr = c"urn:zonus:test:lv2#file";

/// The LV2 options and feature lookups both plugin and UI do.
pub(crate) unsafe fn feature(
    features: *const *const LV2_Feature,
    uri: &'static [u8],
) -> *mut std::ffi::c_void {
    if features.is_null() {
        return std::ptr::null_mut();
    }
    let want = zonus_lv2_sys::uri(uri);
    let mut f = features;
    unsafe {
        while !(*f).is_null() {
            if CStr::from_ptr((**f).URI) == want {
                return (**f).data;
            }
            f = f.add(1);
        }
    }
    std::ptr::null_mut()
}

pub(crate) unsafe fn map(m: *const LV2_URID_Map, uri: &'static [u8]) -> LV2_URID {
    unsafe { ((*m).map.unwrap())((*m).handle, zonus_lv2_sys::uri(uri).as_ptr()) }
}

pub(crate) unsafe fn map_c(m: *const LV2_URID_Map, uri: &CStr) -> LV2_URID {
    unsafe { ((*m).map.unwrap())((*m).handle, uri.as_ptr()) }
}

#[unsafe(no_mangle)]
pub extern "C" fn lv2_descriptor(index: u32) -> *const LV2_Descriptor {
    if index == 0 {
        &plugin::DESCRIPTOR.0
    } else {
        std::ptr::null()
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn lv2ui_descriptor(index: u32) -> *const LV2UI_Descriptor {
    if index == 0 {
        &ui::DESCRIPTOR.0
    } else {
        std::ptr::null()
    }
}

pub(crate) fn cstr(p: *const c_char) -> String {
    if p.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}
