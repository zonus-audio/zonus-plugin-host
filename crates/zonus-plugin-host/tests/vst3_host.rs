//! The VST3 host against the VST3 test plugin built in this repository (a separate component and
//! controller, connected through the host; a sidechain; notes; state; an editor; edits through the
//! component handler). Each test loads its own copy, so the plugin's counters are its own.

use crate::common::*;
use std::path::PathBuf;
use zonus_plugin_api::*;
use zonus_plugin_host::vst3::*;

const GAIN: ParamId = ParamId(0);
const MODE: ParamId = ParamId(1);
const PEAK: ParamId = ParamId(3);
const FRAMES: usize = 64;

struct Fixture {
    bundle: PathBuf,
    probe: Probe,
}

impl Fixture {
    fn new(test: &str) -> Fixture {
        let bundle = installed_vst3(&temp_dir(test), "Zonus VST3 Test");
        let probe = Probe::open(&vst3_binary(&bundle));
        Fixture { bundle, probe }
    }

    fn open(&self) -> Vst3Instance {
        let desc = Vst3Format::scan_file(&self.bundle).unwrap().remove(0);
        Vst3Format::new().instantiate_vst3(&desc).unwrap()
    }
}

fn spec() -> ProcessSpec {
    ProcessSpec {
        sample_rate: 48000.0,
        min_frames: 1,
        max_frames: FRAMES as u32,
    }
}

/// One block on an audio thread of its own: main output, output events, status.
fn block(
    p: &mut Box<dyn PluginProcessor>,
    input: &[f32],
    side: &[f32],
    events: &[Event],
) -> (Vec<[f32; 2]>, EventList, ProcessStatus) {
    std::thread::scope(|s| {
        s.spawn(|| {
            let (l, r) = (
                input.to_vec(),
                input.iter().map(|x| -x).collect::<Vec<f32>>(),
            );
            let (sl, sr) = (side.to_vec(), side.to_vec());
            let main_in: [&[f32]; 2] = [&l, &r];
            let side_in: [&[f32]; 2] = [&sl, &sr];
            let inputs = [
                PortBuffers { channels: &main_in },
                PortBuffers { channels: &side_in },
            ];
            let (mut ol, mut or) = (vec![9.0f32; input.len()], vec![9.0f32; input.len()]);
            let mut ev_out = EventList::with_capacity(64);
            let status;
            {
                let mut out_ch: [&mut [f32]; 2] = [&mut ol, &mut or];
                let mut outputs = [PortBuffersMut {
                    channels: &mut out_ch,
                }];
                let mut ev_in = EventList::with_capacity(64);
                for e in events {
                    ev_in.push(*e);
                }
                let transport = Transport {
                    playing: true,
                    tempo_bpm: 90.0,
                    time_signature: (4, 4),
                    ..Default::default()
                };
                let mut io = ProcessIo {
                    frames: input.len(),
                    steady_time: 0,
                    transport: &transport,
                    inputs: &inputs,
                    outputs: &mut outputs,
                    events_in: &ev_in,
                    events_out: &mut ev_out,
                };
                status = p.process(&mut io);
            }
            (
                ol.iter().zip(or.iter()).map(|(a, b)| [*a, *b]).collect(),
                ev_out,
                status,
            )
        })
        .join()
        .unwrap()
    })
}

fn notifications(i: &mut Vst3Instance) -> Vec<Notification> {
    let mut seen = Vec::new();
    i.drain_notifications(&mut |n| seen.push(n));
    seen
}

