//! The UI half: a Cocoa UI that embeds itself in `ui:parent` (it only records the parent, so the
//! tests can hand it a stand-in), asks the host for a size, and moves the gain port inside a
//! touch gesture when the tests say so (`zonus_lv2_test_ui_touch`).

use crate::probe::{self, Counter};
use crate::{UI_URI, feature};
use std::ffi::{c_char, c_int, c_void};
use std::sync::Mutex;
use zonus_lv2_sys::*;

pub struct Descriptor(pub LV2UI_Descriptor);
unsafe impl Sync for Descriptor {}

pub static DESCRIPTOR: Descriptor = Descriptor(LV2UI_Descriptor {
    URI: UI_URI.as_ptr(),
    instantiate: Some(instantiate),
    cleanup: Some(cleanup),
    port_event: Some(port_event),
    extension_data: Some(extension_data),
});

struct Ui {
    write: LV2UI_Write_Function,
    controller: LV2UI_Controller,
    touch: *const LV2UI_Touch,
    map: *const LV2_URID_Map,
    unmap: *const LV2_URID_Unmap,
}

/// The one open UI, for the probe; a raw address so the static stays `Send`.
static OPEN: Mutex<usize> = Mutex::new(0);

/// What the UI hands back as its widget: never dereferenced by a host that follows `ui:parent`.
static WIDGET: u64 = 0;

unsafe extern "C" fn instantiate(
    _: *const LV2UI_Descriptor,
    plugin_uri: *const c_char,
    bundle: *const c_char,
    write: LV2UI_Write_Function,
    controller: LV2UI_Controller,
    widget: *mut LV2UI_Widget,
    features: *const *const LV2_Feature,
) -> LV2UI_Handle {
    let parent = unsafe { feature(features, LV2_UI__parent) };
    let resize = unsafe { feature(features, LV2_UI__resize) } as *const LV2UI_Resize;
    let touch = unsafe { feature(features, LV2_UI__touch) } as *const LV2UI_Touch;
    let map = unsafe { feature(features, LV2_URID__map) } as *const LV2_URID_Map;
    let unmap = unsafe { feature(features, LV2_URID__unmap) } as *const LV2_URID_Unmap;
    probe::journal(format!(
        "ui.instantiate plugin={} parent={} bundle_ends_with_slash={} touch={}",
        crate::cstr(plugin_uri),
        !parent.is_null(),
        crate::cstr(bundle).ends_with('/'),
        !touch.is_null()
    ));
    if parent.is_null() {
        return std::ptr::null_mut();
    }
    unsafe { *widget = (&WIDGET as *const u64).cast_mut().cast() };
    if !resize.is_null() {
        unsafe { ((*resize).ui_resize.unwrap())((*resize).handle, 320, 240) };
    }
    probe::bump(Counter::UiAlive);
    let ui = Box::into_raw(Box::new(Ui {
        write,
        controller,
        touch,
        map,
        unmap,
    }));
    *OPEN.lock().unwrap() = ui as usize;
    ui.cast()
}

unsafe extern "C" fn cleanup(h: LV2UI_Handle) {
    let mut open = OPEN.lock().unwrap();
    if *open == h as usize {
        *open = 0;
    }
    drop(unsafe { Box::from_raw(h as *mut Ui) });
    probe::drop_one(Counter::UiAlive);
    probe::journal("ui.cleanup");
}

unsafe extern "C" fn port_event(
    h: LV2UI_Handle,
    index: u32,
    size: u32,
    format: u32,
    buffer: *const c_void,
) {
    if format == 0 && size == 4 {
        probe::journal(format!("ui.port {index} {}", unsafe {
            *(buffer as *const f32)
        }));
        return;
    }
    // An atom (`atom:eventTransfer`): its type by name.
    let ui = unsafe { &*(h as *const Ui) };
    if format == 0 || ui.unmap.is_null() || (size as usize) < size_of::<LV2_Atom>() {
        return;
    }
    let atom = unsafe { &*(buffer as *const LV2_Atom) };
    let unmap =
        |id: u32| crate::cstr(unsafe { ((*ui.unmap).unmap.unwrap())((*ui.unmap).handle, id) });
    probe::journal(format!(
        "ui.atom {index} {} {}",
        unmap(format),
        unmap(atom.type_)
    ));
}

unsafe extern "C" fn idle(_: LV2UI_Handle) -> c_int {
    probe::bump(Counter::UiIdle);
    0
}

unsafe extern "C" fn ui_resize(_: LV2UI_Feature_Handle, w: c_int, h: c_int) -> c_int {
    probe::journal(format!("ui.resize {w}x{h}"));
    0
}

static IDLE: LV2UI_Idle_Interface = LV2UI_Idle_Interface { idle: Some(idle) };

pub struct Resize(LV2UI_Resize);
unsafe impl Sync for Resize {}
static RESIZE: Resize = Resize(LV2UI_Resize {
    handle: std::ptr::null_mut(),
    ui_resize: Some(ui_resize),
});

unsafe extern "C" fn extension_data(uri: *const c_char) -> *const c_void {
    let uri = unsafe { std::ffi::CStr::from_ptr(uri) };
    if uri == zonus_lv2_sys::uri(LV2_UI__idleInterface) {
        (&IDLE as *const LV2UI_Idle_Interface).cast()
    } else if uri == zonus_lv2_sys::uri(LV2_UI__resize) {
        (&RESIZE.0 as *const LV2UI_Resize).cast()
    } else {
        std::ptr::null()
    }
}

/// The open UI turns its gain knob to `value`: touch, write, release. `false` with no UI open.
#[unsafe(no_mangle)]
pub extern "C" fn zonus_lv2_test_ui_touch(value: f32) -> bool {
    let open = *OPEN.lock().unwrap();
    if open == 0 {
        return false;
    }
    let ui = unsafe { &*(open as *const Ui) };
    unsafe {
        if !ui.touch.is_null() {
            ((*ui.touch).touch.unwrap())((*ui.touch).handle, 5, true);
        }
        (ui.write.unwrap())(ui.controller, 5, 4, 0, (&value as *const f32).cast());
        if !ui.touch.is_null() {
            ((*ui.touch).touch.unwrap())((*ui.touch).handle, 5, false);
        }
    }
    true
}

/// The open UI sends a note-on (`key`) to the plug-in's event input as an `atom:eventTransfer`.
#[unsafe(no_mangle)]
pub extern "C" fn zonus_lv2_test_ui_send_note(key: u8) -> bool {
    let open = *OPEN.lock().unwrap();
    if open == 0 {
        return false;
    }
    let ui = unsafe { &*(open as *const Ui) };
    if ui.map.is_null() {
        return false;
    }
    let (midi, transfer) = unsafe {
        (
            crate::map(ui.map, LV2_MIDI__MidiEvent),
            crate::map(ui.map, LV2_ATOM__eventTransfer),
        )
    };
    let mut buf = [0u8; 16];
    buf[0..4].copy_from_slice(&3u32.to_ne_bytes());
    buf[4..8].copy_from_slice(&midi.to_ne_bytes());
    buf[8..11].copy_from_slice(&[0x90, key, 100]);
    unsafe { (ui.write.unwrap())(ui.controller, 10, 11, transfer, buf.as_ptr().cast()) };
    true
}
