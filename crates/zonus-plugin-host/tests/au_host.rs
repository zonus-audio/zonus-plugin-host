//! The Audio Unit host (macOS), against Apple's own units, which every Mac has: AULowpass,
//! AUDelay, AUSampleDelay and DLSMusicDevice.

#![cfg(target_os = "macos")]

use zonus_plugin_api::*;
use zonus_plugin_host::au::*;

const FRAMES: usize = 256;

fn find(id: &str) -> PluginDescriptor {
    AuFormat::list()
        .into_iter()
        .find(|d| d.id == id)
        .unwrap_or_else(|| panic!("{id} is on every Mac"))
}

fn spec() -> ProcessSpec {
    ProcessSpec {
        sample_rate: 48000.0,
        min_frames: 1,
        max_frames: FRAMES as u32,
    }
}

/// One block of `input` on both channels, on an audio thread of its own: the main output.
fn block(
    p: &mut Box<dyn PluginProcessor>,
    ports: &AudioPortLayout,
    input: &[f32],
    events: &[Event],
    steady: u64,
) -> Vec<Vec<f32>> {
    block_with_events(p, ports, input, events, steady).0
}

/// [`block`], and the plug-in's output events.
fn block_with_events(
    p: &mut Box<dyn PluginProcessor>,
    ports: &AudioPortLayout,
    input: &[f32],
    events: &[Event],
    steady: u64,
) -> (Vec<Vec<f32>>, Vec<Event>) {
    std::thread::scope(|s| {
        s.spawn(|| {
            let frames = input.len();
            let ins: Vec<Vec<Vec<f32>>> = ports
                .inputs
                .iter()
                .map(|p| vec![input.to_vec(); p.channels as usize])
                .collect();
            let in_refs: Vec<Vec<&[f32]>> = ins
                .iter()
                .map(|p| p.iter().map(|c| c.as_slice()).collect())
                .collect();
            let inputs: Vec<PortBuffers> = in_refs
                .iter()
                .map(|c| PortBuffers { channels: c })
                .collect();
            let mut outs: Vec<Vec<Vec<f32>>> = ports
                .outputs
                .iter()
                .map(|p| vec![vec![9.0; frames]; p.channels as usize])
                .collect();
            let events_out;
            {
                let mut out_refs: Vec<Vec<&mut [f32]>> = outs
                    .iter_mut()
                    .map(|p| p.iter_mut().map(|c| c.as_mut_slice()).collect())
                    .collect();
                let mut outputs: Vec<PortBuffersMut> = out_refs
                    .iter_mut()
                    .map(|c| PortBuffersMut { channels: c })
                    .collect();
                let mut ev_in = EventList::with_capacity(16);
                for e in events {
                    ev_in.push(*e);
                }
                let mut ev_out = EventList::with_capacity(16);
                let transport = Transport {
                    playing: true,
                    tempo_bpm: 120.0,
                    time_signature: (4, 4),
                    ..Default::default()
                };
                let mut io = ProcessIo {
                    frames,
                    steady_time: steady,
                    transport: &transport,
                    inputs: &inputs,
                    outputs: &mut outputs,
                    events_in: &ev_in,
                    events_out: &mut ev_out,
                };
                p.process(&mut io);
                events_out = ev_out.as_slice().to_vec();
            }
            (outs.into_iter().next().unwrap_or_default(), events_out)
        })
        .join()
        .unwrap()
    })
}

#[test]
fn the_system_s_units_are_listed_by_their_codes_and_resolve() {
    let all = AuFormat::list();
    println!("{} audio units", all.len());
    let lp = find("aufx,lpas,appl");
    println!("{lp:?}");
    assert_eq!(
        (lp.name.as_str(), lp.vendor.as_str(), lp.format),
        ("AULowpass", "Apple", Format::Au)
    );
    assert_eq!(lp.path.as_os_str(), "", "not a file");
    for id in ["aufx,lpas,appl", "aumu,dls ,appl"] {
        let d = find(id);
        assert_eq!(PluginRef::from(&d).resolve(&all), Ok(&d));
        let made = AuFormat::new().instantiate_au(&d).unwrap();
        assert_eq!(made.descriptor().id, id);
    }
    let gone = PluginDescriptor {
        id: "aufx,none,Zns0".into(),
        ..lp.clone()
    };
    assert!(matches!(
        AuFormat::new().instantiate_au(&gone),
        Err(PluginError::NotFound(_))
    ));
}