#[test]
fn a_file_lists_its_audio_modules_and_the_module_is_shared() {
    let fx = Fixture::new("vst3-scan");
    let found = Vst3Format::scan_file(&fx.bundle).unwrap();
    println!("{found:?}");
    assert_eq!(found.len(), 1, "the controller class is not a plugin");
    let d = &found[0];
    assert_eq!(d.format, Format::Vst3);
    assert_eq!(
        (d.name.as_str(), d.vendor.as_str(), d.version.as_str()),
        ("Zonus VST3 Test", "Zonus tests", "1.2.3")
    );
    assert_eq!(d.features, vec!["Fx".to_string(), "Dynamics".to_string()]);
    assert_eq!(
        d.id, "5A6F6E757356535450726F6300000001",
        "the class id as 32 hex digits"
    );
    let entries = fx.probe.vst3_counter("module_entry");
    let a = Vst3Module::open(&fx.bundle).unwrap();
    let b = Vst3Module::open(&fx.bundle).unwrap();
    assert!(
        std::sync::Arc::ptr_eq(&a, &b),
        "a second open joins the first"
    );
    assert_eq!(fx.probe.vst3_counter("module_entry"), entries + 1);
    let exits = fx.probe.vst3_counter("module_exit");
    drop((a, b));
    assert_eq!(
        fx.probe.vst3_counter("module_exit"),
        exits + 1,
        "the entry's exit when the last owner goes"
    );
    assert_eq!(
        zonus_plugin_host::formats::format_of(&fx.bundle),
        Some(Format::Vst3)
    );
    assert!(
        find_vst3_files(
            std::slice::from_ref(&fx.bundle.parent().unwrap().to_path_buf()),
            true
        )
        .contains(&fx.bundle)
    );
}

#[test]
fn it_says_what_it_is_in_plain_values() {
    let fx = Fixture::new("vst3-info");
    let i = fx.open();
    let ports = i.audio_ports();
    println!("{ports:?} {:?}", i.note_ports());
    assert_eq!(ports.inputs.len(), 2);
    assert!(
        ports.inputs[0].main && ports.inputs[1].sidechain && ports.inputs[1].name == "Sidechain"
    );
    assert_eq!(ports.outputs.len(), 1);
    assert_eq!(
        i.note_ports(),
        NotePorts {
            inputs: 1,
            outputs: 0
        }
    );
    let params = i.params();
    for p in &params {
        println!("{p:?}");
    }
    assert_eq!(
        params.iter().map(|p| p.id.0).collect::<Vec<_>>(),
        vec![0, 1, 3],
        "the hidden one is left out"
    );
    assert_eq!(
        params[0].key, "0",
        "keyed by the id as text, as the C++ app keyed a hosted VST3's"
    );
    assert_eq!(
        (params[0].min, params[0].max, params[0].default),
        (0.0, 2.0, 1.0),
        "plain, through the controller"
    );
    assert!(params[1].flags.stepped && params[2].flags.read_only && params[0].flags.automatable);
    assert_eq!(i.param_value(GAIN), Some(1.0));
    assert_eq!(i.format_param(GAIN, 1.5), "1.50x");
    assert_eq!(i.parse_param(GAIN, "0.5x"), Some(0.5));
    assert_eq!(
        fx.probe.vst3_counter("connections"),
        2,
        "component and controller connected both ways"
    );
}

