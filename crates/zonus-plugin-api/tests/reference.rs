//! A plug-in reference: its text form, and which of the installed plug-ins it means.

use zonus_plugin_api::*;

fn plugin(format: Format, id: &str, version: &str, path: &str) -> PluginDescriptor {
    PluginDescriptor {
        format,
        id: id.into(),
        name: "Gain".into(),
        vendor: "Example".into(),
        version: version.into(),
        features: Vec::new(),
        description: String::new(),
        path: path.into(),
    }
}

#[test]
fn every_format_s_reference_round_trips_through_text_and_resolves() {
    let known = [
        plugin(Format::Clap, "com.example.gain", "1.2.0", "/a/Gain.clap"),
        plugin(
            Format::Vst3,
            "5653544761696E7A6F6E757367616964",
            "1.2.0",
            "/a/Gain.vst3",
        ),
        plugin(Format::Au, "aufx,gain,Exmp", "1.2.0", ""),
        plugin(Format::Lv2, "urn:example:gain", "3.1", "/a/gain.lv2"),
        plugin(Format::Jsfx, "utility/gain", "", "/a/Effects/utility/gain"),
    ];
    let names: Vec<&str> = known.iter().map(|d| d.format.name()).collect();
    assert_eq!(names, ["clap", "vst3", "au", "lv2", "jsfx"]);
    for d in &known {
        let made = PluginRef::from(d);
        // What a project stores: five texts.
        let [format, id, name, vendor, version] = [
            made.format.name().to_string(),
            made.id.clone(),
            made.name.clone(),
            made.vendor.clone(),
            made.version.clone(),
        ];
        let read = PluginRef {
            format: Format::from_name(&format).unwrap(),
            id,
            name,
            vendor,
            version,
        };
        assert_eq!(read, made);
        assert_eq!(read.resolve(&known), Ok(d));
    }
}

#[test]
fn only_the_stored_names_are_formats() {
    for no in ["", "VST3", "vst", "AudioUnit", "fake", " clap"] {
        assert_eq!(Format::from_name(no), None, "{no:?}");
    }
}

#[test]
fn several_files_with_one_plugin_prefer_its_version_then_the_scan_order() {
    let known = [
        plugin(Format::Clap, "other", "2.0", "/0/Other.clap"),
        plugin(Format::Vst3, "gain", "2.0", "/1/Gain.vst3"),
        plugin(Format::Clap, "gain", "1.0", "/2/Gain.clap"),
        plugin(Format::Clap, "gain", "2.0", "/3/Gain.clap"),
        plugin(Format::Clap, "gain", "2.0", "/4/Gain.clap"),
    ];
    let path = |version: &str| {
        let r = PluginRef::from(&plugin(Format::Clap, "gain", version, ""));
        r.resolve(&known).unwrap().path.clone()
    };
    assert_eq!(path("1.0").to_str(), Some("/2/Gain.clap"));
    assert_eq!(
        path("2.0").to_str(),
        Some("/3/Gain.clap"),
        "the same version, the first of the two that have it"
    );
    assert_eq!(
        path("3.0").to_str(),
        Some("/2/Gain.clap"),
        "no such version: the first in scan order"
    );
}

#[test]
fn the_name_and_vendor_do_not_decide_which_plugin_it_is() {
    let renamed = plugin(Format::Clap, "gain", "1.0", "/Gain.clap");
    let r = PluginRef {
        name: "Old name".into(),
        vendor: "Old vendor".into(),
        ..PluginRef::from(&renamed)
    };
    assert_eq!(r.resolve(std::slice::from_ref(&renamed)), Ok(&renamed));
}

#[test]
fn a_missing_plugin_is_named_by_name_vendor_and_format() {
    let r = PluginRef::from(&plugin(Format::Vst3, "0123", "1.0", "/secret/Gain.vst3"));
    let known = [plugin(Format::Clap, "0123", "1.0", "/Gain.clap")];
    let why = r.resolve(&known).unwrap_err();
    assert_eq!(
        why,
        PluginError::NotFound("Gain by Example (vst3) is not on this machine".into())
    );
    let bare = PluginRef {
        name: String::new(),
        vendor: String::new(),
        ..r
    };
    assert_eq!(
        bare.to_string(),
        "0123 (vst3)",
        "the id when it has no name"
    );
}
