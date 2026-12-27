//! The LV2 host against the LV2 test plugin built in this repository (stereo audio and a
//! sidechain, control ports, MIDI and `time:Position` through atom sequences, state, a worker, a
//! Cocoa UI). Each test installs its own bundle; the plugin's counters are shared by the tests in
//! this binary (one loaded image), so tests read journals and differences, never absolutes.

#![cfg(target_os = "macos")]

use crate::common::*;
use crate::lv2_fixture::*;
use zonus_plugin_api::*;
use zonus_plugin_host::formats;
use zonus_plugin_host::lv2::*;

#[test]
fn a_bundle_lists_its_plugin_and_the_format_list_knows_it() {
    let fx = Fixture::new("lv2-scan");
    let found = Lv2Format::scan_file(&fx.bundle).unwrap();
    assert_eq!(found.len(), 1);
    let d = &found[0];
    assert_eq!(d.format, Format::Lv2);
    assert_eq!(d.id, URI, "the plugin URI");
    assert_eq!(
        (d.name.as_str(), d.vendor.as_str(), d.version.as_str()),
        ("Zonus LV2 Test", "Zonus", "3.1")
    );
    assert_eq!(d.features, vec!["instrument".to_string()]);
    assert_eq!(d.path, fx.bundle);

    assert_eq!(formats::format_of(&fx.bundle), Some(Format::Lv2));
    let parent = fx.bundle.parent().unwrap().to_path_buf();
    assert_eq!(
        formats::find_plugin_files(&[parent]),
        vec![fx.bundle.clone()]
    );
    assert_eq!(formats::scan_file(&fx.bundle, &[]).unwrap(), found);
    assert_eq!(
        formats::binary_inside(&fx.bundle),
        Some(fx.bundle.join(lv2_test_plugin().file_name().unwrap())),
        "the scan cache's change test reads the library the manifest names"
    );

    let empty = temp_dir("lv2-empty").join("nothing.lv2");
    std::fs::create_dir_all(&empty).unwrap();
    assert!(
        Lv2Format::scan_file(&empty).is_err(),
        "no manifest, no plug-in"
    );
}

#[test]
fn ports_become_params_keyed_by_their_symbols() {
    let fx = Fixture::new("lv2-params");
    let i = fx.open();
    let params = i.params();
    let keys: Vec<(u32, &str)> = params.iter().map(|p| (p.id.0, p.key.as_str())).collect();
    assert_eq!(
        keys,
        vec![
            (5, "sym:gain"),
            (6, "sym:mode"),
            (7, "sym:invert"),
            (12, "sym:cutoff"),
            (13, "des:urn:zonus:test:lv2#level"),
        ],
        "input controls keyed `sym:<symbol>`, then the \
         `patch:writable` properties keyed `des:<uri>`"
    );
    let gain = &params[0];
    assert_eq!(gain.name, "Gain");
    assert_eq!((gain.min, gain.max, gain.default), (0.0, 2.0, 1.0));
    assert!(gain.flags.automatable && !gain.flags.stepped);
    assert!(params[1].flags.stepped && params[2].flags.stepped);
    assert_eq!(i.param_value(GAIN), Some(1.0));
    assert_eq!(i.format_param(MODE, 1.0), "Swap");
    assert_eq!(i.parse_param(MODE, "Mono"), Some(2.0));
    assert_eq!(i.parse_param(GAIN, "0.5"), Some(0.5));

    let ports = i.audio_ports();
    let shape: Vec<(u32, bool, bool)> = ports
        .inputs
        .iter()
        .map(|p| (p.channels, p.main, p.sidechain))
        .collect();
    assert_eq!(shape, vec![(2, true, false), (1, false, true)]);
    assert_eq!(ports.outputs.len(), 1);
    assert_eq!(ports.outputs[0].channels, 2);
    assert_eq!(
        i.note_ports(),
        NotePorts {
            inputs: 1,
            outputs: 1
        }
    );
    assert_eq!(i.tail_frames(), Some(0));

    let made = fx.lines("instantiate");
    assert_eq!(
        made.last().map(String::as_str),
        Some("instantiate rate=48000 bundle_ends_with_slash=true max_block=4096 worker=true"),
        "until activated, the instance runs at the format's defaults; got {made:?}"
    );
}

