//! JSFX through ysfx: the library, the format, state, `@gfx`.
//! ysfx is built natively on macOS for now; elsewhere these tests are not compiled.

#![cfg(target_os = "macos")]

use crate::common::temp_dir;
use std::ffi::{CStr, CString};
use zonus_plugin_api::*;
use zonus_plugin_host::jsfx::*;
use zonus_ysfx_sys as y;

const GAIN: &str = "desc:Zonus test gain\nslider1:0.5<0,2,0.01>Gain\n\n@sample\nspl0 *= slider1;\nspl1 *= slider1;\n";

#[test]
fn the_library_loads_compiles_and_runs_a_script() {
    let d = temp_dir("jsfx-lib");
    let file = d.join("gain.jsfx");
    std::fs::write(&file, GAIN).unwrap();
    unsafe {
        let config = y::ysfx_config_new();
        let fx = y::ysfx_new(config);
        let path = CString::new(file.to_string_lossy().as_bytes()).unwrap();
        assert!(
            y::ysfx_load_file(fx, path.as_ptr(), 0),
            "the .jsfx source loads"
        );
        assert!(
            y::ysfx_compile(fx, 0) && y::ysfx_is_compiled(fx),
            "and compiles"
        );
        assert_eq!(
            CStr::from_ptr(y::ysfx_get_name(fx)).to_str().unwrap(),
            "Zonus test gain"
        );
        assert!(y::ysfx_slider_exists(fx, 0));
        assert_eq!(
            CStr::from_ptr(y::ysfx_slider_get_name(fx, 0))
                .to_str()
                .unwrap(),
            "Gain"
        );
        let mut range = y::ysfx_slider_range_t::default();
        assert!(y::ysfx_slider_get_range(fx, 0, &mut range));
        println!("range {}..{} def {}", range.min, range.max, range.def);
        assert_eq!((range.min, range.max, range.def), (0.0, 2.0, 0.5));
        y::ysfx_set_sample_rate(fx, 48000.0);
        y::ysfx_set_block_size(fx, 64);
        y::ysfx_init(fx);
        y::ysfx_slider_set_value(fx, 0, 0.5, false);
        let ins_l = [1.0f32; 64];
        let ins_r = [1.0f32; 64];
        let (mut out_l, mut out_r) = ([0.0f32; 64], [0.0f32; 64]);
        let ins = [ins_l.as_ptr(), ins_r.as_ptr()];
        let mut outs = [out_l.as_mut_ptr(), out_r.as_mut_ptr()];
        y::ysfx_process_float(fx, ins.as_ptr(), outs.as_mut_ptr(), 2, 2, 64);
        assert_eq!((out_l[0], out_r[63]), (0.5, 0.5), "a gain of 0.5 over ones");
        y::ysfx_slider_set_value(fx, 0, 2.0, false);
        y::ysfx_process_float(fx, ins.as_ptr(), outs.as_mut_ptr(), 2, 2, 64);
        assert_eq!(out_l[0], 2.0, "the slider moves it live");
        y::ysfx_free(fx);
        y::ysfx_config_free(config);
    }
}

fn block(p: &mut Box<dyn PluginProcessor>, frames: usize, value: f32) -> Vec<f32> {
    block_with(p, frames, value, &[])
}

/// [`block`] with events in.
fn block_with(
    p: &mut Box<dyn PluginProcessor>,
    frames: usize,
    value: f32,
    events: &[Event],
) -> Vec<f32> {
    std::thread::scope(|s| {
        s.spawn(|| {
            let (l, r) = (vec![value; frames], vec![value; frames]);
            let ins: [&[f32]; 2] = [&l, &r];
            let inputs = [PortBuffers { channels: &ins }];
            let (mut ol, mut or) = (vec![0.0f32; frames], vec![0.0f32; frames]);
            {
                let mut outs: [&mut [f32]; 2] = [&mut ol, &mut or];
                let mut outputs = [PortBuffersMut {
                    channels: &mut outs,
                }];
                let mut ev = EventList::with_capacity(4);
                for e in events {
                    ev.push(*e);
                }
                let mut out_ev = EventList::with_capacity(4);
                let t = Transport::default();
                let mut io = ProcessIo {
                    frames,
                    steady_time: 0,
                    transport: &t,
                    inputs: &inputs,
                    outputs: &mut outputs,
                    events_in: &ev,
                    events_out: &mut out_ev,
                };
                p.process(&mut io);
            }
            ol
        })
        .join()
        .unwrap()
    })
}

