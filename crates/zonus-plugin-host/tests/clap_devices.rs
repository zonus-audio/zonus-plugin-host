//! The CLAP host against the C++ device bundle (`ZonusDevices.clap`, built by lane E with
//! `devices/scripts/build-clap-bundle.sh` in `zonus`). Part of P4 step 6: the contract read back
//! through CLAP parameter info, the Zonus extensions on every device, sound, notes, state, and the
//! preset-discovery factory.
//!
//! `ZONUS_DEVICES_CLAP=<path to ZonusDevices.clap> ZONUS_DEVICE_CONTRACT=<devices/tests/
//! DeviceContract.inc> cargo test --test clap_devices`. Without them it says so and passes. With
//! `ZONUS_ORACLE_CORPUS=<corpus>/2026-10-19` too, every Device box of the corpus projects with
//! devices is made through `BundleDeviceFactory`, its saved values applied, read back and run: the
//! host's half of the render oracle.
//! On the process's main thread (`harness = false`): where an editor's toolkit starts.

use std::collections::BTreeMap;
use std::path::PathBuf;
use zonus_plugin_api::devices::*;
use zonus_plugin_api::*;
use zonus_plugin_host::clap::*;
use zonus_plugin_host::devices::BundleDeviceFactory;

const ID_PREFIX: &str = "eu.zonus.devices.";

/// One parameter line of `DeviceContract.inc`: `key [min..max step s skew k] def d {a,b,c}`.
#[derive(Debug, Clone)]
struct Contracted {
    key: String,
    min: f64,
    max: f64,
    default: f64,
    choices: Vec<String>,
}

fn parse_contract(text: &str) -> BTreeMap<String, Vec<Contracted>> {
    let body = text
        .split("R\"CONTRACT(")
        .nth(1)
        .and_then(|b| b.split(")CONTRACT\"").next())
        .unwrap_or("");
    let mut out: BTreeMap<String, Vec<Contracted>> = BTreeMap::new();
    let mut device = String::new();
    for line in body.lines() {
        if line.trim().is_empty() {
            continue;
        }
        if !line.starts_with(' ') {
            device = line.trim().to_string();
            out.entry(device.clone()).or_default();
            continue;
        }
        let l = line.trim();
        let (key, rest) = l.split_once(" [").unwrap();
        let (range, rest) = rest.split_once("] def ").unwrap();
        let (min, max) = range.split(' ').next().unwrap().split_once("..").unwrap();
        let (default, choices) = match rest.split_once(" {") {
            Some((d, c)) => (
                d,
                c.trim_end_matches('}')
                    .split(',')
                    .map(str::to_string)
                    .collect(),
            ),
            None => (rest, Vec::new()),
        };
        out.get_mut(&device).unwrap().push(Contracted {
            key: key.to_string(),
            min: min.parse().unwrap(),
            max: max.parse().unwrap(),
            default: default.trim().parse().unwrap(),
            choices,
        });
    }
    out
}

struct Checks {
    failures: u32,
}

impl Checks {
    fn check(&mut self, ok: bool, what: impl AsRef<str>) {
        println!("  {} : {}", if ok { "ok  " } else { "FAIL" }, what.as_ref());
        if !ok {
            self.failures += 1;
        }
    }
}

fn run_block(
    p: &mut Box<dyn PluginProcessor>,
    ports: &AudioPortLayout,
    input: &(dyn Fn(usize, usize) -> f32 + Sync),
    events: &[Event],
    frames: usize,
    steady: u64,
) -> (Vec<Vec<f32>>, EventList) {
    std::thread::scope(|s| {
        s.spawn(|| {
            let ins: Vec<Vec<Vec<f32>>> = ports
                .inputs
                .iter()
                .map(|port| {
                    (0..port.channels as usize)
                        .map(|c| {
                            (0..frames)
                                .map(|i| if port.main { input(c, i) } else { 0.0 })
                                .collect()
                        })
                        .collect()
                })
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
                .map(|p| vec![vec![0.0; frames]; p.channels as usize])
                .collect();
            let mut ev_out = EventList::with_capacity(512);
            {
                let mut out_refs: Vec<Vec<&mut [f32]>> = outs
                    .iter_mut()
                    .map(|p| p.iter_mut().map(|c| c.as_mut_slice()).collect())
                    .collect();
                let mut outputs: Vec<PortBuffersMut> = out_refs
                    .iter_mut()
                    .map(|c| PortBuffersMut { channels: c })
                    .collect();
                let mut ev_in = EventList::with_capacity(64);
                for e in events {
                    ev_in.push(*e);
                }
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
            }
            (outs.into_iter().next().unwrap_or_default(), ev_out)
        })
        .join()
        .unwrap()
    })
}

