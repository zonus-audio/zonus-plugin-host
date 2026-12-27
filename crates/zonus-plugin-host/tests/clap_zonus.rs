//! The Zonus CLAP extensions, from the host's side: `ZonusDevice` over the test device.

use crate::common::*;
use std::cell::RefCell;
use std::rc::Rc;
use zonus_plugin_api::zonus::*;
use zonus_plugin_api::*;
use zonus_plugin_host::clap::*;

fn device(test: &str, theme: Option<HostTheme>) -> (ClapInstance, Probe, std::path::PathBuf) {
    let file = installed_copy(&temp_dir(test), "Zonus Tests");
    let probe = Probe::open(&file);
    let desc = ClapFormat::scan_file(&file)
        .unwrap()
        .into_iter()
        .find(|d| d.id == "org.zonus.test.device")
        .unwrap();
    let format = theme.map_or_else(ClapFormat::new, ClapFormat::with_theme);
    (format.instantiate_clap(&desc).unwrap(), probe, file)
}

fn clean(probe: &Probe, i: &ClapInstance) {
    let v = probe.counter("thread_violations");
    println!("thread violations: {v}, log errors: {}", i.log_errors());
    assert_eq!((v, i.log_errors()), (0, 0));
}

#[test]
fn only_a_zonus_device_answers_and_its_parameters_carry_stable_keys() {
    let (mut i, probe, file) = device("keys", None);
    let keys: Vec<String> = i.params().into_iter().map(|p| p.key).collect();
    println!("{keys:?}");
    assert_eq!(
        keys,
        vec!["gain", "mode", "peak"],
        "the keys of param-keys, not the numeric ids"
    );
    assert_eq!(i.zonus().unwrap().persistent_id(), "zonus.test-device");
    let desc = ClapFormat::scan_file(&file)
        .unwrap()
        .into_iter()
        .find(|d| d.id == "org.zonus.test.gain")
        .unwrap();
    let mut plain = ClapFormat::new().instantiate_clap(&desc).unwrap();
    assert!(
        plain.zonus().is_none(),
        "a plugin without device/1 is not a Zonus device: a normal answer"
    );
    clean(&probe, &i);
}

#[test]
fn presets_tags_and_user_presets() {
    let (mut i, probe, _) = device("presets", None);
    let z = i.zonus().unwrap();
    let factory = z.factory_presets();
    for p in &factory {
        println!("{p:?}");
    }
    assert_eq!(
        factory,
        vec![
            Preset {
                name: "Unity".into(),
                description: None,
                tags: vec![],
                values: vec![("gain".into(), 1.0)]
            },
            Preset {
                name: "Quiet".into(),
                description: Some("Half the level.".into()),
                tags: vec!["quiet".into()],
                values: vec![("gain".into(), 0.5), ("mode".into(), 0.0)],
            },
        ]
    );
    assert!(z.user_presets().is_empty());
    assert!(z.save_user_preset("Mine"));
    let user = z.user_presets();
    println!("{user:?}");
    assert_eq!(user.len(), 1);
    assert_eq!(
        (user[0].name.as_str(), user[0].values.len()),
        ("Mine", 2),
        "a user preset is a full snapshot"
    );
    assert!(z.delete_user_preset("Mine") && !z.delete_user_preset("Mine"));
    let vocabulary = z.tag_vocabulary();
    println!("{vocabulary:?}");
    assert_eq!(vocabulary.len(), 2);
    assert_eq!(vocabulary[0].id, "source");
    assert_eq!(
        vocabulary[0].tags,
        vec![
            ("guitar".into(), "Guitar".into()),
            ("vocal".into(), "Vocal".into())
        ]
    );
    clean(&probe, &i);
}

