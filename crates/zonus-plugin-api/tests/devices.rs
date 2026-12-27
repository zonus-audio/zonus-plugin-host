//! A Device box becomes a plugin instance: the request a runtime makes, and the saved parameter
//! values applied the way the C++ app applies them.

use zonus_plugin_api::devices::*;
use zonus_plugin_api::fake::{FakeGain, GAIN, GAIN_KEY};
use zonus_plugin_api::*;

struct OnlyGain;

impl DeviceFactory for OnlyGain {
    fn create(&mut self, request: &DeviceRequest<'_>) -> PluginResult<Box<dyn PluginInstance>> {
        match request {
            DeviceRequest::Native { device_id: "gain" } => Ok(Box::new(FakeGain::new())),
            other => Err(PluginError::NotFound(format!("{other:?}"))),
        }
    }
}

#[test]
fn a_factory_answers_a_request_or_says_what_it_does_not_have() {
    let mut f = OnlyGain;
    assert!(
        f.create(&DeviceRequest::Native { device_id: "gain" })
            .is_ok()
    );
    let plugin = PluginRef {
        format: Format::Clap,
        id: "a.b".into(),
        name: "Thing".into(),
        vendor: String::new(),
        version: "1.0".into(),
    };
    let missing = f
        .create(&DeviceRequest::Hosted { plugin: &plugin })
        .err()
        .unwrap();
    println!("{missing}");
    assert!(matches!(missing, PluginError::NotFound(_)));
}

#[test]
fn a_native_box_stores_plain_values() {
    let mut g = FakeGain::new();
    let applied = apply_saved_params(
        &mut g,
        [(GAIN_KEY, 1.5), ("nosuch", 3.0)],
        SavedValues::Plain,
    );
    println!("applied {applied}, gain {:?}", g.param_value(GAIN));
    assert_eq!(applied, 1, "an unknown key is skipped, as C++ skips it");
    assert_eq!(g.param_value(GAIN), Some(1.5));
}

#[test]
fn a_hosted_box_stores_normalised_values_clamped_to_the_range() {
    let mut g = FakeGain::new(); // gain 0..2
    apply_saved_params(&mut g, [(GAIN_KEY, 0.25)], SavedValues::Normalised);
    assert_eq!(g.param_value(GAIN), Some(0.5));
    apply_saved_params(&mut g, [(GAIN_KEY, 7.0)], SavedValues::Normalised);
    assert_eq!(
        g.param_value(GAIN),
        Some(2.0),
        "a normalised value is clamped to 0..1 first"
    );
}

#[test]
fn plain_from_normalised_rounds_a_stepped_parameter() {
    let stepped = ParamInfo {
        id: ParamId(1),
        key: "mode".into(),
        name: "Mode".into(),
        module: String::new(),
        min: 0.0,
        max: 3.0,
        default: 0.0,
        flags: ParamFlags {
            stepped: true,
            ..Default::default()
        },
    };
    assert_eq!(
        plain_from_normalised(&stepped, 0.6),
        2.0,
        "0.6 of 0..3 is 1.8, held as 2"
    );
    let zero_width = ParamInfo {
        min: 1.0,
        max: 1.0,
        ..stepped
    };
    assert_eq!(plain_from_normalised(&zero_width, 0.5), 1.0);
}