#[test]
fn the_format_finds_describes_and_hosts_an_extensionless_effect() {
    let d = temp_dir("jsfx-format");
    // No extension, like REAPER's own effects: the scan reads the head.
    let effect = d.join("zonus_test_gain");
    std::fs::write(&effect, "desc:Zonus format gain\nslider1:0.5<0,2,0.01>Gain\nslider2:1<0,2,1{Off,On,Loud}>Mode\n\n@sample\nspl0 *= slider1;\nspl1 *= slider1;\n").unwrap();
    std::fs::write(d.join("readme.txt"), "just a note, no desc line here\n").unwrap();
    std::fs::write(d.join("data.bin"), [1u8, 2].repeat(64)).unwrap();
    assert!(
        looks_like_jsfx(&effect),
        "an extensionless file with a desc: line is claimed"
    );
    assert!(!looks_like_jsfx(&d.join("readme.txt")) && !looks_like_jsfx(&d.join("data.bin")));
    let found = find_jsfx_files(std::slice::from_ref(&d), true);
    assert_eq!(found, vec![effect.clone()], "exactly the one effect");
    let descs = JsfxFormat::scan_file(&effect, &[]).unwrap();
    assert_eq!(descs.len(), 1);
    let desc = &descs[0];
    assert_eq!(
        (desc.name.as_str(), desc.format, desc.path.as_path()),
        ("Zonus format gain", Format::Jsfx, effect.as_path())
    );
    let mut i = JsfxFormat::new().instantiate_jsfx(desc).unwrap();
    let params = i.params();
    for p in &params {
        println!("{p:?}");
    }
    assert_eq!(params.len(), 2);
    assert_eq!(
        (params[0].name.as_str(), params[1].name.as_str()),
        ("Gain", "Mode")
    );
    assert_eq!(
        (params[0].key.as_str(), params[1].key.as_str()),
        ("slider1", "slider2"),
        "the slider number, not its name"
    );
    assert!(
        params[1].flags.stepped && params[1].max == 2.0,
        "the enum slider is discrete with 3 values"
    );
    assert_eq!(params[0].default, 0.5);
    assert_eq!(i.format_param(params[1].id, 2.0), "Loud");
    assert_eq!(i.parse_param(params[1].id, "On"), Some(1.0));
    i.set_param(params[0].id, 0.5);
    let mut p = i
        .activate(&ProcessSpec {
            sample_rate: 48000.0,
            min_frames: 1,
            max_frames: 64,
        })
        .unwrap();
    let out = block(&mut p, 64, 1.0);
    assert_eq!(out[0], 0.5, "the parameter reaches the script");
    i.deactivate(p);
    let state = i.save_state().unwrap();
    // Two sliders, each its index and value, and nothing else: no count, no path.
    let sliders = [
        [0u32.to_le_bytes().as_slice(), &0.5f64.to_le_bytes()].concat(),
        [1u32.to_le_bytes().as_slice(), &1.0f64.to_le_bytes()].concat(),
    ]
    .concat();
    let parts: Vec<(&str, &[u8])> = state.iter().collect();
    assert_eq!(parts, [("sliders", sliders.as_slice()), ("data", &[])]);
    i.set_param(params[0].id, 2.0);
    i.load_state(&state).unwrap();
    assert_eq!(i.param_value(params[0].id), Some(0.5), "and restores it");
}