#[test]
fn audio_runs_with_params_set_before_and_during_blocks() {
    let fx = Fixture::new("lv2-audio");
    let mut i = fx.open();
    i.set_param(GAIN, 0.5);
    let mut p = i.activate(&spec()).unwrap();
    let made = fx.lines("instantiate");
    assert!(
        made.last().unwrap().contains("rate=48000")
            && made.last().unwrap().contains("max_block=64"),
        "activation instantiates at the spec's rate and block size: {made:?}"
    );
    let input = ramp();
    let side = vec![0.25f32; FRAMES];
    let (out, _) = block(&mut p, &input, &side, &[], quiet());
    for (k, [l, r]) in out.iter().enumerate() {
        let (want_l, want_r) = ((input[k] + 0.25) * 0.5, (-input[k] + 0.25) * 0.5);
        assert!(
            (l - want_l).abs() < 1e-6 && (r - want_r).abs() < 1e-6,
            "frame {k}: got ({l}, {r}), want ({want_l}, {want_r})"
        );
    }

    let swap_and_invert = [
        Event {
            time: 0,
            kind: EventKind::ParamValue {
                id: MODE,
                value: 1.0,
            },
        },
        Event {
            time: 0,
            kind: EventKind::ParamValue {
                id: INVERT,
                value: 1.0,
            },
        },
    ];
    let (out, _) = block(
        &mut p,
        &input,
        &vec![0.0; FRAMES],
        &swap_and_invert,
        quiet(),
    );
    let k = 40;
    assert!(
        (out[k][0] - input[k] * 0.5).abs() < 1e-6 && (out[k][1] + input[k] * 0.5).abs() < 1e-6,
        "swapped and inverted: got {:?} for input {}",
        out[k],
        input[k]
    );
    i.deactivate(p);
    assert_eq!(i.param_value(MODE), Some(1.0), "block events stay set");
    assert_eq!(i.param_value(INVERT), Some(1.0));
}

#[test]
fn notes_go_in_and_come_out_through_atom_sequences() {
    let fx = Fixture::new("lv2-midi");
    let mut i = fx.open();
    let mut p = i.activate(&spec()).unwrap();
    let before = fx.probe.lv2_counter("notes_in");
    let notes = [
        Event {
            time: 3,
            kind: EventKind::NoteOn {
                port: 0,
                channel: 1,
                key: 60,
                velocity: 100.0 / 127.0,
                note_id: -1,
            },
        },
        Event {
            time: 9,
            kind: EventKind::NoteOff {
                port: 0,
                channel: 1,
                key: 60,
                velocity: 0.0,
                note_id: -1,
            },
        },
    ];
    let (_, out) = block(&mut p, &ramp(), &vec![0.0; FRAMES], &notes, quiet());
    assert_eq!(fx.probe.lv2_counter("notes_in") - before, 1);
    let got: Vec<Event> = out.as_slice().to_vec();
    assert_eq!(got.len(), 1, "the note-on echoed, an octave up: {got:?}");
    match got[0].kind {
        EventKind::NoteOn {
            channel,
            key,
            velocity,
            ..
        } => {
            assert_eq!((got[0].time, channel, key), (3, 1, 72));
            assert!(
                (velocity - 100.0 / 127.0).abs() < 1e-6,
                "velocity {velocity}"
            );
        }
        k => panic!("not a note-on: {k:?}"),
    }
    i.deactivate(p);
}

#[test]
fn the_transport_reaches_the_plugin_as_time_position() {
    let fx = Fixture::new("lv2-time");
    let mut i = fx.open();
    let mut p = i.activate(&spec()).unwrap();
    let t = Transport {
        playing: true,
        tempo_bpm: 120.0,
        time_signature: (3, 4),
        position_beats: 4.5,
        position_seconds: 2.25,
        bar_start_beats: 3.0,
        ..Default::default()
    };
    block(&mut p, &ramp(), &vec![0.0; FRAMES], &[], t);
    let times = fx.lines("time");
    assert_eq!(
        times.last().map(String::as_str),
        Some("time frame=108000 speed=1 bar=1 barBeat=1.5 bpm=120"),
        "got {times:?}"
    );
    i.deactivate(p);
}

#[test]
fn the_latency_port_reports_and_the_host_is_told() {
    let fx = Fixture::new("lv2-latency");
    let mut i = fx.open();
    assert_eq!(i.latency_frames(), 0, "nothing reported before a block");
    let mut p = i.activate(&spec()).unwrap();
    block(&mut p, &ramp(), &vec![0.0; FRAMES], &[], quiet());
    assert_eq!(i.latency_frames(), 32);
    assert!(notifications(&mut i).contains(&Notification::LatencyChanged));
    block(&mut p, &ramp(), &vec![0.0; FRAMES], &[], quiet());
    assert!(
        !notifications(&mut i).contains(&Notification::LatencyChanged),
        "told once, not each block"
    );
    i.deactivate(p);
}

