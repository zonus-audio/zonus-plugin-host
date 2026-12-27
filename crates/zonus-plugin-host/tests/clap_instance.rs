//! CLAP hosting, C-2 to C-6: an instance and its processor. Ported from the C++ app's
//! `Tests_ClapInstance` against the test plugin (the native-device comparisons need the C++
//! device bundle and follow in P4 step 6). The plugin counts every call made on the wrong thread;
//! each test ends by asserting there were none.

use crate::common::*;
use std::path::PathBuf;
use zonus_plugin_api::*;
use zonus_plugin_host::clap::*;

const GAIN: ParamId = ParamId(10);
const MODE: ParamId = ParamId(20);
const PEAK: ParamId = ParamId(40);
const FRAMES: usize = 64;

/// Each test loads its own copy of the plugin: a separate loaded image, so the plugin's counters
/// are the test's own while tests run in parallel.
struct Fixture {
    file: PathBuf,
    probe: Probe,
}

impl Fixture {
    fn new(test: &str) -> Fixture {
        let file = installed_copy(&temp_dir(test), "Zonus Tests");
        let probe = Probe::open(&file);
        Fixture { file, probe }
    }

    fn open(&self, id: &str) -> ClapInstance {
        let desc = ClapFormat::scan_file(&self.file)
            .unwrap()
            .into_iter()
            .find(|d| d.id == id)
            .unwrap();
        ClapFormat::new().instantiate_clap(&desc).unwrap()
    }
}

fn spec() -> ProcessSpec {
    ProcessSpec {
        sample_rate: 48000.0,
        min_frames: 1,
        max_frames: FRAMES as u32,
    }
}

/// One block on its own thread (the audio thread), returning the main output, the output events
/// and the status.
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
            let mut out_ch: [&mut [f32]; 2] = [&mut ol, &mut or];
            let mut outputs = [PortBuffersMut {
                channels: &mut out_ch,
            }];
            let mut ev_in = EventList::with_capacity(64);
            for e in events {
                ev_in.push(*e);
            }
            let mut ev_out = EventList::with_capacity(64);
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
            let status = p.process(&mut io);
            let out = ol.iter().zip(or.iter()).map(|(a, b)| [*a, *b]).collect();
            (out, ev_out, status)
        })
        .join()
        .unwrap()
    })
}

fn no_thread_violations(probe: &Probe, i: &ClapInstance) {
    let v = probe.counter("thread_violations");
    println!(
        "thread violations: {v}, plugin log errors: {}",
        i.log_errors()
    );
    assert_eq!(
        (v, i.log_errors()),
        (0, 0),
        "the host broke a CLAP thread rule"
    );
}

#[test]
fn it_says_what_it_is() {
    let fx = Fixture::new("it_says_what_it_is");
    let probe = &fx.probe;
    let i = fx.open("org.zonus.test.gain");
    assert_eq!(i.descriptor().name, "Test Gain");
    let ports = i.audio_ports();
    println!("{ports:?}\n{:?}", i.note_ports());
    assert_eq!(ports.inputs.len(), 2);
    assert!(ports.inputs[0].main && !ports.inputs[0].sidechain && ports.inputs[0].channels == 2);
    assert!(
        !ports.inputs[1].main && ports.inputs[1].sidechain,
        "a non-main input is a sidechain"
    );
    assert_eq!(ports.inputs[1].name, "Sidechain");
    assert_eq!(ports.outputs.len(), 1);
    assert_eq!(
        i.note_ports(),
        NotePorts {
            inputs: 1,
            outputs: 0
        }
    );
    // A note effect with no audio ports gets none, not a stereo pair invented on its behalf.
    let notes = fx.open("org.zonus.test.notes");
    assert_eq!(notes.audio_ports(), AudioPortLayout::default());
    assert_eq!(
        notes.note_ports(),
        NotePorts {
            inputs: 1,
            outputs: 1
        }
    );
    no_thread_violations(probe, &i);
}