#[test]
fn it_processes_sample_accurately_on_the_audio_thread() {
    let fx = Fixture::new("vst3-process");
    let mut i = fx.open();
    i.set_param(GAIN, 1.5); // before activation: carried into the first block
    let mut p = i.activate(&spec()).unwrap();
    assert_eq!((i.latency_frames(), i.tail_frames()), (7, Some(100)));
    let ones = vec![1.0f32; FRAMES];
    let zeros = vec![0.0f32; FRAMES];
    let (out, _, status) = block(&mut p, &ones, &zeros, &[]);
    println!("first block {:?}", &out[..2]);
    assert_eq!((status, out[0]), (ProcessStatus::Continue, [1.5, -1.5]));
    let ev = Event {
        time: 10,
        kind: EventKind::ParamValue {
            id: GAIN,
            value: 0.5,
        },
    };
    let (out, events, _) = block(&mut p, &ones, &zeros, &[ev]);
    println!("frames 9..11 {:?}", &out[9..11]);
    assert_eq!(
        (out[9][0], out[10][0]),
        (1.5, 0.5),
        "the engine's change lands on its frame"
    );
    let peak = events.as_slice().iter().find_map(|e| match e.kind {
        EventKind::ParamValue { id, value } if id == PEAK => Some(value),
        _ => None,
    });
    println!("peak out {peak:?}");
    assert!(
        peak.is_some_and(|v| (v - 1.5).abs() < 1e-6),
        "the plugin's own change, plain"
    );
    i.set_param(MODE, 1.0);
    let (out, _, _) = block(&mut p, &ones, &vec![0.5; FRAMES], &[]);
    assert_eq!(out[0][0], 0.75, "(1 + 0.5) × 0.5 with the sidechain on");
    let on = Event {
        time: 3,
        kind: EventKind::NoteOn {
            port: 0,
            channel: 0,
            key: 60,
            velocity: 0.7,
            note_id: -1,
        },
    };
    block(&mut p, &ones, &zeros, &[on]);
    assert_eq!(fx.probe.vst3_counter("notes_in"), 1);
    assert!(
        fx.probe
            .vst3_journal()
            .iter()
            .any(|l| l == "controller.notify activated 7"),
        "the processor's message reached the controller through the host's"
    );
    i.deactivate(p);
    let journal = fx.probe.vst3_journal();
    let order: Vec<&str> = journal
        .iter()
        .map(String::as_str)
        .filter(|l| l.starts_with("processor.set"))
        .collect();
    println!("{order:?}");
    assert_eq!(
        order,
        vec![
            "processor.setupProcessing 48000 64",
            "processor.setActive true",
            "processor.setProcessing true",
            "processor.setProcessing false",
            "processor.setActive false"
        ]
    );
}

#[test]
fn edits_in_the_editor_reach_the_host_and_the_processor() {
    let fx = Fixture::new("vst3-edits");
    let mut i = fx.open();
    let mut p = i.activate(&spec()).unwrap();
    let ones = vec![1.0f32; FRAMES];
    block(&mut p, &ones, &ones, &[]);
    notifications(&mut i);
    assert!(fx.probe.vst3_touch(0.6));
    let seen = notifications(&mut i);
    println!("{seen:?}");
    assert_eq!(
        seen,
        vec![
            Notification::ParamGesture {
                id: GAIN,
                begin: true
            },
            Notification::ParamValue {
                id: GAIN,
                value: 1.2
            },
            Notification::ParamGesture {
                id: GAIN,
                begin: false
            },
        ]
    );
    let (out, _, _) = block(&mut p, &ones, &ones, &[]);
    assert!(
        (out[0][0] - 1.2).abs() < 1e-6,
        "the host forwarded the edit to the processor: {}",
        out[0][0]
    );
    assert!(fx.probe.vst3_restart(1 << 3)); // kLatencyChanged
    assert!(fx.probe.vst3_restart(1)); // kReloadComponent
    let seen = notifications(&mut i);
    assert!(
        seen.contains(&Notification::LatencyChanged)
            && seen.contains(&Notification::RestartRequested),
        "{seen:?}"
    );
    i.deactivate(p);
}

