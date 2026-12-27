//! The VST3 host against the VST3 plugins installed on this machine (Zonus's own devices exported
//! as VST3, and whatever else is there), and the corpus-style check available before
//! the engine hosts devices: the same Zonus device as VST3 and as CLAP, both hosted here, fed the
//! same audio, must sound the same (the DSP is the same; any difference is the hosting).
//! A machine without them passes, and says so. On the process's main thread.

use crate::common::*;
use zonus_plugin_api::*;
use zonus_plugin_host::clap::ClapFormat;
use zonus_plugin_host::vst3::*;

const FRAMES: usize = 512;
const RATE: f64 = 44100.0;

fn check(ok: bool, what: String, failures: &mut u32) {
    println!("  {} : {what}", if ok { "ok  " } else { "FAIL" });
    if !ok {
        *failures += 1;
    }
}

pub fn main() {
    let mut failures = 0;
    let scanned = Vst3Format::new().scan(&[]);
    let found: Vec<PluginDescriptor> = scanned
        .iter()
        .filter_map(|r| r.as_ref().ok().cloned())
        .collect();
    if found.is_empty() {
        println!("(no VST3 plugins installed: the checks of real plugins are not run)");
        return;
    }
    let refused: Vec<String> = scanned
        .iter()
        .filter_map(|r| r.as_ref().err().map(|e| e.to_string()))
        .collect();
    println!(
        "[{} VST3 plugins installed, {} files refused]",
        found.len(),
        refused.len()
    );
    for r in &refused {
        println!("    {r}");
    }
    check(
        found.iter().all(|d| !d.name.is_empty() && d.id.len() == 32),
        "every one named, with a 32-digit class id".into(),
        &mut failures,
    );

    let spec = ProcessSpec {
        sample_rate: RATE,
        min_frames: 1,
        max_frames: FRAMES as u32,
    };
    // Every plugin opens, activates, processes and closes; none logs a crash on the way.
    let mut opened = 0;
    for d in &found {
        match Vst3Format::new().instantiate_vst3(d) {
            Ok(mut i) => {
                let ports = i.audio_ports();
                match i.activate(&spec) {
                    Ok(mut p) => {
                        let out = render(&mut p, &ports, 2, FRAMES, RATE);
                        i.deactivate(p);
                        if out.iter().flatten().all(|x| x.is_finite()) {
                            opened += 1;
                        } else {
                            println!("    {}: non-finite output", d.name);
                        }
                    }
                    Err(e) => println!("    {}: {e}", d.name),
                }
            }
            Err(e) => println!("    {}: {e}", d.name),
        }
    }
    check(
        opened == found.len(),
        format!(
            "{opened} of {} open, activate, process finite and close",
            found.len()
        ),
        &mut failures,
    );

    // The same device as VST3 and as CLAP.
    let clap_found: Vec<PluginDescriptor> = ClapFormat::new()
        .scan(&[])
        .into_iter()
        .filter_map(Result::ok)
        .collect();
    let mut compared = 0;
    let mut worst = (0.0f32, String::new());
    for v in found.iter().filter(|d| d.name.starts_with("Zonus ")) {
        let Some(c) = clap_found.iter().find(|c| c.name == v.name) else {
            continue;
        };
        let (Ok(mut vi), Ok(mut ci)) = (
            Vst3Format::new().instantiate_vst3(v),
            ClapFormat::new().instantiate_clap(c),
        ) else {
            continue;
        };
        let (vp, cp) = (vi.audio_ports(), ci.audio_ports());
        if vp.outputs.first().map(|p| p.channels) != Some(2)
            || cp.outputs.first().map(|p| p.channels) != Some(2)
            || vi.note_ports().inputs > 0 && vp.inputs.is_empty()
        {
            continue;
        }
        let (Ok(mut a), Ok(mut b)) = (vi.activate(&spec), ci.activate(&spec)) else {
            continue;
        };
        let (x, y) = (
            render(&mut a, &vp, 8, FRAMES, RATE),
            render(&mut b, &cp, 8, FRAMES, RATE),
        );
        vi.deactivate(a);
        ci.deactivate(b);
        let max_diff = |x: &Vec<Vec<f32>>, y: &Vec<Vec<f32>>| {
            x.iter()
                .flatten()
                .zip(y.iter().flatten())
                .fold(0.0f32, |m, (p, q)| m.max((p - q).abs()))
        };
        let diff = max_diff(&x, &y);
        // A device that does not repeat ITSELF cannot be asked to repeat a copy (the Doubler
        // randomises its detune, which is the effect): a second CLAP instance decides, and the
        // exclusion is printed with its number, as the C++ test does.
        if diff > 1e-5
            && let Ok(mut twin) = ClapFormat::new().instantiate_clap(c)
            && let Ok(mut t) = twin.activate(&spec)
        {
            let z = render(&mut t, &cp, 8, FRAMES, RATE);
            twin.deactivate(t);
            let self_diff = max_diff(&y, &z);
            if self_diff > 1e-5 {
                println!(
                    "    {}: not comparable, it differs from itself by {self_diff:e}",
                    v.name
                );
                continue;
            }
        }
        compared += 1;
        if diff > worst.0 {
            worst = (diff, v.name.clone());
        }
        if diff > 1e-5 {
            println!("    {}: VST3 and CLAP differ by {diff:e}", v.name);
        }
    }
    if compared > 0 {
        check(
            worst.0 <= 1e-5,
            format!(
                "{compared} Zonus devices sound the same as VST3 and CLAP; worst {:e} ({})",
                worst.0, worst.1
            ),
            &mut failures,
        );
    } else {
        println!(
            "(no Zonus device installed as both VST3 and CLAP: the cross-format check is not run)"
        );
    }

    // A moved parameter survives a state round-trip into a second instance.
    if let Some(d) = found
        .iter()
        .find(|d| d.name == "Zonus Gain")
        .or_else(|| found.first())
    {
        let mut i = Vst3Format::new().instantiate_vst3(d).unwrap();
        if let Some(p) = i
            .params()
            .into_iter()
            .find(|p| p.flags.automatable && !p.flags.stepped && p.max > p.min)
        {
            let value = p.min + 0.3 * (p.max - p.min);
            i.set_param(p.id, value);
            let back = i.param_value(p.id).unwrap_or(f64::NAN);
            check(
                (back - value).abs() <= 1e-4 * (p.max - p.min),
                format!("{} {}: set {value:.4}, read {back:.4}", d.name, p.name),
                &mut failures,
            );
            let state = i.save_state().unwrap();
            let mut second = Vst3Format::new().instantiate_vst3(d).unwrap();
            second.load_state(&state).unwrap();
            let again = second.param_value(p.id).unwrap_or(f64::NAN);
            // A plug-in snaps a value to its interval when it stores it (the controller echoed the
            // unsnapped one): the C++ test's tolerance, 1e-4 of the range.
            check(
                (again - back).abs() <= 1e-4 * (p.max - p.min),
                format!(
                    "the state ({} bytes) carried it: {again:?} (was {back:?})",
                    state.byte_len()
                ),
                &mut failures,
            );
        }
    }
    let editors = found
        .iter()
        .take(8)
        .filter(|d| {
            Vst3Format::new()
                .instantiate_vst3(d)
                .is_ok_and(|mut i| i.editor().is_some())
        })
        .count();
    check(
        editors > 0,
        format!(
            "{editors} of {} offer an embeddable editor",
            found.len().min(8)
        ),
        &mut failures,
    );
    if failures > 0 {
        println!("\n{failures} CHECK(S) FAILED");
        return crate::fail();
    }
    println!("\nALL CHECKS PASSED");
}
