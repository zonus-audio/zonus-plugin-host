//! A plug-in's state as named parts.

use zonus_plugin_api::*;

#[test]
fn parts_keep_their_order_and_a_second_write_replaces_in_place() {
    let mut s = PluginState::new();
    assert!(s.is_empty());
    s.set("component", b"one".to_vec());
    s.set("controller", [0u8, 255]);
    s.set("component", b"three".to_vec());
    let parts: Vec<(&str, &[u8])> = s.iter().collect();
    assert_eq!(
        parts,
        [
            ("component", b"three".as_slice()),
            ("controller", &[0u8, 255])
        ]
    );
    assert_eq!(s.byte_len(), 7);
    let again: PluginState = s.iter().collect();
    assert_eq!(
        again, s,
        "rebuilt from its parts, as an app reads a project"
    );
}

#[test]
fn an_empty_part_is_there_and_a_missing_one_is_a_bad_state() {
    let s = PluginState::new().with(PluginState::DATA, []);
    assert!(!s.is_empty());
    assert_eq!(s.require(PluginState::DATA), Ok([].as_slice()));
    let why = s.require(PluginState::SLIDERS).unwrap_err();
    assert_eq!(
        why,
        PluginError::BadState("it has no part named \"sliders\"".into())
    );
}
