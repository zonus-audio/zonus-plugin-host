//! The LV2 host's second round, against the same test plug-in: a block split at its parameter
//! events' frames, `lv2:sampleRate` bounds, `patch:writable` parameters through `patch:Set`,
//! presets, and the UI's atoms in both directions.

#![cfg(target_os = "macos")]

use crate::lv2_fixture::*;
use zonus_plugin_api::*;
use zonus_plugin_host::lv2::Lv2Instance;

const CUTOFF: ParamId = ParamId(12);
const LEVEL: ParamId = ParamId(13);

fn value(id: ParamId, value: f64, time: u32) -> Event {
    Event {
        time,
        kind: EventKind::ParamValue { id, value },
    }
}

fn note_on(time: u32, key: u8) -> Event {
    Event {
        time,
        kind: EventKind::NoteOn {
            port: 0,
            channel: 0,
            key,
            velocity: 0.8,
            note_id: -1,
        },
    }
}

fn silence() -> Vec<f32> {
    vec![0.0; FRAMES]
}

#[test]
fn a_parameter_event_takes_effect_at_its_frame_not_the_block_s_top() {
    let fx = Fixture::new("lv2x-split");
    let mut i = fx.open();
    let mut p = i.activate(&spec()).unwrap();
    let input = vec![0.5f32; FRAMES];
    let (out, events) = block(
        &mut p,
        &input,
        &silence(),
        &[value(GAIN, 0.0, 32), note_on(40, 60)],
        quiet(),
    );
    let before: Vec<f32> = out[..32].iter().map(|f| f[0]).collect();
    let after: Vec<f32> = out[32..].iter().map(|f| f[0]).collect();
    assert!(
        before.iter().all(|v| *v == 0.5) && after.iter().all(|v| *v == 0.0),
        "gain 1 up to frame 32, 0 from it: {:?}",
        out.iter().map(|f| f[0]).collect::<Vec<_>>()
    );
    let times: Vec<u32> = events.as_slice().iter().map(|e| e.time).collect();
    assert_eq!(times, vec![40], "a note in the second part keeps its frame");
    assert_eq!(i.param_value(GAIN), Some(0.0));
    i.deactivate(p);
}

#[test]
fn sample_rate_bounds_are_hertz_at_the_instance_s_rate() {
    let fx = Fixture::new("lv2x-rate");
    let mut i = fx.open();
    let at = |i: &Lv2Instance| {
        let p = i.params().into_iter().find(|p| p.id == CUTOFF).unwrap();
        (p.min, p.max, p.default)
    };
    assert_eq!(at(&i), (0.0, 12000.0, 6000.0), "0..0.25 of 48 kHz");
    assert_eq!(i.param_value(CUTOFF), Some(6000.0));
    let p = i
        .activate(&ProcessSpec {
            sample_rate: 96000.0,
            min_frames: 1,
            max_frames: FRAMES as u32,
        })
        .unwrap();
    assert_eq!(at(&i), (0.0, 24000.0, 12000.0), "0..0.25 of 96 kHz");
    let mut seen = Vec::new();
    i.drain_notifications(&mut |n| seen.push(n));
    assert!(seen.contains(&Notification::ParamsChanged), "{seen:?}");
    assert_eq!(
        fx.lines("cutoff").last().map(String::as_str),
        Some("cutoff=6000"),
        "the value stays in Hz across the rate change"
    );
    i.deactivate(p);
}

#[test]
fn a_patch_writable_property_is_a_parameter_set_through_patch_set() {
    let fx = Fixture::new("lv2x-patch");
    let mut i = fx.open();
    let level = i.params().into_iter().find(|p| p.id == LEVEL).unwrap();
    assert_eq!(level.key, "des:urn:zonus:test:lv2#level");
    assert_eq!(level.name, "Level");
    assert_eq!((level.min, level.max, level.default), (0.0, 1.0, 1.0));
    assert_eq!(i.param_value(LEVEL), Some(1.0));

    i.set_param(LEVEL, 0.5);
    let mut p = i.activate(&spec()).unwrap();
    let input = vec![0.5f32; FRAMES];
    let (out, _) = block(&mut p, &input, &silence(), &[], quiet());
    assert_eq!(
        out[0][0], 0.25,
        "level 0.5 reached the plug-in before the block"
    );
    let (out, _) = block(
        &mut p,
        &input,
        &silence(),
        &[value(LEVEL, 0.0, 16)],
        quiet(),
    );
    assert_eq!(
        (out[15][0], out[16][0]),
        (0.25, 0.0),
        "and a block event at its frame"
    );
    assert_eq!(i.param_value(LEVEL), Some(0.0));
    let sets = fx.lines("patch.set");
    assert_eq!(sets, vec!["patch.set level=0.5", "patch.set level=0"]);
    i.deactivate(p);

    // The plug-in keeps it in its state; a fresh instance learns it back with `patch:Get`.
    let saved = i.save_state().unwrap();
    let mut b = fx.open();
    b.load_state(&saved).unwrap();
    let mut p = b.activate(&spec()).unwrap();
    block(&mut p, &input, &silence(), &[], quiet());
    assert_eq!(
        b.param_value(LEVEL),
        Some(0.0),
        "the plug-in's answer to patch:Get"
    );
    b.deactivate(p);
}

#[test]
fn presets_are_listed_by_label_and_load_into_the_parameters() {
    let fx = Fixture::new("lv2x-presets");
    let mut i = fx.open();
    assert_eq!(
        i.presets(),
        vec![(
            "urn:zonus:test:lv2#preset-half".to_string(),
            "Half and mono".to_string()
        )]
    );
    i.load_preset("urn:zonus:test:lv2#preset-half").unwrap();
    assert_eq!(
        (i.param_value(GAIN), i.param_value(MODE)),
        (Some(0.5), Some(2.0))
    );
    let mut seen = Vec::new();
    i.drain_notifications(&mut |n| seen.push(n));
    assert!(seen.contains(&Notification::ParamsChanged), "{seen:?}");
    assert!(i.load_preset("urn:zonus:test:lv2#nosuch").is_err());
}

#[test]
fn the_ui_s_atoms_reach_the_plugin_and_the_plugin_s_reach_the_ui() {
    let fx = Fixture::new("lv2x-ui-atoms");
    let mut i = fx.open();
    let mut fake_view = 0u64;
    i.editor()
        .unwrap()
        .open(
            ParentWindow::AppKit(&mut fake_view as *mut u64 as usize),
            1.0,
        )
        .unwrap();
    let mut p = i.activate(&spec()).unwrap();
    assert!(fx.probe.lv2_ui_send_note(64));
    let (_, events) = block(&mut p, &ramp(), &silence(), &[], quiet());
    let keys: Vec<u8> = events
        .as_slice()
        .iter()
        .filter_map(|e| match e.kind {
            EventKind::NoteOn { key, .. } => Some(key),
            _ => None,
        })
        .collect();
    assert_eq!(
        keys,
        vec![76],
        "the UI's note reached the plug-in, which echoed it"
    );
    i.on_main_thread();
    assert_eq!(
        fx.lines("ui.atom"),
        vec![
            "ui.atom 11 http://lv2plug.in/ns/ext/atom#eventTransfer \
             http://lv2plug.in/ns/ext/midi#MidiEvent"
        ],
        "the plug-in's output event went to the UI"
    );
    i.deactivate(p);
    i.editor().unwrap().close();
}
