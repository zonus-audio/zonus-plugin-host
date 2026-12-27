//! The CLAP host against the plugins actually installed on this machine: on a development machine
//! Zonus's own devices exported as CLAP and whatever else is there. Ported from the
//! parts of the C++ `Tests_ClapFormat` / `Tests_ClapInstance` that read real plugins. A machine
//! without any still passes, and says so.
//!
//! Runs on the process's main thread (`harness = false`): a plug-in made with JUCE takes the
//! thread that created it for its message thread, and on macOS that had better be the main thread.

use zonus_plugin_api::*;
use zonus_plugin_host::clap::*;

const FRAMES: usize = 512;
const RATE: f64 = 44100.0;

fn signal(block: usize, channel: usize) -> Vec<f32> {
    // Two tones an octave apart, one per channel, so folding stereo to mono shows.
    let hz = if channel == 0 { 220.0 } else { 440.0 };
    (0..FRAMES)
        .map(|i| {
            (0.35 * (2.0 * std::f64::consts::PI * hz * (block * FRAMES + i) as f64 / RATE).sin())
                as f32
        })
        .collect()
}

/// Eight blocks of the test signal on an audio thread of its own; the main output, flattened.
fn run(p: &mut Box<dyn PluginProcessor>, ports: &AudioPortLayout) -> Vec<f32> {
    std::thread::scope(|s| {
        s.spawn(|| {
            let mut all = Vec::new();
            for block in 0..8 {
                let inputs_owned: Vec<Vec<Vec<f32>>> = ports
                    .inputs
                    .iter()
                    .map(|port| {
                        (0..port.channels as usize)
                            .map(|c| {
                                if port.main {
                                    signal(block, c)
                                } else {
                                    vec![0.0; FRAMES]
                                }
                            })
                            .collect()
                    })
                    .collect();
                let in_refs: Vec<Vec<&[f32]>> = inputs_owned
                    .iter()
                    .map(|p| p.iter().map(|c| c.as_slice()).collect())
                    .collect();
                let inputs: Vec<PortBuffers> = in_refs
                    .iter()
                    .map(|c| PortBuffers { channels: c })
                    .collect();
                let mut outs_owned: Vec<Vec<Vec<f32>>> = ports
                    .outputs
                    .iter()
                    .map(|p| vec![vec![0.0f32; FRAMES]; p.channels as usize])
                    .collect();
                {
                    let mut out_refs: Vec<Vec<&mut [f32]>> = outs_owned
                        .iter_mut()
                        .map(|p| p.iter_mut().map(|c| c.as_mut_slice()).collect())
                        .collect();
                    let mut outputs: Vec<PortBuffersMut> = out_refs
                        .iter_mut()
                        .map(|c| PortBuffersMut { channels: c })
                        .collect();
                    let ev_in = EventList::with_capacity(4);
                    let mut ev_out = EventList::with_capacity(256);
                    let transport = Transport {
                        playing: true,
                        tempo_bpm: 120.0,
                        time_signature: (4, 4),
                        ..Default::default()
                    };
                    let mut io = ProcessIo {
                        frames: FRAMES,
                        steady_time: (block * FRAMES) as u64,
                        transport: &transport,
                        inputs: &inputs,
                        outputs: &mut outputs,
                        events_in: &ev_in,
                        events_out: &mut ev_out,
                    };
                    p.process(&mut io);
                }
                if let Some(main) = outs_owned.first() {
                    for c in main {
                        all.extend_from_slice(c);
                    }
                }
            }
            all
        })
        .join()
        .unwrap()
    })
}

fn check(ok: bool, what: String, failures: &mut u32) {
    println!("  {} : {what}", if ok { "ok  " } else { "FAIL" });
    if !ok {
        *failures += 1;
    }
}