pub fn main() {
    let (Some(bundle), Some(contract)) = (
        std::env::var_os("ZONUS_DEVICES_CLAP"),
        std::env::var_os("ZONUS_DEVICE_CONTRACT"),
    ) else {
        println!(
            "(ZONUS_DEVICES_CLAP and ZONUS_DEVICE_CONTRACT are not set: the device bundle checks are not run)"
        );
        return;
    };
    let bundle = PathBuf::from(bundle);
    let contract =
        parse_contract(&std::fs::read_to_string(&contract).expect("the contract file reads"));
    let mut c = Checks { failures: 0 };
    let format = ClapFormat::with_theme(HostTheme::new(r#"{"schema":1}"#));

    println!("[the bundle: {}]", bundle.display());
    let found = ClapFormat::scan_file(&bundle).expect("the bundle opens");
    c.check(
        found.len() == contract.len(),
        format!(
            "{} plugins for {} contracted devices",
            found.len(),
            contract.len()
        ),
    );
    let by_device: BTreeMap<String, PluginDescriptor> = found
        .iter()
        .filter_map(|d| {
            d.id.strip_prefix(ID_PREFIX)
                .map(|k| (k.to_string(), d.clone()))
        })
        .collect();
    c.check(
        by_device.len() == found.len(),
        format!("every plugin id is {ID_PREFIX}<registry id>"),
    );

    println!("\n[the contract, read back through CLAP parameter info and param-keys]");
    let (mut params_checked, mut mismatches, mut errors) = (0, Vec::new(), 0u32);
    let mut persistent = Vec::new();
    for (device, want) in &contract {
        let Some(desc) = by_device.get(device) else {
            mismatches.push(format!("{device}: no plugin"));
            continue;
        };
        let mut i = match format.instantiate_clap(desc) {
            Ok(i) => i,
            Err(e) => {
                mismatches.push(format!("{device}: {e}"));
                continue;
            }
        };
        let got = i.params();
        let keys: Vec<&str> = got.iter().map(|p| p.key.as_str()).collect();
        let want_keys: Vec<&str> = want.iter().map(|p| p.key.as_str()).collect();
        if keys != want_keys {
            mismatches.push(format!("{device}: keys {keys:?} != {want_keys:?}"));
        }
        for (g, w) in got.iter().zip(want) {
            params_checked += 1;
            let close = |a: f64, b: f64, tol: f64| (a - b).abs() <= tol * b.abs().max(1.0);
            if !close(g.min, w.min, 1e-4)
                || !close(g.max, w.max, 1e-4)
                || !close(g.default, w.default, 5e-3)
            {
                mismatches.push(format!(
                    "{device}.{}: {}..{} def {} != {}..{} def {}",
                    w.key, g.min, g.max, g.default, w.min, w.max, w.default
                ));
            }
            for (n, label) in w.choices.iter().enumerate() {
                let text = i.format_param(g.id, n as f64);
                let back = i.parse_param(g.id, label);
                if &text != label || back != Some(n as f64) {
                    mismatches.push(format!(
                        "{device}.{} choice {n}: {text:?} / {back:?} != {label:?}",
                        w.key
                    ));
                }
            }
        }
        if let Some(z) = i.zonus() {
            persistent.push(z.persistent_id().to_string());
            let _ = z.factory_presets();
            let _ = z.sidechain_inputs();
        } else {
            mismatches.push(format!("{device}: not a Zonus device (no device/1)"));
        }
        errors += i.log_errors();
    }
    for m in mismatches.iter().take(20) {
        println!("    {m}");
    }
    c.check(
        mismatches.is_empty(),
        format!(
            "{params_checked} parameters on {} devices equal to DeviceContract.inc, {} mismatches",
            contract.len(),
            mismatches.len()
        ),
    );
    persistent.sort();
    persistent.dedup();
    c.check(
        persistent.len() == contract.len(),
        format!("{} distinct persistent ids", persistent.len()),
    );
    c.check(
        errors == 0,
        format!("{errors} plugin log errors while opening every device"),
    );

    println!("\n[gain: sound, a sample-accurate event, state into a second instance]");
    if let Some(desc) = by_device.get("gain") {
        let mut i = format.instantiate_clap(desc).unwrap();
        let gain = i.params().into_iter().find(|p| p.key == "gain").unwrap();
        let ports = i.audio_ports();
        let mut p = i
            .activate(&ProcessSpec {
                sample_rate: 48000.0,
                min_frames: 1,
                max_frames: 512,
            })
            .unwrap();
        let ev = Event {
            time: 256,
            kind: EventKind::ParamValue {
                id: gain.id,
                value: 0.5,
            },
        };
        let (out, _) = run_block(&mut p, &ports, &|_, _| 1.0, &[ev], 512, 0);
        let before = out[0][..256]
            .iter()
            .fold(0.0f32, |m, x| m.max((x - 1.0).abs()));
        println!(
            "    frames 0..256 off 1.0 by at most {before:e}; frame 511 = {}",
            out[0][511]
        );
        c.check(
            before < 1e-6 && (out[0][511] - 0.5).abs() < 1e-3,
            "unity until frame 256, then the new gain",
        );
        i.deactivate(p);
        i.set_param(gain.id, 2.0);
        let state = i.save_state().unwrap();
        let mut second = format.instantiate_clap(desc).unwrap();
        second.load_state(&state).unwrap();
        c.check(
            second.param_value(gain.id) == Some(2.0),
            format!(
                "the state ({} bytes) carries gain 2.0 to a second instance: {:?}",
                state.byte_len(),
                second.param_value(gain.id)
            ),
        );
    }

    println!("\n[compressor: gain reduction after a loud block]");
    if let Some(desc) = by_device.get("compressor") {
        let mut i = format.instantiate_clap(desc).unwrap();
        let ports = i.audio_ports();
        c.check(
            ports.inputs.iter().any(|p| p.sidechain),
            format!("{} inputs, a sidechain among them", ports.inputs.len()),
        );
        let mut p = i
            .activate(&ProcessSpec {
                sample_rate: 48000.0,
                min_frames: 1,
                max_frames: 512,
            })
            .unwrap();
        for b in 0..20 {
            run_block(
                &mut p,
                &ports,
                &|_, n| if (n / 24) % 2 == 0 { 0.9 } else { -0.9 },
                &[],
                512,
                b * 512,
            );
        }
        let gr = i.zonus().unwrap().gain_reduction_db();
        c.check(
            gr.is_some_and(|g| g < -1.0),
            format!("gain reduction reported: {gr:?} dB"),
        );
        i.deactivate(p);
    }

    println!("\n[fmsix: a note at frame 100 sounds after it, not before]");
    if let Some(desc) = by_device.get("fmsix") {
        let mut i = format.instantiate_clap(desc).unwrap();
        let ports = i.audio_ports();
        let mut p = i
            .activate(&ProcessSpec {
                sample_rate: 48000.0,
                min_frames: 1,
                max_frames: 512,
            })
            .unwrap();
        let on = Event {
            time: 100,
            kind: EventKind::NoteOn {
                port: 0,
                channel: 0,
                key: 60,
                velocity: 0.8,
                note_id: -1,
            },
        };
        let (out, _) = run_block(&mut p, &ports, &|_, _| 0.0, &[on], 512, 0);
        let rms = |s: &[f32]| (s.iter().map(|x| x * x).sum::<f32>() / s.len() as f32).sqrt();
        let (pre, post) = (rms(&out[0][..100]), rms(&out[0][100..]));
        c.check(
            pre < 1e-6 && post > 1e-4,
            format!("rms before {pre:e}, after {post:e}"),
        );
        i.deactivate(p);
    }

    println!("\n[presets across the library, without an instance]");
    let lib = ClapLibrary::open(&bundle).unwrap();
    let presets = presets::discover(&lib);
    let devices_with_presets: std::collections::BTreeSet<String> = presets
        .iter()
        .flat_map(|p| p.plugin_ids.iter().map(|(_, id)| id.clone()))
        .collect();
    let quiet = presets.iter().find(|p| !p.features.is_empty());
    let in_plugin = presets
        .iter()
        .filter(|p| p.location == presets::PresetLocation::Plugin)
        .count();
    for p in presets
        .iter()
        .filter(|p| p.location != presets::PresetLocation::Plugin)
    {
        println!("    user preset file: {:?} {:?}", p.name, p.location);
    }
    println!(
        "    {in_plugin} in the factory banks, {} in files",
        presets.len() - in_plugin
    );
    println!(
        "    {} presets for {} plugins; one with tags: {:?}",
        presets.len(),
        devices_with_presets.len(),
        quiet.map(|p| (&p.name, &p.features))
    );
    c.check(
        !presets.is_empty()
            && devices_with_presets
                .iter()
                .all(|id| id.starts_with(ID_PREFIX)),
        "every preset names its device's plugin id",
    );

    if let Some(corpus) = std::env::var_os("ZONUS_ORACLE_CORPUS") {
        corpus_devices(&bundle, &PathBuf::from(corpus), &mut c);
    } else {
        println!("\n(ZONUS_ORACLE_CORPUS is not set: the corpus Device boxes are not checked)");
    }

    if c.failures > 0 {
        println!("\n{} CHECK(S) FAILED", c.failures);
        return crate::fail();
    }
    println!("\nALL CHECKS PASSED");
}

/// A box's `state` as project format 4 stores it: an object of parts, each the base64 of its bytes.
fn state_of(json: &serde_json::Value) -> Option<PluginState> {
    json.as_object()?
        .iter()
        .map(|(name, part)| Some((name.as_str(), from_base64(part.as_str()?)?)))
        .collect()
}

/// Standard alphabet, padded.
fn from_base64(text: &str) -> Option<Vec<u8>> {
    let (mut out, mut bits, mut held) = (Vec::new(), 0u32, 0u32);
    for c in text.trim_end_matches('=').bytes() {
        let six = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        (bits, held) = (bits << 6 | u32::from(six), held + 6);
        if held >= 8 {
            held -= 8;
            out.push((bits >> held) as u8);
        }
    }
    Some(out)
}

/// The five corpus projects with devices: each Device box made, its state and values applied as the
/// C++ reconcile applies them, the values read back, and the device run for a few blocks.
fn corpus_devices(bundle: &std::path::Path, corpus: &std::path::Path, c: &mut Checks) {
    println!("\n[the corpus Device boxes, made through the bundle as the runtime will make them]");
    let mut factory = BundleDeviceFactory::open(bundle).expect("the bundle opens");
    let (mut boxes, mut values, mut old_states, mut off) = (0, 0, 0, Vec::new());
    for project in [
        "midi-instrument",
        "tempo-meter",
        "routing",
        "automation",
        "fx-chains",
    ] {
        let path = corpus.join(format!("{project}.zproj/project.json"));
        let json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("the project reads"))
                .unwrap();
        for b in json["graph"]["boxes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|b| b["type"] == "Device")
        {
            let props = b["props"].as_object().unwrap();
            let device_id = props.get("deviceId").and_then(|v| v.as_str()).unwrap_or("");
            boxes += 1;
            let mut i = match factory.create(&DeviceRequest::Native { device_id }) {
                Ok(i) => i,
                Err(e) => {
                    off.push(format!("{project}/{device_id}: {e}"));
                    continue;
                }
            };
            match props.get("state").map(state_of) {
                Some(Some(state)) => {
                    if let Err(e) = i.load_state(&state) {
                        off.push(format!("{project}/{device_id}: state: {e}"));
                    }
                }
                Some(None) => old_states += 1,
                None => {}
            }
            let saved: Vec<(&str, f64)> = props
                .iter()
                .filter_map(|(k, v)| Some((k.strip_prefix("param.")?, v.as_f64()?)))
                .collect();
            let applied = apply_saved_params(i.as_mut(), saved.iter().copied(), SavedValues::Plain);
            if applied != saved.len() {
                off.push(format!(
                    "{project}/{device_id}: {applied} of {} saved values have a parameter",
                    saved.len()
                ));
            }
            let params = i.params();
            for (key, want) in &saved {
                let Some(p) = params.iter().find(|p| p.key == *key) else {
                    continue;
                };
                values += 1;
                let got = i.param_value(p.id).unwrap_or(f64::NAN);
                if (got - want).abs() > 1e-4 * (p.max - p.min).abs().max(1.0) {
                    off.push(format!(
                        "{project}/{device_id}.{key}: saved {want}, holds {got}"
                    ));
                }
            }
            let ports = i.audio_ports();
            let mut proc = i
                .activate(&ProcessSpec {
                    sample_rate: 48000.0,
                    min_frames: 1,
                    max_frames: 512,
                })
                .unwrap();
            let mut finite = true;
            for block in 0..4u64 {
                let (out, _) = run_block(
                    &mut proc,
                    &ports,
                    &|ch, n| (((n * 31 + ch * 7) % 97) as f32 / 97.0 - 0.5) * 0.5,
                    &[],
                    512,
                    block * 512,
                );
                finite &= out.iter().all(|ch| ch.iter().all(|x| x.is_finite()));
            }
            if !finite {
                off.push(format!("{project}/{device_id}: non-finite output"));
            }
            i.deactivate(proc);
        }
    }
    if old_states > 0 {
        println!("    {old_states} states are of a project format before 4: not loaded");
    }
    for o in off.iter().take(20) {
        println!("    {o}");
    }
    c.check(
        off.is_empty(),
        format!(
            "{boxes} Device boxes made, {values} saved values held, all run finite; {} problems",
            off.len()
        ),
    );
}