#[test]
fn state_is_lilvs_turtle_and_round_trips_into_a_fresh_instance() {
    let fx = Fixture::new("lv2-state");
    let mut a = fx.open();
    a.set_param(GAIN, 0.25);
    a.set_param(MODE, 2.0);
    let mut p = a.activate(&spec()).unwrap();
    let note = |time| Event {
        time,
        kind: EventKind::NoteOn {
            port: 0,
            channel: 0,
            key: 64,
            velocity: 0.5,
            note_id: -1,
        },
    };
    block(
        &mut p,
        &ramp(),
        &vec![0.0; FRAMES],
        &[note(0), note(5)],
        quiet(),
    );
    a.deactivate(p);
    let saved = a.save_state().unwrap();
    let parts: Vec<(&str, &[u8])> = saved.iter().collect();
    assert_eq!((parts.len(), parts[0].0), (1, "data"));
    let text = String::from_utf8(parts[0].1.to_vec()).expect("Turtle text");
    println!("{text}");
    assert!(!text.contains('\0'));
    assert!(text.contains("a pset:Preset"), "the standard's own form");
    assert!(text.contains("lv2:appliesTo <urn:zonus:test:lv2>"));
    assert!(text.contains("lv2:symbol \"gain\"") && text.contains("0.25"));
    assert!(
        text.contains("<urn:zonus:test:lv2#notes>"),
        "the plugin's own property"
    );
    assert_eq!(fx.lines("state.save").last().unwrap(), "state.save notes=2");

    let mut b = fx.open();
    b.load_state(&saved.clone().with("later", "unknown"))
        .unwrap();
    assert_eq!(b.param_value(GAIN), Some(0.25));
    assert_eq!(b.param_value(MODE), Some(2.0));
    assert_eq!(
        fx.lines("state.restore").last().unwrap(),
        "state.restore notes=2"
    );
    let restores = fx.lines("state.restore").len();
    let data = |t: &str| PluginState::new().with("data", t);
    refuses(
        &mut b,
        &[
            ("no parts", PluginState::new()),
            ("nothing", data("")),
            ("rubbish", data("not turtle at all")),
            ("cut in the middle", data(&text[..text.len() / 2])),
            (
                "without its last dot",
                data(text.trim_end().trim_end_matches('.')),
            ),
            ("a NUL at its end", data(&format!("{text}\0"))),
            ("no state in it", data("<urn:x> <urn:y> <urn:z> .")),
            (
                "another plug-in's",
                data(&text.replace("<urn:zonus:test:lv2>", "<urn:zonus:test:other>")),
            ),
        ],
    );
    assert_eq!(
        fx.lines("state.restore").len(),
        restores,
        "the plug-in was not told of any of them"
    );
}

#[test]
fn a_state_names_the_plugin_s_own_files_by_their_place_and_others_by_their_path() {
    let fx = Fixture::new("lv2-state-file");
    let samples = fx.bundle.join("samples");
    std::fs::create_dir_all(&samples).unwrap();
    std::fs::write(samples.join("kick.wav"), "a kick").unwrap();
    fx.probe.lv2_set_file(&samples.join("kick.wav"));
    let mut a = fx.open();
    let saved = a.save_state().unwrap();
    let text = String::from_utf8(saved.require("data").unwrap().to_vec()).unwrap();
    println!("{text}");
    assert!(text.contains("\"samples/kick.wav\""));
    assert!(
        !text.contains("lv2-state-file") && !text.contains("file:"),
        "nothing of where the bundle is"
    );
    // Another copy of the plug-in, in another folder, finds its own file.
    let copy = Fixture::new("lv2-state-file-copy");
    copy.open().load_state(&saved).unwrap();
    assert_eq!(
        copy.lines("state.file"),
        [format!(
            "state.file {}",
            copy.bundle.join("samples/kick.wav").display()
        )]
    );
    // A file from elsewhere (a sample the person chose) keeps its path and is found again.
    let outside = temp_dir("lv2-state-file-outside").join("kick.wav");
    std::fs::write(&outside, "another kick").unwrap();
    fx.probe.lv2_set_file(&outside);
    let saved = a.save_state().unwrap();
    copy.open().load_state(&saved).unwrap();
    assert_eq!(
        copy.lines("state.file").pop().unwrap(),
        format!("state.file {}", outside.display())
    );
}

