//! The AU host against the Audio Units installed on this Mac, and the corpus-style check before
//! the engine hosts devices: the same Zonus device as AU and as CLAP sounds the same. On the main
//! thread. Elsewhere than macOS, nothing to do.

#[cfg(target_os = "macos")]
pub fn main() {
    use crate::common::*;
    use zonus_plugin_api::*;
    use zonus_plugin_host::au::AuFormat;
    use zonus_plugin_host::clap::ClapFormat;

    const FRAMES: usize = 512;
    const RATE: f64 = 44100.0;
    let mut failures = 0u32;
    let mut check = |ok: bool, what: String| {
        println!("  {} : {what}", if ok { "ok  " } else { "FAIL" });
        if !ok {
            failures += 1;
        }
    };
    let spec = ProcessSpec {
        sample_rate: RATE,
        min_frames: 1,
        max_frames: FRAMES as u32,
    };
    let all = AuFormat::list();
    let third_party: Vec<&PluginDescriptor> = all.iter().filter(|d| d.vendor != "Apple").collect();
    println!(
        "[{} Audio Units, {} not Apple's]",
        all.len(),
        third_party.len()
    );
    let effects: Vec<&PluginDescriptor> = all
        .iter()
        .filter(|d| d.id.starts_with("aufx") || d.id.starts_with("aumu"))
        .collect();
    let (mut opened, mut problems) = (0, Vec::new());
    for d in &effects {
        match AuFormat::new().instantiate_au(d) {
            Ok(mut i) => {
                let ports = i.audio_ports();
                match i.activate(&spec) {
                    Ok(mut p) => {
                        let out = render(&mut p, &ports, 2, FRAMES, RATE);
                        i.deactivate(p);
                        if out.iter().flatten().all(|x| x.is_finite()) {
                            opened += 1;
                        } else {
                            problems.push(format!("{}: non-finite", d.name));
                        }
                    }
                    Err(e) => problems.push(format!("{}: {e}", d.name)),
                }
            }
            Err(e) => problems.push(format!("{}: {e}", d.name)),
        }
    }
    for p in &problems {
        println!("    {p}");
    }
    check(
        opened == effects.len(),
        format!(
            "{opened} of {} effects and instruments open, render finite and close",
            effects.len()
        ),
    );

    let claps: Vec<PluginDescriptor> = ClapFormat::new()
        .scan(&[])
        .into_iter()
        .filter_map(Result::ok)
        .collect();
    let (mut compared, mut worst) = (0, (0.0f32, String::new()));
    for a in all
        .iter()
        .filter(|d| d.name.starts_with("Zonus ") && d.id.starts_with("aufx"))
    {
        let Some(c) = claps.iter().find(|c| c.name == a.name) else {
            continue;
        };
        let (Ok(mut ai), Ok(mut ci)) = (
            AuFormat::new().instantiate_au(a),
            ClapFormat::new().instantiate_clap(c),
        ) else {
            continue;
        };
        let (ap, cp) = (ai.audio_ports(), ci.audio_ports());
        if ap.outputs.first().map(|p| p.channels) != Some(2)
            || cp.outputs.first().map(|p| p.channels) != Some(2)
        {
            continue;
        }
        let (Ok(mut x), Ok(mut y)) = (ai.activate(&spec), ci.activate(&spec)) else {
            continue;
        };
        let (ox, oy) = (
            render(&mut x, &ap, 8, FRAMES, RATE),
            render(&mut y, &cp, 8, FRAMES, RATE),
        );
        ai.deactivate(x);
        ci.deactivate(y);
        let max_diff = |p: &Vec<Vec<f32>>, q: &Vec<Vec<f32>>| {
            p.iter()
                .flatten()
                .zip(q.iter().flatten())
                .fold(0.0f32, |m, (a, b)| m.max((a - b).abs()))
        };
        let diff = max_diff(&ox, &oy);
        if diff > 1e-5
            && let Ok(mut twin) = ClapFormat::new().instantiate_clap(c)
            && let Ok(mut t) = twin.activate(&spec)
        {
            let oz = render(&mut t, &cp, 8, FRAMES, RATE);
            twin.deactivate(t);
            let self_diff = max_diff(&oy, &oz);
            if self_diff > 1e-5 {
                println!(
                    "    {}: not comparable, it differs from itself by {self_diff:e}",
                    a.name
                );
                continue;
            }
            println!("    {}: AU and CLAP differ by {diff:e}", a.name);
        }
        compared += 1;
        if diff > worst.0 {
            worst = (diff, a.name.clone());
        }
    }
    if compared > 0 {
        check(
            worst.0 <= 1e-5,
            format!(
                "{compared} Zonus devices sound the same as AU and CLAP; worst {:e} ({})",
                worst.0, worst.1
            ),
        );
    } else {
        println!("(no Zonus device installed as both AU and CLAP)");
    }

    if let Some(d) = all.iter().find(|d| d.name == "Zonus Gain") {
        let mut i = AuFormat::new().instantiate_au(d).unwrap();
        if let Some(p) = i
            .params()
            .into_iter()
            .find(|p| p.flags.automatable && p.max > p.min)
        {
            let value = p.min + 0.3 * (p.max - p.min);
            i.set_param(p.id, value);
            let back = i.param_value(p.id).unwrap_or(f64::NAN);
            let state = i.save_state().unwrap();
            let mut second = AuFormat::new().instantiate_au(d).unwrap();
            second.load_state(&state).unwrap();
            let again = second.param_value(p.id).unwrap_or(f64::NAN);
            check(
                (again - back).abs() <= 1e-4 * (p.max - p.min),
                format!(
                    "Zonus Gain AU: {back:.4} survives the ClassInfo state ({} bytes) as {again:.4}",
                    state.byte_len()
                ),
            );
        }
    }
    let editors = third_party
        .iter()
        .take(8)
        .filter(|d| {
            AuFormat::new()
                .instantiate_au(d)
                .is_ok_and(|mut i| i.editor().is_some())
        })
        .count();
    check(
        editors > 0 || third_party.is_empty(),
        format!(
            "{editors} of {} offer a Cocoa view",
            third_party.len().min(8)
        ),
    );
    if failures > 0 {
        println!("\n{failures} CHECK(S) FAILED");
        return crate::fail();
    }
    println!("\nALL CHECKS PASSED");
}

#[cfg(not(target_os = "macos"))]
pub fn main() {
    println!("(Audio Units exist only on macOS)");
}