pub fn main() {
    let mut failures = 0;
    let format = ClapFormat::new();
    let scanned = format.scan(&[]);
    let found: Vec<PluginDescriptor> = scanned
        .iter()
        .filter_map(|r| r.as_ref().ok().cloned())
        .collect();
    if found.is_empty() {
        println!("(no CLAP plugins installed: the checks of real plugins are not run)");
        return;
    }
    println!(
        "[reading the {} plugins installed ({} files refused)]",
        found.len(),
        scanned.iter().filter(|r| r.is_err()).count()
    );
    check(
        found.iter().all(|d| !d.name.is_empty()),
        "every one carries a name (a mandatory field)".into(),
        &mut failures,
    );
    let mut ids: Vec<String> = found
        .iter()
        .map(|d| format!("{} in {}", d.id, d.path.display()))
        .collect();
    ids.sort();
    ids.dedup();
    check(
        ids.len() == found.len(),
        format!(
            "{} of {} ids distinct in their files",
            ids.len(),
            found.len()
        ),
        &mut failures,
    );

    // A plain Zonus audio effect, else any effect with a stereo main input and output.
    let stereo = |d: &&PluginDescriptor| {
        !is_instrument(&d.features) && d.features.iter().any(|f| f == "audio-effect")
    };
    let pick = found
        .iter()
        .filter(stereo)
        .find(|d| d.name.starts_with("Zonus Gain"))
        .or_else(|| found.iter().find(stereo));
    let Some(desc) = pick else {
        println!("(no audio effect installed)");
        return;
    };
    println!("\n[opening {} ({})]", desc.name, desc.path.display());
    let mut i = match format.instantiate_clap(desc) {
        Ok(i) => i,
        Err(e) => {
            check(false, format!("it instantiates: {e}"), &mut failures);
            return crate::fail();
        }
    };
    let ports = i.audio_ports();
    println!(
        "  {ports:?}\n  latency {} tail {:?}",
        i.latency_frames(),
        i.tail_frames()
    );
    check(
        !ports.outputs.is_empty(),
        "it declares an output".into(),
        &mut failures,
    );
    let params = i.params();
    check(
        params.iter().all(|p| !p.name.is_empty()),
        format!("{} parameters, all named", params.len()),
        &mut failures,
    );

    let spec = ProcessSpec {
        sample_rate: RATE,
        min_frames: 1,
        max_frames: FRAMES as u32,
    };
    let mut p = i.activate(&spec).expect("it activates");
    check(
        i.is_activated() && !i.is_processing(),
        "activated, not yet processing".into(),
        &mut failures,
    );
    let out = run(&mut p, &ports);
    let peak = out.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    check(
        out.iter().all(|x| x.is_finite()),
        "no NaN or infinity in eight blocks".into(),
        &mut failures,
    );
    check(
        peak > 1e-6 && peak < 100.0,
        format!("something came out and it is not runaway: peak {peak:.4}"),
        &mut failures,
    );
    i.deactivate(p);

    // A parameter moved, the state saved, and a DIFFERENT instance given it: same values, same sound.
    if let Some(param) = params
        .iter()
        .find(|p| p.flags.automatable && !p.flags.stepped && p.max > p.min)
    {
        let value = param.min + 0.3 * (param.max - param.min);
        i.set_param(param.id, value);
        let back = i.param_value(param.id).unwrap_or(f64::NAN);
        check(
            (back - value).abs() < 1e-4 * (param.max - param.min),
            format!(
                "{} ({}..{}) set to {value:?}, read back {back:?}",
                param.name, param.min, param.max
            ),
            &mut failures,
        );
        let state = i.save_state().expect("it saves");
        let mut second = format.instantiate_clap(desc).unwrap();
        second
            .load_state(&state)
            .expect("a second instance takes the state");
        let again = second.param_value(param.id).unwrap_or(f64::NAN);
        check(
            (again - back).abs() < 1e-9,
            format!(
                "the state carried it: {again:.4} ({} bytes)",
                state.byte_len()
            ),
            &mut failures,
        );
        let mut pa = i.activate(&spec).unwrap();
        let mut pb = second.activate(&spec).unwrap();
        let (a, b) = (run(&mut pa, &ports), run(&mut pb, &ports));
        let worst = a
            .iter()
            .zip(&b)
            .fold(0.0f32, |m, (x, y)| m.max((x - y).abs()));
        check(
            worst <= 1e-4,
            format!("and the two sound the same: worst difference {worst:e}"),
            &mut failures,
        );
        i.deactivate(pa);
        second.deactivate(pb);
        check(
            second.log_errors() == 0,
            "the second instance logged no errors".into(),
            &mut failures,
        );
    }

    // Again at another block size: the range is fixed until deactivation.
    let mut p = i
        .activate(&ProcessSpec {
            sample_rate: 48000.0,
            min_frames: 1,
            max_frames: FRAMES as u32,
        })
        .unwrap();
    let out = run(&mut p, &ports);
    check(
        out.iter().all(|x| x.is_finite()),
        "it re-activates at another rate".into(),
        &mut failures,
    );
    i.deactivate(p);
    check(
        !i.is_processing() && !i.is_activated(),
        "deactivation stops and deactivates".into(),
        &mut failures,
    );

    // Whether the editor LOOKS right is not a test; that it is offered in an embeddable form is.
    let mut with_editors = 0;
    let mut checked = 0;
    for d in found.iter().take(6) {
        if let Ok(mut inst) = format.instantiate_clap(d) {
            checked += 1;
            if inst.editor().is_some() {
                with_editors += 1;
            }
        }
    }
    check(
        with_editors > 0,
        format!("{with_editors} of {checked} offer an embeddable editor"),
        &mut failures,
    );
    check(
        i.log_errors() == 0,
        format!(
            "the plugin logged {} errors about this host",
            i.log_errors()
        ),
        &mut failures,
    );
    drop(i);
    if failures > 0 {
        println!("\n{failures} CHECK(S) FAILED");
        return crate::fail();
    }
    println!("\nALL CHECKS PASSED");
}
