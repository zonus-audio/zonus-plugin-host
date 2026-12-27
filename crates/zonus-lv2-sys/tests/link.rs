//! The vendored libraries link and answer: a world with no plug-ins, a node round trip.

use zonus_lv2_sys::*;

#[test]
fn a_world_comes_up_and_nodes_round_trip() {
    unsafe {
        let world = lilv_world_new();
        assert!(!world.is_null());
        let n = lilv_new_uri(world, uri(LV2_CORE__AudioPort).as_ptr());
        let s = std::ffi::CStr::from_ptr(lilv_node_as_uri(n));
        assert_eq!(s.to_bytes_with_nul(), LV2_CORE__AudioPort);
        lilv_node_free(n);
        lilv_world_free(world);
    }
}

#[test]
fn suil_knows_a_native_ui_needs_no_wrapper() {
    let cocoa = uri(LV2_UI__CocoaUI);
    let got = unsafe { suil_ui_supported(cocoa.as_ptr(), cocoa.as_ptr()) };
    assert_eq!(got, 1, "a Cocoa UI in a Cocoa host is embedded directly");
}

#[test]
fn turtle_is_judged_to_its_end() {
    let whole = c"@prefix a: <urn:a#> .\n<urn:x> a a:B ; a:c [ a:d 1 ] .\n";
    assert!(is_turtle(whole));
    for cut in [30, 45, whole.to_bytes().len() - 2] {
        let text = std::ffi::CString::new(&whole.to_bytes()[..cut]).unwrap();
        assert!(!is_turtle(&text), "{text:?}");
    }
    assert!(!is_turtle(c"not turtle at all"));
}
