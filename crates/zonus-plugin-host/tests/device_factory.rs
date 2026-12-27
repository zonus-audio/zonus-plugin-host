//! The bundle as the runtime's device factory: a Device box's native id or hosted reference
//! becomes an instance, here against the test plugin (its ids stand in for the bundle's prefix).

use crate::common::*;
use zonus_plugin_api::devices::*;
use zonus_plugin_api::*;
use zonus_plugin_host::clap::ClapFormat;
use zonus_plugin_host::devices::BundleDeviceFactory;
use zonus_plugin_host::vst3::Vst3Format;

#[test]
fn a_native_id_becomes_the_bundle_plugin_of_that_id() {
    let file = installed_copy(&temp_dir("factory-native"), "Zonus Tests");
    let mut f = BundleDeviceFactory::open(&file)
        .unwrap()
        .with_id_prefix("org.zonus.test.");
    let mut gain = f
        .create(&DeviceRequest::Native { device_id: "gain" })
        .unwrap();
    assert_eq!(gain.descriptor().name, "Test Gain");
    assert_eq!(
        f.device_ids(),
        vec!["device", "gain", "notes"],
        "every device the bundle offers"
    );
    let applied = apply_saved_params(gain.as_mut(), [("10", 0.5)], SavedValues::Plain);
    assert_eq!((applied, gain.param_value(ParamId(10))), (1, Some(0.5)));
    let why = f
        .create(&DeviceRequest::Native {
            device_id: "nosuch",
        })
        .err()
        .unwrap();
    println!("{why}");
    assert!(matches!(why, PluginError::NotFound(_)));
}

#[test]
fn the_default_prefix_is_the_bundle_s() {
    assert_eq!(
        zonus_plugin_host::devices::DEVICE_ID_PREFIX,
        "eu.zonus.devices."
    );
    let file = installed_copy(&temp_dir("factory-prefix"), "Zonus Tests");
    let mut f = BundleDeviceFactory::open(&file).unwrap();
    assert!(
        f.device_ids().is_empty(),
        "the test plugin's ids carry another prefix"
    );
    assert!(
        f.create(&DeviceRequest::Native { device_id: "gain" })
            .is_err()
    );
}

#[test]
fn a_hosted_reference_opens_that_plugin_and_an_unknown_one_is_missing() {
    let dir = temp_dir("factory-hosted");
    let clap = installed_copy(&dir, "Zonus Tests");
    let vst3 = installed_vst3(&dir, "Zonus VST3 Test");
    let mut known = ClapFormat::scan_file(&clap).unwrap();
    known.extend(Vst3Format::scan_file(&vst3).unwrap());
    let mut f = BundleDeviceFactory::open(&clap)
        .unwrap()
        .with_known_plugins(known.clone());
    for d in &known {
        let made = f
            .create(&DeviceRequest::Hosted { plugin: &d.into() })
            .unwrap();
        assert_eq!(
            (made.descriptor().format, made.descriptor().id.as_str()),
            (d.format, d.id.as_str())
        );
    }
    let gain = known.iter().find(|d| d.id == "org.zonus.test.gain");
    let gain = PluginRef::from(gain.unwrap());
    let mut hosted = f.create(&DeviceRequest::Hosted { plugin: &gain }).unwrap();
    apply_saved_params(hosted.as_mut(), [("10", 0.25)], SavedValues::Normalised);
    assert_eq!(
        hosted.param_value(ParamId(10)),
        Some(0.5),
        "a hosted plug-in's values are normalised"
    );
    // The same id in another format is another plug-in.
    let gone = PluginRef {
        format: Format::Vst3,
        ..gain
    };
    let why = f
        .create(&DeviceRequest::Hosted { plugin: &gone })
        .err()
        .unwrap();
    println!("{why}");
    assert_eq!(
        why,
        PluginError::NotFound("Test Gain by Zonus tests (vst3) is not on this machine".into())
    );
}