#[test]
fn a_unit_says_what_it_is_in_plain_values() {
    let mut i = AuFormat::new()
        .instantiate_au(&find("aufx,lpas,appl"))
        .unwrap();
    let ports = i.audio_ports();
    println!("{ports:?}");
    assert_eq!((ports.inputs.len(), ports.outputs.len()), (1, 1));
    assert!(ports.inputs[0].main && ports.outputs[0].channels >= 1);
    let params = i.params();
    for p in &params {
        println!("{p:?}");
    }
    let cutoff = params
        .iter()
        .find(|p| p.name.to_lowercase().contains("cutoff"))
        .expect("a cutoff");
    assert_eq!(
        cutoff.key,
        cutoff.id.0.to_string(),
        "keyed by the id as text"
    );
    assert!(cutoff.min < cutoff.default && cutoff.default < cutoff.max);
    i.set_param(cutoff.id, 1234.0);
    assert_eq!(i.param_value(cutoff.id), Some(1234.0));
    let text = i.format_param(cutoff.id, 1234.0);
    println!("1234 -> {text:?}");
    assert!(text.contains("1234"), "{text}");
}

#[test]
fn a_dry_delay_passes_audio_and_a_delay_delays_it_by_its_reported_latency() {
    let mut d = AuFormat::new()
        .instantiate_au(&find("aufx,sdly,appl"))
        .unwrap();
    let ports = d.audio_ports();
    let delay = d
        .params()
        .into_iter()
        .next()
        .expect("AUSampleDelay has a delay parameter");
    println!("{delay:?}");
    d.set_param(delay.id, 10.0);
    let mut p = d.activate(&spec()).unwrap();
    let mut impulse = vec![0.0f32; FRAMES];
    impulse[0] = 1.0;
    let out = block(&mut p, &ports, &impulse, &[], 0);
    let at = out[0].iter().position(|x| x.abs() > 0.5);
    println!("impulse came out at {at:?}");
    assert_eq!(at, Some(10), "ten samples late, exactly");
    d.deactivate(p);
    assert!(d.tail_frames().is_some());
}

#[test]
fn state_is_the_class_info_plist_and_round_trips() {
    let lp = find("aufx,lpas,appl");
    let mut a = AuFormat::new().instantiate_au(&lp).unwrap();
    let cutoff = a
        .params()
        .into_iter()
        .find(|p| p.name.to_lowercase().contains("cutoff"))
        .unwrap();
    a.set_param(cutoff.id, 777.0);
    let state = a.save_state().unwrap();
    let parts: Vec<(&str, &[u8])> = state.iter().collect();
    assert_eq!((parts.len(), parts[0].0), (1, "data"));
    let data = parts[0].1;
    assert_eq!(&data[..8], b"bplist00", "a binary property list");
    let mut b = AuFormat::new().instantiate_au(&lp).unwrap();
    b.load_state(&state.clone().with("later", "unknown"))
        .unwrap();
    assert_eq!(b.param_value(cutoff.id), Some(777.0));
    let mut seen = Vec::new();
    b.drain_notifications(&mut |n| seen.push(n));
    assert!(
        seen.contains(&Notification::ParamValue {
            id: cutoff.id,
            value: 777.0
        }),
        "{seen:?}"
    );
    let not_a_dictionary = "<plist version=\"1.0\"><string>state</string></plist>";
    crate::common::refuses(
        &mut b,
        &[
            ("no parts", PluginState::new()),
            ("nothing", PluginState::new().with("data", [])),
            ("rubbish", PluginState::new().with("data", "rubbish")),
            (
                "cut",
                PluginState::new().with("data", &data[..data.len() / 2]),
            ),
            (
                "a list of another kind",
                PluginState::new().with("data", not_a_dictionary),
            ),
        ],
    );
}

#[test]
fn an_instrument_sounds_from_its_note_s_frame() {
    let mut s = AuFormat::new()
        .instantiate_au(&find("aumu,dls ,appl"))
        .unwrap();
    assert!(s.note_ports().inputs > 0, "a music device takes notes");
    let ports = s.audio_ports();
    let mut p = s.activate(&spec()).unwrap();
    let silence = vec![0.0f32; FRAMES];
    let on = Event {
        time: 100,
        kind: EventKind::NoteOn {
            port: 0,
            channel: 0,
            key: 60,
            velocity: 1.0,
            note_id: -1,
        },
    };
    let mut out = block(&mut p, &ports, &silence, &[on], 0);
    for b in 1..8 {
        let more = block(&mut p, &ports, &silence, &[], b * FRAMES as u64);
        out[0].extend_from_slice(&more[0]);
    }
    let rms = |s: &[f32]| (s.iter().map(|x| x * x).sum::<f32>() / s.len().max(1) as f32).sqrt();
    let (before, after) = (rms(&out[0][..100]), rms(&out[0][100..]));
    println!("rms before {before:e}, after {after:e}");
    assert!(before < 1e-6 && after > 1e-4);
    s.deactivate(p);
}