#[test]
fn parameters_are_listed_without_the_hidden_one_and_read_from_the_plugin() {
    let fx = Fixture::new("parameters_are_listed_wi");
    let probe = &fx.probe;
    let mut i = fx.open("org.zonus.test.gain");
    let params = i.params();
    for p in &params {
        println!("{p:?}");
    }
    let ids: Vec<u32> = params.iter().map(|p| p.id.0).collect();
    assert_eq!(
        ids,
        vec![10, 20, 40],
        "the hidden parameter (30) is not for people"
    );
    assert_eq!(
        params[0].key, "10",
        "a plugin without param-keys is keyed by its numeric id"
    );
    assert_eq!(
        (params[0].name.as_str(), params[0].module.as_str()),
        ("Gain", "Level")
    );
    assert!(params[0].flags.automatable && params[1].flags.stepped && params[2].flags.read_only);
    assert_eq!(
        (params[0].min, params[0].max, params[0].default),
        (0.0, 2.0, 1.0)
    );
    assert_eq!(i.param_value(GAIN), Some(1.0));
    assert_eq!(
        i.format_param(GAIN, 1.0),
        "0.0 dB",
        "the plugin's own formatting"
    );
    assert_eq!(
        i.format_param(PEAK, 0.25),
        "0.250",
        "the number when the plugin declines"
    );
    let parsed = i.parse_param(GAIN, "-6.0 dB").unwrap();
    println!("-6 dB parses to {parsed}");
    assert!((parsed - 0.501).abs() < 1e-3);
    assert_eq!(i.parse_param(MODE, "On"), Some(1.0));

    // Set while nothing is processing: delivered at once through flush, and read back.
    let flushes = probe.counter("flushes");
    i.set_param(GAIN, 0.5);
    i.set_param(MODE, 0.35);
    println!("flushes {} -> {}", flushes, probe.counter("flushes"));
    assert_eq!(
        probe.counter("flushes"),
        flushes + 2,
        "each move flushed at once"
    );
    assert_eq!(i.param_value(GAIN), Some(0.5));
    assert_eq!(
        i.param_value(MODE),
        Some(0.0),
        "a stepped value is the one the plugin holds"
    );
    no_thread_violations(probe, &i);
}

#[test]
fn it_activates_processes_on_the_audio_thread_and_deactivates() {
    let fx = Fixture::new("it_activates_processes_o");
    let probe = &fx.probe;
    let mut i = fx.open("org.zonus.test.gain");
    let mut p = i.activate(&spec()).unwrap();
    assert!(
        i.is_activated() && !i.is_processing(),
        "activated, not yet processing: start_processing waits for a block"
    );
    assert!(
        i.activate(&spec()).is_err(),
        "a second activation is refused"
    );
    assert_eq!(i.latency_frames(), 7, "latency read after activation");
    assert_eq!(i.tail_frames(), Some(100));
    let input: Vec<f32> = (0..FRAMES).map(|n| (n as f32 * 0.1).sin() * 0.5).collect();
    let side = vec![0.25f32; FRAMES];
    let (out, events, status) = block(&mut p, &input, &side, &[]);
    assert_eq!(status, ProcessStatus::Continue);
    assert!(i.is_processing());
    let worst = out
        .iter()
        .zip(&input)
        .map(|(o, x)| (o[0] - x).abs().max((o[1] + x).abs()))
        .fold(0.0, f32::max);
    println!("unity gain, worst difference {worst:e}");
    assert!(worst < 1e-7, "stereo unity gain, channels kept apart");

    // The peak the plugin reported comes back as an output event and, on the main thread, as a
    // notification.
    println!("{:?}", events.as_slice());
    let peak = events.as_slice().iter().find_map(|e| match e.kind {
        EventKind::ParamValue { id, value } if id == PEAK => Some(value),
        _ => None,
    });
    assert!(peak.is_some_and(|v| v > 0.4), "peak reported: {peak:?}");
    let mut seen = Vec::new();
    i.drain_notifications(&mut |n| seen.push(n));
    println!("{seen:?}");
    assert!(
        seen.iter()
            .any(|n| matches!(n, Notification::ParamValue { id, .. } if *id == PEAK))
    );
    assert!(
        seen.contains(&Notification::LatencyChanged),
        "latency.changed during activation is announced"
    );

    // request_callback during activation: answered on the main thread.
    let calls = probe.counter("on_main_thread");
    i.on_main_thread();
    assert_eq!(probe.counter("on_main_thread"), calls + 1);

    // Four thread-pool tasks per block, all done before request_exec returned.
    let tasks = probe.counter("pool_tasks");
    block(&mut p, &input, &side, &[]);
    assert_eq!(probe.counter("pool_tasks"), tasks + 4);

    i.deactivate(p);
    assert!(
        !i.is_activated() && !i.is_processing(),
        "deactivation stops processing first"
    );
    // Again, at another size: the block-size range is fixed until deactivation.
    let mut p = i
        .activate(&ProcessSpec {
            sample_rate: 44100.0,
            min_frames: 32,
            max_frames: 32,
        })
        .unwrap();
    let (out, _, _) = block(&mut p, &input[..32], &side[..32], &[]);
    assert!(out.iter().all(|o| o[0].is_finite()));
    assert!(probe.journal().iter().any(|l| l == "activate 44100 32 32"));
    i.deactivate(p);
    // `reset` is the processor's, so [audio-thread]: from a thread that has not processed yet
    // too (the offline render resets before its first block, on its own thread).
    let mut p = i.activate(&spec()).unwrap();
    std::thread::scope(|s| s.spawn(|| p.reset()).join().unwrap());
    i.deactivate(p);
    no_thread_violations(probe, &i);
}