#[test]
fn of_two_files_with_one_plugin_the_same_version_is_opened_else_the_first() {
    let dir = temp_dir("factory-versions");
    let files = [installed_copy(&dir, "A"), installed_copy(&dir, "B")];
    let known: Vec<PluginDescriptor> = files
        .iter()
        .zip(["1.0", "2.0"])
        .map(|(file, version)| {
            let mut d = ClapFormat::scan_file(file).unwrap().remove(0);
            d.version = version.into();
            d
        })
        .collect();
    let mut f = BundleDeviceFactory::open(&files[0])
        .unwrap()
        .with_known_plugins(known.clone());
    for (version, file) in [("1.0", 0), ("2.0", 1), ("3.0", 0)] {
        let plugin = PluginRef {
            version: version.into(),
            ..PluginRef::from(&known[0])
        };
        let made = f
            .create(&DeviceRequest::Hosted { plugin: &plugin })
            .unwrap();
        assert_eq!(made.descriptor().path, files[file], "version {version}");
    }
}

#[test]
fn the_bundle_is_found_from_the_environment_first() {
    let file = installed_copy(&temp_dir("factory-find"), "Zonus Tests");
    let exe_dir = temp_dir("factory-find-exe");
    // Only this test touches the variable.
    unsafe { std::env::set_var("ZONUS_DEVICES_CLAP", &file) };
    let found = zonus_plugin_host::devices::find_bundle(&exe_dir);
    unsafe { std::env::remove_var("ZONUS_DEVICES_CLAP") };
    assert_eq!(found.as_deref(), Some(file.as_path()));
    std::fs::create_dir_all(exe_dir.join("ZonusDevices.clap")).unwrap();
    assert_eq!(
        zonus_plugin_host::devices::find_bundle(&exe_dir),
        Some(exe_dir.join("ZonusDevices.clap")),
        "beside the binary"
    );
}

#[test]
fn a_tool_s_in_process_scan_lets_every_format_s_reference_resolve() {
    // What the oracle does: no scanner child, the known plug-ins read in this process from the
    // folders it names (plus the Audio Unit registry), every format's reference resolved.
    use zonus_plugin_host::formats::scan_in_process;
    let dir = temp_dir("factory-in-process");
    let clap = installed_copy(&dir, "Zonus Tests");
    installed_vst3(&dir, "Zonus VST3 Test");
    installed_lv2(&dir, "zonus-test");
    std::fs::create_dir_all(dir.join("effects")).unwrap();
    std::fs::write(
        dir.join("effects/oracle-gain"),
        "desc:Oracle gain\nslider1:0<-24,24,0.1>Gain\n@sample\nspl0*=1;\n",
    )
    .unwrap();
    let known = scan_in_process(std::slice::from_ref(&dir));
    let formats: Vec<Format> = known.iter().map(|d| d.format).collect();
    println!("{formats:?}");
    for f in [Format::Clap, Format::Vst3, Format::Lv2, Format::Jsfx] {
        assert!(formats.contains(&f), "{f:?} among {formats:?}");
    }
    if cfg!(target_os = "macos") {
        assert!(formats.contains(&Format::Au), "the registry's Audio Units");
    }
    let mut f = BundleDeviceFactory::open(&clap)
        .unwrap()
        .with_known_plugins(known.clone());
    let jsfx = known.iter().find(|d| d.format == Format::Jsfx).unwrap();
    assert_eq!(jsfx.id, "effects/oracle-gain");
    let picks: Vec<&PluginDescriptor> = [Format::Clap, Format::Vst3, Format::Lv2, Format::Jsfx]
        .iter()
        .filter_map(|want| known.iter().find(|d| d.format == *want))
        .chain(
            known
                .iter()
                .find(|d| d.format == Format::Au && d.name.contains("AUDelay")),
        )
        .collect();
    for d in picks {
        // As a project stores it and reads it again.
        let plugin = PluginRef {
            format: Format::from_name(d.format.name()).unwrap(),
            ..PluginRef::from(d)
        };
        let made = f.create(&DeviceRequest::Hosted { plugin: &plugin });
        let made = made.unwrap_or_else(|e| panic!("{plugin}: {e}"));
        assert_eq!(made.descriptor().id, d.id, "{plugin}");
        println!("{plugin}: {}", d.id);
    }
}