#[test]
fn an_effect_is_named_by_its_place_in_its_effects_folder() {
    let d = temp_dir("jsfx-id");
    let folder = d.join("Effects");
    let effect = folder.join("utility/deep/gain");
    std::fs::create_dir_all(effect.parent().unwrap()).unwrap();
    std::fs::write(&effect, GAIN).unwrap();
    let inner = folder.join("utility");
    let id = |searched: &[&std::path::Path]| {
        let searched: Vec<std::path::PathBuf> = searched.iter().map(|p| p.to_path_buf()).collect();
        effect_id(&effect, &searched)
    };
    assert_eq!(id(&[&folder]), "utility/deep/gain");
    assert_eq!(id(&[&inner, &folder]), "utility/deep/gain", "the outermost");
    assert_eq!(id(&[&d.join("Eff"), &inner]), "deep/gain");
    assert_eq!(id(&[&effect]), "gain", "a file given by itself");
    assert_eq!(id(&[]), "gain");

    let found: Vec<PluginDescriptor> = JsfxFormat::new()
        .scan(std::slice::from_ref(&folder))
        .into_iter()
        .map(|d| d.unwrap())
        .collect();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, "utility/deep/gain");
    assert_eq!(found[0].path, effect, "loaded from its real file");
    let i = JsfxFormat::new().instantiate_jsfx(&found[0]).unwrap();
    assert_eq!(i.descriptor(), &found[0]);
}

/// Keeps a slider and, through `@serialize`, a number the script counts itself.
const COUNTER: &str = "desc:Zonus counter\nslider1:0.5<0,2,0.01>Gain\n\n@init\ncount = 7;\n\n@serialize\nfile_var(0, count);\n\n@sample\ncount += 1;\nspl0 = count;\nspl1 = slider1;\n";

#[test]
fn a_state_holds_no_path_and_loads_in_a_copy_in_another_folder() {
    let spec = ProcessSpec {
        sample_rate: 48000.0,
        min_frames: 1,
        max_frames: 64,
    };
    let make = |folder: &str| {
        let d = temp_dir(folder);
        std::fs::write(d.join("counter"), COUNTER).unwrap();
        let desc = JsfxFormat::scan_file(&d.join("counter"), std::slice::from_ref(&d))
            .unwrap()
            .remove(0);
        assert_eq!(desc.id, "counter", "the same reference in every folder");
        JsfxFormat::new().instantiate_jsfx(&desc).unwrap()
    };
    let mut a = make("jsfx-state-one");
    let gain = a.params()[0].id;
    a.set_param(gain, 1.5);
    let mut p = a.activate(&spec).unwrap();
    let out = block(&mut p, 64, 0.0);
    assert_eq!(out[63], 71.0, "7 and 64 samples counted");
    a.deactivate(p);
    let state = a.save_state().unwrap();
    println!("{state:?}");
    assert_eq!(
        state.get("data"),
        Some(71.0f32.to_le_bytes().as_slice()),
        "what @serialize wrote"
    );
    for (name, bytes) in state.iter() {
        let text = String::from_utf8_lossy(bytes);
        assert!(
            !text.contains("jsfx-state") && !text.contains("counter"),
            "{name}"
        );
    }

    let mut b = make("jsfx-state-two");
    b.load_state(&state.clone().with("later", "unknown"))
        .unwrap();
    assert_eq!(b.param_value(gain), Some(1.5));
    assert_eq!(b.save_state().unwrap(), state);

    let sliders = state.get("sliders").unwrap();
    let data = state.get("data").unwrap();
    let with = |sliders: &[u8]| {
        PluginState::new()
            .with("sliders", sliders)
            .with("data", data)
    };
    let past_the_last = [
        y::ysfx_max_sliders.to_le_bytes().as_slice(),
        &1.0f64.to_le_bytes(),
    ]
    .concat();
    crate::common::refuses(
        &mut b,
        &[
            ("no parts", PluginState::new()),
            ("no sliders", PluginState::new().with("data", data)),
            ("no data", PluginState::new().with("sliders", sliders)),
            ("half a slider", with(&sliders[..11])),
            ("a byte too many", with(&[sliders, &[0]].concat())),
            ("a slider no effect has", with(&past_the_last)),
            ("more sliders than there are", with(&[0; 12 * 257])),
        ],
    );
    assert_eq!(b.save_state().unwrap(), state, "the script's memory too");
}