#[test]
fn work_scheduled_in_a_block_runs_on_the_worker_and_answers_in_a_later_block() {
    let fx = Fixture::new("lv2-worker");
    let mut i = fx.open();
    let mut p = i.activate(&spec()).unwrap();
    let cc = Event {
        time: 0,
        kind: EventKind::Midi {
            port: 0,
            bytes: [0xb0, 20, 21],
        },
    };
    block(&mut p, &ramp(), &vec![0.0; FRAMES], &[cc], quiet());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while fx.lines("worker.response").is_empty() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(5));
        block(&mut p, &ramp(), &vec![0.0; FRAMES], &[], quiet());
    }
    assert_eq!(fx.lines("worker.response"), vec!["worker.response 42"]);
    let work = fx.lines("worker.work");
    assert_eq!(
        work,
        vec!["worker.work beside_run=true"],
        "the work ran on a thread of its own, not inside `run`"
    );
    i.deactivate(p);
}

#[test]
fn the_editor_embeds_reports_its_size_and_edits_with_gestures() {
    let fx = Fixture::new("lv2-editor");
    let mut i = fx.open();
    let mut fake_view = 0u64;
    let ed = i.editor().expect("the plugin has a Cocoa UI");
    ed.open(
        ParentWindow::AppKit(&mut fake_view as *mut u64 as usize),
        2.0,
    )
    .unwrap();
    assert_eq!(
        fx.lines("ui.instantiate"),
        vec![
            "ui.instantiate plugin=urn:zonus:test:lv2 parent=true bundle_ends_with_slash=true touch=true"
        ]
    );
    assert_eq!(ed.preferred_size(), (320, 240), "the size the UI asked for");
    assert_eq!(ed.set_size(400, 300), (400, 300));
    assert_eq!(fx.lines("ui.resize"), vec!["ui.resize 400x300"]);
    assert!(
        notifications(&mut i).contains(&Notification::EditorResized {
            width: 320,
            height: 240
        })
    );

    i.on_main_thread();
    let ports = fx.lines("ui.port");
    assert!(
        ports.contains(&"ui.port 5 1".to_string()) && ports.contains(&"ui.port 6 0".to_string()),
        "the UI learns the current values: {ports:?}"
    );
    assert!(
        fx.probe.lv2_counter("ui_idle") > 0,
        "idle is driven from the main thread"
    );

    i.set_param(GAIN, 1.5);
    i.on_main_thread();
    assert!(fx.lines("ui.port").contains(&"ui.port 5 1.5".to_string()));

    assert!(fx.probe.lv2_ui_touch(0.75));
    assert_eq!(i.param_value(GAIN), Some(0.75));
    let seen = notifications(&mut i);
    assert_eq!(
        seen,
        vec![
            Notification::ParamGesture {
                id: GAIN,
                begin: true
            },
            Notification::ParamValue {
                id: GAIN,
                value: 0.75
            },
            Notification::ParamGesture {
                id: GAIN,
                begin: false
            },
        ]
    );
    i.editor().unwrap().close();
    assert_eq!(fx.lines("ui.cleanup"), vec!["ui.cleanup"]);
}

#[test]
fn a_plugin_that_needs_a_feature_the_host_lacks_is_refused() {
    let dir = temp_dir("lv2-refused");
    let bundle = installed_lv2_with(&dir, "needs-more", |t| {
        t.replace(
            "lv2:requiredFeature urid:map ;",
            "lv2:requiredFeature urid:map , <urn:zonus:test:no-such-feature> ;",
        )
    });
    let desc = Lv2Format::scan_file(&bundle).unwrap().remove(0);
    match Lv2Format::new().instantiate_lv2(&desc) {
        Err(PluginError::Refused(m)) => assert!(m.contains("no-such-feature"), "{m}"),
        Err(e) => panic!("wrong error: {e}"),
        Ok(_) => panic!("instantiated without a required feature"),
    }
}

#[test]
fn dropping_the_instance_cleans_up_the_plugin() {
    let fx = Fixture::new("lv2-drop");
    let i = fx.open();
    let p = {
        let mut i = i;
        let p = i.activate(&spec()).unwrap();
        i.deactivate(p);
        i
    };
    drop(p);
    let j: Vec<String> = fx
        .probe
        .lv2_journal()
        .into_iter()
        .filter(|l| ["activate", "deactivate", "cleanup"].contains(&l.as_str()))
        .collect();
    let tail: Vec<&str> = j.iter().rev().take(3).rev().map(String::as_str).collect();
    assert_eq!(
        tail,
        vec!["activate", "deactivate", "cleanup"],
        "journal {j:?}"
    );
}