#[test]
fn the_library_answers_the_vocabulary_without_an_instance() {
    let file = installed_copy(&temp_dir("library-vocabulary"), "Zonus Tests");
    let library = ClapLibrary::open(&file).unwrap();
    let from_library = library.tag_vocabulary();
    println!("{from_library:?}");
    assert_eq!(from_library.len(), 2);
    assert_eq!(
        (from_library[0].id.as_str(), from_library[1].id.as_str()),
        ("source", "character")
    );
    assert_eq!(
        from_library[0].tags,
        vec![
            ("guitar".into(), "Guitar".into()),
            ("vocal".into(), "Vocal".into())
        ]
    );
    // The same groups an instance reports: the instance only reads the library's factory.
    let desc = ClapFormat::scan_file(&file)
        .unwrap()
        .into_iter()
        .find(|d| d.id == "org.zonus.test.device")
        .unwrap();
    let mut instance = ClapFormat::new().instantiate_clap(&desc).unwrap();
    let from_instance = instance.zonus().unwrap().tag_vocabulary();
    println!("{from_library:?} == {from_instance:?}");
    assert_eq!(from_library, from_instance);
}

#[test]
fn gain_reduction_sidechain_and_mini_view() {
    let (mut i, probe, _) = device("meters", None);
    assert_eq!(i.zonus().unwrap().gain_reduction_db(), Some(-2.5));
    let off = i.zonus().unwrap().sidechain_inputs();
    i.set_param(ParamId(20), 1.0);
    let on = i.zonus().unwrap().sidechain_inputs();
    println!("{off:?} -> {on:?}");
    assert_eq!(
        off,
        vec![SidechainInput {
            name: "Sidechain".into(),
            in_use: false
        }]
    );
    assert!(on[0].in_use, "the device says when it listens");

    let z = i.zonus().unwrap();
    assert!(z.has_mini_view() && !z.mini_view_is_live());
    let (w, h, stride) = (8u32, 4u32, 40usize);
    let mut pixels = vec![0u8; h as usize * stride];
    assert!(z.render_mini_view(&mut pixels, w, h, stride, 0xFF00_0000));
    println!(
        "first pixel {:?}, end of row {:?}",
        &pixels[..4],
        &pixels[32..40]
    );
    assert_eq!(
        &pixels[..4],
        &[0x10, 100, 0x30, 0xFF],
        "B, G, R, A: gain 1.0 is G = 100"
    );
    assert_eq!(
        &pixels[32..40],
        &[0; 8],
        "the stride's padding is left alone"
    );
    assert!(
        !z.render_mini_view(&mut pixels[..10], w, h, stride, 0),
        "a buffer too small is refused, not written past"
    );
    assert_eq!(z.mini_view_handle_at(100, 50, 50, 25), Some(0));
    assert_eq!(z.mini_view_handle_at(100, 50, 0, 0), None);
    assert_eq!(
        z.mini_view_drag_to(0, 100, 50, 25, 25),
        vec![("gain".to_string(), 0.5)]
    );
    assert!(z.mini_view_drag_to(7, 100, 50, 25, 25).is_empty());
    clean(&probe, &i);
}

#[test]
fn keys_the_editor_does_not_use_come_back_to_the_host() {
    let (mut i, probe, _) = device("keys-fwd", None);
    let got: Rc<RefCell<Vec<ForwardedKey>>> = Rc::default();
    let sink = got.clone();
    assert!(
        !probe.forward_key(keys::SPACE, 0, 0x20),
        "nothing installed: the host did not use it"
    );
    i.zonus().unwrap().set_key_forwarder(Box::new(move |k| {
        sink.borrow_mut().push(k);
        k.key == keys::SPACE
    }));
    assert!(
        probe.forward_key(keys::SPACE, 0, 0x20),
        "the host used the space bar"
    );
    assert!(!probe.forward_key('S' as u32, keys::MOD_META | keys::MOD_SHIFT, 0));
    println!("{:?}", got.borrow());
    assert_eq!(
        *got.borrow(),
        vec![
            ForwardedKey {
                key: keys::SPACE,
                modifiers: 0,
                text: 0x20
            },
            ForwardedKey {
                key: 'S' as u32,
                modifiers: 0b1001,
                text: 0
            },
        ]
    );
    clean(&probe, &i);
}