fn compiled(name: &str, src: &str) -> JsfxInstance {
    let d = temp_dir(name);
    let f = d.join(name);
    std::fs::write(&f, src).unwrap();
    let desc = JsfxFormat::scan_file(&f, &[]).unwrap().remove(0);
    JsfxFormat::new().instantiate_jsfx(&desc).unwrap()
}

#[test]
fn an_effect_with_gfx_draws_itself_and_one_without_does_not() {
    let mut fx = compiled(
        "drawn",
        "desc:Draws itself\nslider1:0.5<0,1,0.01>Amount\n\n@gfx 420 240\ngfx_r=1; gfx_g=0; gfx_b=0;\ngfx_rect(0,0,100,100);\n",
    );
    assert!(fx.has_gfx());
    assert_eq!(fx.gfx_size(), (420, 240), "the size it asked for");
    let p = fx
        .activate(&ProcessSpec {
            sample_rate: 48000.0,
            min_frames: 1,
            max_frames: 64,
        })
        .unwrap();
    let (w, h) = (200u32, 120u32);
    let mut px = vec![0u8; (w * h * 4) as usize];
    assert!(
        fx.gfx_render(&mut px, w, h, (w * 4) as usize, 1.0),
        "it drew a frame"
    );
    println!("origin BGRA {:?}", &px[..4]);
    assert!(
        px[2] > 200 && px[0] < 60,
        "the red rectangle at the origin, BGRA"
    );
    let far = ((h - 1) * w * 4 + (w - 1) * 4) as usize;
    assert!(px[far + 2] < 60, "only where it drew");
    fx.deactivate(p);
    let plain = compiled(
        "plain",
        "desc:No face\nslider1:0.5<0,1,0.01>Amount\n\n@sample\nspl0 *= slider1;\n",
    );
    assert!(!plain.has_gfx(), "no @gfx: the generic slider view");
}

#[test]
fn the_mouse_reaches_the_script_in_ysfx_s_own_terms() {
    let mut fx = compiled(
        "mouse_probe",
        "desc:Mouse probe\n\n@gfx 64 64\ngfx_a = 1;\ngfx_r = (mouse_cap & 1) ? 1 : 0;\ngfx_g = (mouse_cap & 2) ? 1 : 0;\ngfx_b = (mouse_cap & 8) ? 1 : 0;\ngfx_rect(16, 16, 8, 8);\ngfx_r = 1; gfx_g = 1; gfx_b = 1;\ngfx_rect(mouse_x, mouse_y, 4, 4);\n",
    );
    let p = fx
        .activate(&ProcessSpec {
            sample_rate: 48000.0,
            min_frames: 1,
            max_frames: 64,
        })
        .unwrap();
    let (w, h) = (64u32, 64u32);
    let mut px = vec![0u8; (w * h * 4) as usize];
    let at = |px: &[u8], x: u32, y: u32| {
        let i = ((y * w + x) * 4) as usize;
        (px[i + 2], px[i + 1], px[i]) // r, g, b
    };
    let frame =
        |fx: &mut JsfxInstance, px: &mut Vec<u8>, mouse: zonus_plugin_api::view::ViewMouse| {
            fx.gfx_mouse(mouse);
            fx.gfx_render(px, w, h, (w * 4) as usize, 1.0);
        };
    frame(
        &mut fx,
        &mut px,
        zonus_plugin_api::view::ViewMouse {
            buttons: zonus_plugin_api::view::ViewMouse::LEFT,
            ..Default::default()
        },
    );
    let c = at(&px, 18, 18);
    assert!(c.0 > 200 && c.1 < 60, "left is mouse_cap bit 1: {c:?}");
    frame(
        &mut fx,
        &mut px,
        zonus_plugin_api::view::ViewMouse {
            buttons: zonus_plugin_api::view::ViewMouse::RIGHT,
            ..Default::default()
        },
    );
    let c = at(&px, 18, 18);
    assert!(c.1 > 200 && c.0 < 60, "right is bit 2: {c:?}");
    // JoepVanlier's fork adds the modifier bits only while a button is down (`ysfx.cpp`, "if
    // (mouse_cap)"), where the original ysfx the C++ test ran on added them alone: shift with the
    // left button, then, red and blue.
    frame(
        &mut fx,
        &mut px,
        zonus_plugin_api::view::ViewMouse {
            buttons: zonus_plugin_api::view::ViewMouse::LEFT,
            modifiers: zonus_plugin_api::zonus::keys::MOD_SHIFT,
            ..Default::default()
        },
    );
    let c = at(&px, 18, 18);
    assert!(
        c.0 > 200 && c.2 > 200 && c.1 < 60,
        "shift is bit 8, a modifier of its own: {c:?}"
    );
    frame(
        &mut fx,
        &mut px,
        zonus_plugin_api::view::ViewMouse {
            x: 40,
            y: 40,
            ..Default::default()
        },
    );
    let c = at(&px, 41, 41);
    assert!(
        c.0 > 200 && c.1 > 200 && c.2 > 200,
        "the position reaches the script: {c:?}"
    );
    fx.deactivate(p);
}