#[test]
fn state_is_both_halves_own_bytes_and_round_trips_into_another_instance() {
    let fx = Fixture::new("vst3-state");
    let mut first = fx.open();
    first.set_param(GAIN, 0.4);
    let mut p = first.activate(&spec()).unwrap();
    block(&mut p, &[1.0; FRAMES], &[0.0; FRAMES], &[]);
    first.deactivate(p);
    let state = first.save_state().unwrap();
    let parts: Vec<(&str, &[u8])> = state.iter().collect();
    println!("{parts:?}");
    let [("component", component), ("controller", controller)] = parts[..] else {
        panic!("{parts:?}");
    };
    // Exactly what each half wrote: the test plug-in's marks and lengths.
    assert_eq!((&component[..4], component.len()), (b"ZV3C".as_slice(), 28));
    assert_eq!(
        (&controller[..4], controller.len()),
        (b"ZV3E".as_slice(), 12)
    );
    let mut second = fx.open();
    second.load_state(&state).unwrap();
    assert_eq!(
        second.param_value(GAIN),
        Some(0.4),
        "the component's state, given to the controller too"
    );
    assert!(
        notifications(&mut second).contains(&Notification::ParamValue {
            id: GAIN,
            value: 0.4
        })
    );
    assert_eq!(second.save_state().unwrap(), state, "both halves carried");

    let component_only = PluginState::new().with("component", component);
    fx.open()
        .load_state(&component_only.clone().with("later", "unknown"))
        .expect("the controller's part is optional, an unknown one ignored");
    let other = PluginState::new().with("component", [b"ZV3C".as_slice(), &[0; 24]].concat());
    refuses(
        &mut second,
        &[
            ("no parts", PluginState::new()),
            (
                "no component",
                PluginState::new().with("controller", controller),
            ),
            ("nothing", PluginState::new().with("component", [])),
            ("rubbish", PluginState::new().with("component", "rubbish")),
            (
                "cut",
                PluginState::new().with("component", &component[..27]),
            ),
            (
                "a good component and a cut controller",
                other.with("controller", &controller[..11]),
            ),
        ],
    );
    assert_eq!(
        second.save_state().unwrap(),
        state,
        "the component went back when the controller refused its half"
    );
}

#[test]
fn the_editor_embeds_resizes_and_closes() {
    let fx = Fixture::new("vst3-editor");
    let mut i = fx.open();
    fx.probe.vst3_clear_journal();
    let mut fake_view = 0u64;
    let parent = if cfg!(target_os = "macos") {
        ParentWindow::AppKit(&mut fake_view as *mut u64 as usize)
    } else if cfg!(windows) {
        ParentWindow::Win32(&mut fake_view as *mut u64 as usize)
    } else {
        ParentWindow::X11(42)
    };
    let e = i.editor().expect("an editor for this platform");
    e.open(parent, 1.0).unwrap();
    assert_eq!(e.preferred_size(), (300, 200));
    assert!(e.can_resize());
    assert_eq!(
        e.set_size(457, 333),
        (450, 330),
        "the plugin's size constraint is what is used"
    );
    e.close();
    let seen = notifications(&mut i);
    assert!(
        seen.contains(&Notification::EditorResized {
            width: 320,
            height: 240
        }),
        "{seen:?}"
    );
    let journal: Vec<String> = fx
        .probe
        .vst3_journal()
        .into_iter()
        .filter(|l| l.starts_with("view."))
        .collect();
    assert_eq!(
        journal,
        vec!["view.attached true", "view.onSize 450x330", "view.removed"]
    );
}

#[test]
fn nothing_is_left_alive_when_the_instance_goes() {
    let fx = Fixture::new("vst3-leaks");
    {
        let mut i = fx.open();
        let p = i.activate(&spec()).unwrap();
        i.deactivate(p);
        let _ = i.save_state();
        if let Some(e) = i.editor() {
            let mut v = 0u64;
            let parent = if cfg!(target_os = "macos") {
                ParentWindow::AppKit(&mut v as *mut u64 as usize)
            } else {
                ParentWindow::X11(1)
            };
            let _ = e.open(parent, 1.0);
            e.close();
        }
        assert_eq!(
            (
                fx.probe.vst3_counter("processors_alive"),
                fx.probe.vst3_counter("controllers_alive")
            ),
            (1, 1)
        );
    }
    let alive = (
        fx.probe.vst3_counter("processors_alive"),
        fx.probe.vst3_counter("controllers_alive"),
    );
    println!("alive after drop: {alive:?}");
    assert_eq!(
        alive,
        (0, 0),
        "every COM reference the host took was given back"
    );
    let journal = fx.probe.vst3_journal();
    assert!(
        journal.contains(&"processor.terminate".to_string())
            && journal.contains(&"controller.terminate".to_string())
    );
}