#[test]
fn the_api_key_codes_are_the_extension_s() {
    use zonus_clap_ext as x;
    assert_eq!(
        [
            keys::MOD_SHIFT,
            keys::MOD_CTRL,
            keys::MOD_ALT,
            keys::MOD_META
        ],
        [
            x::CLAP_ZONUS_KEY_MOD_SHIFT,
            x::CLAP_ZONUS_KEY_MOD_CTRL,
            x::CLAP_ZONUS_KEY_MOD_ALT,
            x::CLAP_ZONUS_KEY_MOD_META
        ]
    );
    let pairs = [
        (keys::NAMED, x::CLAP_ZONUS_KEY_NAMED),
        (keys::SPACE, x::CLAP_ZONUS_KEY_SPACE),
        (keys::REWIND, x::CLAP_ZONUS_KEY_REWIND),
        (keys::F1, x::CLAP_ZONUS_KEY_F1),
        (keys::NUMPAD_0, x::CLAP_ZONUS_KEY_NUMPAD_0),
        (keys::NUMPAD_ADD, x::CLAP_ZONUS_KEY_NUMPAD_ADD),
        (keys::NUMPAD_DELETE, x::CLAP_ZONUS_KEY_NUMPAD_DELETE),
    ];
    for (api, ext) in pairs {
        assert_eq!(api, ext, "{api:#x}");
    }
}

#[test]
fn the_device_follows_the_host_theme() {
    let theme = HostTheme::new(r##"{"schema":1,"background":"#101010"}"##);
    let (mut i, probe, _) = device("theme", Some(theme.clone()));
    let read_at_init = probe
        .journal()
        .into_iter()
        .find(|l| l.starts_with("theme "))
        .unwrap();
    println!("{read_at_init}");
    assert_eq!(
        read_at_init,
        r##"theme 1 {"schema":1,"background":"#101010"}"##
    );
    theme.set(r##"{"schema":1,"background":"#f0f0f0"}"##);
    probe.clear_journal();
    i.zonus().unwrap().theme_changed();
    assert_eq!(probe.counter("theme_changed"), 1);
    assert_eq!(
        probe.journal(),
        vec![r##"theme 2 {"schema":1,"background":"#f0f0f0"}"##.to_string()]
    );
    clean(&probe, &i);

    // Without a theme the host does not offer the extension, and the device keeps its own.
    let (_, probe, _) = device("no-theme", None);
    assert!(!probe.journal().iter().any(|l| l.starts_with("theme ")));
}

#[test]
fn presets_are_listed_across_the_library_without_an_instance() {
    let file = installed_copy(&temp_dir("discovery"), "Zonus Tests");
    let probe = Probe::open(&file);
    let created = probe.counter("created");
    let lib = ClapLibrary::open(&file).unwrap();
    let found = presets::discover(&lib);
    for p in &found {
        println!("{p:?}");
    }
    assert_eq!(
        probe.counter("created"),
        created,
        "no plugin was created to list them"
    );
    assert_eq!(found.len(), 2);
    assert_eq!(found[1].name, "Quiet");
    assert_eq!(found[1].load_key.as_deref(), Some("Quiet"));
    assert_eq!(found[1].location, presets::PresetLocation::Plugin);
    assert_eq!(
        found[1].plugin_ids,
        vec![("clap".to_string(), "org.zonus.test.device".to_string())]
    );
    assert_eq!(found[1].description.as_deref(), Some("Half the level."));
    assert_eq!(found[1].features, vec!["quiet".to_string()]);
    assert_eq!(found[0].description, None);
    assert_eq!(found[0].provider, "org.zonus.test.presets");
}