#[test]
fn units_with_a_cocoa_view_offer_an_editor() {
    let mut i = AuFormat::new()
        .instantiate_au(&find("aufx,dely,appl"))
        .unwrap();
    let has = i.editor().is_some();
    println!("AUDelay offers an editor: {has}");
    assert!(has, "AUDelay has a Cocoa view");
}

#[test]
fn a_unit_s_midi_output_comes_back_as_events_at_their_frames() {
    crate::au_fake::register();
    let d = find(crate::au_fake::ID);
    let mut i = AuFormat::new().instantiate_au(&d).unwrap();
    assert_eq!(
        i.note_ports(),
        NotePorts {
            inputs: 1,
            outputs: 1
        },
        "a unit with a MIDI output says so"
    );
    let ports = i.audio_ports();
    let mut p = i.activate(&spec()).unwrap();
    let note = Event {
        time: 5,
        kind: EventKind::NoteOn {
            port: 0,
            channel: 2,
            key: 60,
            velocity: 100.0 / 127.0,
            note_id: -1,
        },
    };
    let off = Event {
        time: 9,
        kind: EventKind::NoteOff {
            port: 0,
            channel: 2,
            key: 60,
            velocity: 0.0,
            note_id: -1,
        },
    };
    let (_, out) = block_with_events(&mut p, &ports, &[0.0; FRAMES], &[note, off], 0);
    println!("{out:?}");
    let shape: Vec<(u32, &str, u8, u8)> = out
        .iter()
        .map(|e| match e.kind {
            EventKind::NoteOn { channel, key, .. } => (e.time, "on", channel, key),
            EventKind::NoteOff { channel, key, .. } => (e.time, "off", channel, key),
            _ => (e.time, "other", 0, 0),
        })
        .collect();
    assert_eq!(shape, vec![(5, "on", 2, 72), (9, "off", 2, 72)]);
    match out[0].kind {
        EventKind::NoteOn { velocity, .. } => assert!((velocity - 100.0 / 127.0).abs() < 1e-6),
        _ => unreachable!(),
    }
    let (_, quiet) = block_with_events(&mut p, &ports, &[0.0; FRAMES], &[], FRAMES as u64);
    assert!(quiet.is_empty(), "nothing out without notes in: {quiet:?}");
    i.deactivate(p);
}

/// `AudioUnitEvent` as the C header lays it out (the union's parameter case).
#[repr(C)]
struct UnitEvent {
    kind: u32,
    unit: objc2_audio_toolbox::AudioUnit,
    parameter: u32,
    scope: u32,
    element: u32,
}

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn AUEventListenerNotify(
        sender: *mut std::ffi::c_void,
        object: *mut std::ffi::c_void,
        event: *const UnitEvent,
    ) -> i32;
}

#[test]
fn a_view_s_gestures_and_edits_reach_the_host_as_notifications() {
    crate::au_fake::register();
    let d = find(crate::au_fake::ID);
    let mut i = AuFormat::new().instantiate_au(&d).unwrap();
    let unit = i.unit_ptr();
    // What a unit's own view sends when the person drags a knob: begin, the value, end.
    let send = |kind: u32| {
        let e = UnitEvent {
            kind,
            unit,
            parameter: 0,
            scope: 0,
            element: 0,
        };
        assert_eq!(
            unsafe { AUEventListenerNotify(std::ptr::null_mut(), std::ptr::null_mut(), &e) },
            0
        );
    };
    send(1); // kAudioUnitEvent_BeginParameterChangeGesture
    unsafe {
        objc2_audio_toolbox::AudioUnitSetParameter(unit, 0, 0, 0, 0.25, 0);
    }
    send(0); // kAudioUnitEvent_ParameterValueChange
    send(2); // kAudioUnitEvent_EndParameterChangeGesture
    let mut seen = Vec::new();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while seen.len() < 3 && std::time::Instant::now() < deadline {
        objc2_core_foundation::CFRunLoop::run_in_mode(
            unsafe { objc2_core_foundation::kCFRunLoopDefaultMode },
            0.02,
            true,
        );
        i.drain_notifications(&mut |n| seen.push(n));
    }
    assert_eq!(
        seen,
        vec![
            Notification::ParamGesture {
                id: ParamId(0),
                begin: true
            },
            Notification::ParamValue {
                id: ParamId(0),
                value: 0.25
            },
            Notification::ParamGesture {
                id: ParamId(0),
                begin: false
            },
        ]
    );
}