/// A script that computes its gain in `@slider`, as the oracle's does: a slider the host moves
/// (before activation, and by an event in a block) must run `@slider`, as the original ysfx the
/// C++ app links always did. The fork's `notify = false` would leave the gain where `@init` left
/// it (0 here): the oracle's hosted-jsfx render came out silent.
#[test]
fn a_host_moved_slider_runs_the_slider_section() {
    const DB: &str = "desc:Slider section gain\nslider1:0<-24,24,0.1>Gain (dB)\n@slider\ng=10^(slider1/20);\n@sample\nspl0*=g;\nspl1*=g;\n";
    let mut i = compiled("jsfx-slider-section", DB);
    i.set_param(ParamId(0), -6.0);
    let mut p = i
        .activate(&ProcessSpec {
            sample_rate: 48000.0,
            min_frames: 1,
            max_frames: 64,
        })
        .unwrap();
    let ev = Event {
        time: 0,
        kind: EventKind::ParamValue {
            id: ParamId(0),
            value: -6.0,
        },
    };
    let out = block_with(&mut p, 64, 1.0, &[ev]);
    let want = 10f32.powf(-6.0 / 20.0);
    assert!((out[0] - want).abs() < 1e-5, "got {}, want {want}", out[0]);
    let up = Event {
        time: 0,
        kind: EventKind::ParamValue {
            id: ParamId(0),
            value: 6.0,
        },
    };
    let out = block_with(&mut p, 64, 1.0, &[up]);
    let want = 10f32.powf(6.0 / 20.0);
    assert!((out[0] - want).abs() < 1e-5, "got {}, want {want}", out[0]);
    i.deactivate(p);
}

/// A slider with a fractional step (0.1 dB) is not `stepped` (that means whole numbers, as CLAP
/// has it, and the engine rounds stepped automation to them); the host snaps to the slider's
/// step itself, for block events as for `set_param`, as the C++ app's `denormalise` did.
#[test]
fn a_fractional_step_snaps_in_the_host_and_is_not_whole_numbers() {
    const DB: &str = "desc:Stepped gain\nslider1:0<-24,24,0.1>Gain (dB)\nslider2:1<0,4,1>Count\n@slider\ng=10^(slider1/20);\n@sample\nspl0*=g;\nspl1*=g;\n";
    let mut i = compiled("jsfx-fraction-step", DB);
    let params = i.params();
    assert!(!params[0].flags.stepped, "0.1 steps are not whole numbers");
    assert!(params[1].flags.stepped, "a step of 1 is");
    let mut p = i
        .activate(&ProcessSpec {
            sample_rate: 48000.0,
            min_frames: 1,
            max_frames: 64,
        })
        .unwrap();
    let ev = Event {
        time: 0,
        kind: EventKind::ParamValue {
            id: ParamId(0),
            value: -5.94,
        },
    };
    let out = block_with(&mut p, 64, 1.0, &[ev]);
    let want = 10f32.powf(-5.9 / 20.0);
    assert!(
        (out[0] - want).abs() < 1e-5,
        "snapped to -5.9: got {}, want {want}",
        out[0]
    );
    i.deactivate(p);
    assert!((i.param_value(ParamId(0)).unwrap() + 5.9).abs() < 1e-9);
}