#[test]
fn parameter_changes_reach_the_block_sample_accurately_and_from_the_main_thread() {
    let fx = Fixture::new("parameter_changes_reach_");
    let probe = &fx.probe;
    let mut i = fx.open("org.zonus.test.gain");
    let mut p = i.activate(&spec()).unwrap();
    let ones = vec![1.0f32; FRAMES];
    let zeros = vec![0.0f32; FRAMES];
    block(&mut p, &ones, &zeros, &[]);
    // An engine event at frame 10.
    let ev = Event {
        time: 10,
        kind: EventKind::ParamValue {
            id: GAIN,
            value: 0.5,
        },
    };
    let (out, _, _) = block(&mut p, &ones, &zeros, &[ev]);
    println!("frames 9..12: {:?}", &out[9..12]);
    assert_eq!(
        (out[9][0], out[10][0]),
        (1.0, 0.5),
        "the change lands on its frame"
    );
    // A person's move while processing: no flush, the next block carries it at frame 0.
    let flushes = probe.counter("flushes");
    i.set_param(GAIN, 2.0);
    assert_eq!(
        probe.counter("flushes"),
        flushes,
        "no flush while processing"
    );
    let (out, _, _) = block(&mut p, &ones, &zeros, &[]);
    assert_eq!(out[0][0], 2.0);
    // The switch turns the sidechain on.
    i.set_param(MODE, 1.0);
    let (out, _, _) = block(&mut p, &ones, &vec![0.5; FRAMES], &[]);
    assert_eq!(out[0][0], 3.0, "(1 + 0.5) * 2");
    i.deactivate(p);
    no_thread_violations(probe, &i);
}