/// Effects compiled on several threads at once (the app's scan, a project opening, a test run):
/// EEL2 registers its functions in one global table as a script loads, which ysfx does not lock,
/// so the host does. Without the lock this crashed in `NSEEL_addfunctionex2` within a few rounds.
#[test]
fn effects_compile_on_several_threads_at_once() {
    let d = temp_dir("jsfx-threads");
    let file = d.join("gain.jsfx");
    std::fs::write(&file, GAIN).unwrap();
    for _ in 0..20 {
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    let desc = JsfxFormat::scan_file(&file, &[]).unwrap().remove(0);
                    JsfxFormat::new().instantiate_jsfx(&desc).unwrap();
                });
            }
        });
    }
}

/// What the app reaches: `@gfx` through `PluginInstance::software_view`, its size, a frame, the
/// mouse and the keys (the app's own key codes, `zonus::ForwardedKey`, as CLAP key-forward
/// sends them; the host gives ysfx its own). An effect without `@gfx` offers no view.
#[test]
fn gfx_is_a_software_view_with_mouse_and_keys() {
    use zonus_plugin_api::view::ViewMouse;
    use zonus_plugin_api::zonus::{ForwardedKey, keys};
    const KEYS: &str = "desc:Keys\nslider1:0<0,1,1>X\n@gfx 64 48\nc = gfx_getchar();\nc == 'a' ? last = 1;\nc == 27 ? last = 2;\nmouse_cap & 1 ? last = 3;\ngfx_r = last == 1; gfx_g = last == 2; gfx_b = last == 3; gfx_a = 1;\ngfx_rect(0, 0, 8, 8);\n";
    let mut plain = compiled("jsfx-view-none", GAIN);
    assert!(
        (&mut plain as &mut dyn PluginInstance)
            .software_view()
            .is_none(),
        "no @gfx, no view"
    );
    let mut fx = compiled("jsfx-view-keys", KEYS);
    let inst: &mut dyn PluginInstance = &mut fx;
    // A device's view runs while it is active (`@init` has run), as in the app.
    let p = inst
        .activate(&ProcessSpec {
            sample_rate: 48000.0,
            min_frames: 1,
            max_frames: 64,
        })
        .unwrap();
    let view = inst
        .software_view()
        .expect("an effect with @gfx offers a view");
    assert_eq!(view.size(), (64, 48));
    let (w, h) = (64u32, 48u32);
    let mut px = vec![0u8; (w * h * 4) as usize];
    let mut first = |view: &mut dyn zonus_plugin_api::view::SoftwareView| {
        assert!(view.render(&mut px, w, h, w as usize * 4, 1.0));
        [px[0], px[1], px[2]] // B, G, R
    };
    let press = |view: &mut dyn zonus_plugin_api::view::SoftwareView, key: u32, text: u32| {
        let k = ForwardedKey {
            key,
            modifiers: 0,
            text,
        };
        view.key(k, true);
        view.key(k, false);
    };
    assert_eq!(first(view), [0, 0, 0], "nothing yet");
    press(view, 'A' as u32, 'a' as u32);
    assert_eq!(first(view), [0, 0, 255], "the script read 'a': red");
    press(view, keys::ESCAPE, 0);
    assert_eq!(first(view), [0, 255, 0], "Escape reached it as 27: green");
    view.mouse(ViewMouse {
        x: 3,
        y: 3,
        buttons: ViewMouse::LEFT,
        ..Default::default()
    });
    assert_eq!(first(view), [255, 0, 0], "the left button: blue");
    inst.deactivate(p);
}