#[test]
fn state_round_trips_into_a_different_instance() {
    let fx = Fixture::new("state_round_trips_into_a");
    let probe = &fx.probe;
    let mut first = fx.open("org.zonus.test.gain");
    first.set_param(GAIN, 0.75);
    first.set_param(MODE, 1.0);
    let state = first.save_state().unwrap();
    let parts: Vec<(&str, &[u8])> = state.iter().collect();
    println!("{parts:?}");
    // One part, the plain state's own bytes: not state-context's, and nothing around them.
    assert_eq!((parts.len(), parts[0].0), (1, "data"));
    assert_eq!(&parts[0].1[..4], b"ZTG1");
    // state-context is for a purpose: a duplicate (CLAP_STATE_CONTEXT_FOR_DUPLICATE = 2).
    let dup = first.save_state_for(StateContext::Duplicate).unwrap();
    assert_eq!(&dup.require("data").unwrap()[..2], &[b'C', 2]);
    let mut second = fx.open("org.zonus.test.gain");
    assert_ne!(
        second.param_value(GAIN),
        Some(0.75),
        "the second instance does not already hold it"
    );
    second.load_state(&state).unwrap();
    assert_eq!(
        (second.param_value(GAIN), second.param_value(MODE)),
        (Some(0.75), Some(1.0))
    );
    let mut seen = Vec::new();
    second.drain_notifications(&mut |n| seen.push(n));
    println!("{seen:?}");
    assert!(
        seen.contains(&Notification::ParamValue {
            id: GAIN,
            value: 0.75
        }),
        "a load announces every parameter"
    );
    let data = parts[0].1;
    refuses(
        &mut second,
        &[
            ("no parts", PluginState::new()),
            ("another part", PluginState::new().with("component", data)),
            ("nothing", PluginState::new().with("data", [])),
            ("rubbish", PluginState::new().with("data", "rubbish")),
            (
                "cut",
                PluginState::new().with("data", &data[..data.len() - 1]),
            ),
            ("a duplicate's, which is not a project's", dup.clone()),
        ],
    );
    second
        .load_state(&state.clone().with("later", "unknown"))
        .expect("a part it does not know is ignored");
    second
        .load_state_for(&dup, StateContext::Duplicate)
        .unwrap();
    assert_eq!(second.param_value(GAIN), Some(0.75), "and changes nothing");

    // A move made while active but before the first block is flushed before saving.
    let p = first.activate(&spec()).unwrap();
    first.set_param(GAIN, 1.25);
    let state = first.save_state().unwrap();
    second.load_state(&state).unwrap();
    assert_eq!(second.param_value(GAIN), Some(1.25));
    first.deactivate(p);
    no_thread_violations(probe, &first);
}

#[test]
fn the_editor_embeds_in_a_host_parent_and_its_timers_and_fds_are_served() {
    let fx = Fixture::new("the_editor_embeds_in_a_h");
    let probe = &fx.probe;
    let mut i = fx.open("org.zonus.test.gain");
    let ticks = probe.counter("timer_ticks");
    let reads = probe.counter("fd_reads");
    probe.clear_journal();
    // Any non-null handle of this platform's kind: the test plugin only checks the protocol.
    let mut fake_view = 0u64;
    let parent = if cfg!(target_os = "macos") {
        ParentWindow::AppKit(&mut fake_view as *mut u64 as usize)
    } else if cfg!(windows) {
        ParentWindow::Win32(&mut fake_view as *mut u64 as usize)
    } else {
        ParentWindow::X11(42)
    };
    let editor = i.editor().expect("the plugin offers an embeddable editor");
    assert_eq!(
        editor.preferred_size(),
        (640, 480),
        "the fallback before the editor exists"
    );
    editor.open(parent, 2.0).unwrap();
    assert_eq!(editor.preferred_size(), (300, 200));
    assert!(editor.can_resize());
    assert_eq!(
        editor.set_size(457, 333),
        (450, 330),
        "the plugin's adjustment is what is used"
    );
    let wrong = if cfg!(target_os = "macos") {
        ParentWindow::X11(1)
    } else {
        ParentWindow::AppKit(1)
    };
    let _ = wrong;
    // Timers registered by the plugin fire from on_main_thread once due.
    let due = i.next_timer_due().expect("the editor registered a timer");
    std::thread::sleep(
        due.saturating_duration_since(std::time::Instant::now())
            + std::time::Duration::from_millis(2),
    );
    i.on_main_thread();
    println!("timer ticks {} -> {}", ticks, probe.counter("timer_ticks"));
    assert_eq!(probe.counter("timer_ticks"), ticks + 1);
    if cfg!(all(unix, not(target_os = "macos"))) {
        // On Linux the main-thread turn polls the descriptors and serves the ready ones itself.
        let fds = i.posix_fds();
        println!("fds {fds:?}");
        assert_eq!(fds.len(), 1, "the editor's descriptor is registered");
        assert_eq!(
            probe.counter("fd_reads"),
            reads + 1,
            "served by the turn that ran the timer"
        );
        i.on_main_thread();
        assert_eq!(
            probe.counter("fd_reads"),
            reads + 1,
            "not served when not ready"
        );
    } else if cfg!(unix) {
        let fds = i.posix_fds();
        println!("fds {fds:?}");
        assert_eq!(fds.len(), 1, "the editor's descriptor is registered");
        i.on_posix_fd(fds[0].0, fds[0].1);
        assert_eq!(probe.counter("fd_reads"), reads + 1);
    }
    i.editor().unwrap().close();
    assert!(
        i.next_timer_due().is_none() && i.posix_fds().is_empty(),
        "destroy unregistered both"
    );
    let journal = probe.journal();
    println!("{journal:?}");
    let order: Vec<&str> = journal
        .iter()
        .map(String::as_str)
        .filter(|l| l.starts_with("gui."))
        .collect();
    assert_eq!(
        order,
        vec![
            "gui.create",
            "gui.set_scale 2",
            "gui.set_parent",
            "gui.show",
            "gui.set_size 450x330",
            "gui.hide",
            "gui.destroy"
        ],
        "create, parent, show; hide before destroy"
    );
    // The note effect has no editor.
    assert!(fx.open("org.zonus.test.notes").editor().is_none());
    no_thread_violations(probe, &i);
}

#[test]
fn notes_go_in_as_clap_notes_and_come_back_with_the_transport() {
    let fx = Fixture::new("notes_go_in_as_clap_note");
    let probe = &fx.probe;
    let mut i = fx.open("org.zonus.test.notes");
    let mut p = i.activate(&spec()).unwrap();
    let on = Event {
        time: 5,
        kind: EventKind::NoteOn {
            port: 0,
            channel: 2,
            key: 60,
            velocity: 0.5,
            note_id: -1,
        },
    };
    let off = Event {
        time: 20,
        kind: EventKind::NoteOff {
            port: 0,
            channel: 2,
            key: 60,
            velocity: 0.0,
            note_id: -1,
        },
    };
    let cc = Event {
        time: 30,
        kind: EventKind::Midi {
            port: 0,
            bytes: [0xB2, 74, 100],
        },
    };
    let (_, out, _) = std::thread::scope(|s| {
        s.spawn(|| {
            let mut outputs: [PortBuffersMut; 0] = [];
            let mut ev_in = EventList::with_capacity(8);
            for e in [on, off, cc] {
                ev_in.push(e);
            }
            let mut ev_out = EventList::with_capacity(16);
            let transport = Transport {
                playing: true,
                tempo_bpm: 100.0,
                time_signature: (4, 4),
                ..Default::default()
            };
            let mut io = ProcessIo {
                frames: FRAMES,
                steady_time: 0,
                transport: &transport,
                inputs: &[],
                outputs: &mut outputs,
                events_in: &ev_in,
                events_out: &mut ev_out,
            };
            let status = p.process(&mut io);
            ((), ev_out, status)
        })
        .join()
        .unwrap()
    });
    let got: Vec<(u32, EventKind)> = out.as_slice().iter().map(|e| (e.time, e.kind)).collect();
    for g in &got {
        println!("{g:?}");
    }
    let note = |time, on, key| {
        let (port, channel, velocity, note_id) = (0, 2, if on { 0.5 } else { 0.0 }, -1);
        (
            time,
            if on {
                EventKind::NoteOn {
                    port,
                    channel,
                    key,
                    velocity,
                    note_id,
                }
            } else {
                EventKind::NoteOff {
                    port,
                    channel,
                    key,
                    velocity,
                    note_id,
                }
            },
        )
    };
    assert_eq!(
        got,
        vec![
            (
                0,
                EventKind::Midi {
                    port: 0,
                    bytes: [0xB0, 20, 100]
                }
            ),
            note(5, true, 60),
            note(5, true, 72),
            note(20, false, 60),
            note(20, false, 72),
            (
                30,
                EventKind::Midi {
                    port: 0,
                    bytes: [0xB2, 74, 100]
                }
            ),
        ],
        "the transport's tempo, each note doubled an octave up, MIDI through"
    );
    i.deactivate(p);
    no_thread_violations(probe, &i);
}

#[test]
fn the_exact_position_reaches_the_plugin_beside_clap_s_fixed_point() {
    // `transport/1`: the engine's positions, unrounded, for the call they were written for, every
    // field. The block at sample 112128, 128 BPM, 48 kHz is the arpeggiator's finding: CLAP's
    // beats are 9e-12 low there. Block 0 loops, block 1 does not (its loop edges are then 0).
    let fx = Fixture::new("the_exact_position_reaches");
    let probe = &fx.probe;
    let mut i = fx.open("org.zonus.test.notes");
    let mut p = i.activate(&spec()).unwrap();
    let beats = 112_128.0 / 48_000.0 * 128.0 / 60.0;
    let transports: Vec<Transport> = [0u64, 64]
        .iter()
        .map(|&n| Transport {
            playing: true,
            tempo_bpm: 128.0,
            time_signature: (4, 4),
            position_beats: beats + n as f64,
            position_seconds: (112_128 + n) as f64 / 48_000.0,
            bar_start_beats: 4.0 + n as f64 + 0.1,
            loop_beats: (n == 0).then_some((beats - 1.0 / 3.0, beats + 2.0 / 3.0)),
            ..Default::default()
        })
        .collect();
    let fields = [
        "exact_beats_bits",
        "exact_seconds_bits",
        "exact_bar_start_bits",
        "exact_loop_start_bits",
        "exact_loop_end_bits",
    ];
    let seen: Vec<(u64, [f64; 5])> = std::thread::scope(|s| {
        s.spawn(|| {
            transports
                .iter()
                .zip([0u64, 64])
                .map(|(transport, steady_time)| {
                    let mut outputs: [PortBuffersMut; 0] = [];
                    let ev_in = EventList::with_capacity(1);
                    let mut ev_out = EventList::with_capacity(4);
                    let mut io = ProcessIo {
                        frames: FRAMES,
                        steady_time,
                        transport,
                        inputs: &[],
                        outputs: &mut outputs,
                        events_in: &ev_in,
                        events_out: &mut ev_out,
                    };
                    p.process(&mut io);
                    (
                        probe.counter("transport_beats"),
                        fields.map(|f| f64::from_bits(probe.counter(f))),
                    )
                })
                .collect()
        })
        .join()
        .unwrap()
    });
    for (n, ((fixed, exact), t)) in seen.iter().zip(&transports).enumerate() {
        let (loop_start, loop_end) = t.loop_beats.unwrap_or((0.0, 0.0));
        let want = [
            t.position_beats,
            t.position_seconds,
            t.bar_start_beats,
            loop_start,
            loop_end,
        ];
        let decoded = *fixed as i64 as f64 / (1u64 << 31) as f64;
        println!(
            "block {n}: CLAP fixed point beats {fixed} = {decoded:.17} ({:+e} from the engine's)",
            decoded - t.position_beats
        );
        for ((name, got), want) in fields.iter().zip(exact).zip(want) {
            println!(
                "block {n}: {name:22} engine {want:.17} ({:#018x}), transport/1 {got:.17} ({:#018x})",
                want.to_bits(),
                got.to_bits()
            );
            assert_eq!(
                got.to_bits(),
                want.to_bits(),
                "block {n} {name}: the engine's f64"
            );
        }
        assert_eq!(
            *fixed as i64,
            (t.position_beats * (1u64 << 31) as f64).round() as i64,
            "the CLAP transport is unchanged"
        );
    }
    assert_ne!(
        (seen[0].0 as i64 as f64 / (1u64 << 31) as f64).to_bits(),
        beats.to_bits(),
        "the case is one that fixed point loses"
    );
    i.deactivate(p);
    no_thread_violations(probe, &i);
}

#[test]
fn a_plugin_that_cannot_run_passes_audio_rather_than_deleting_it() {
    let fx = Fixture::new("a_plugin_that_cannot_run");
    let probe = &fx.probe;
    let mut i = fx.open("org.zonus.test.gain");
    let mut p = i.activate(&spec()).unwrap();
    // A block longer than the activated range is not given to the plugin.
    let input = vec![0.3f32; FRAMES * 2];
    let (out, _, status) = block(&mut p, &input, &input, &[]);
    assert_eq!(status, ProcessStatus::Continue);
    assert!(
        out.iter().all(|o| o[0] == 0.3 && o[1] == -0.3),
        "passed through unchanged"
    );
    i.deactivate(p);
    no_thread_violations(probe, &i);
}
