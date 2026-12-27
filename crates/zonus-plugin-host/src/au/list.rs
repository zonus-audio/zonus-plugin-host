//! The component registry: which Audio Units the system offers.

use super::cf::{fourcc, from_fourcc, take_string};
use objc2_audio_toolbox::*;
use std::path::PathBuf;
use std::ptr::NonNull;
use zonus_plugin_api::{Format, PluginDescriptor};

/// The kinds a DAW hosts: effects, instruments, music effects, generators, MIDI processors.
const TYPES: [&[u8; 4]; 5] = [b"aufx", b"aumu", b"aumf", b"augn", b"aumi"];

pub(crate) fn component_of(d: &AudioComponentDescription) -> AudioComponent {
    let mut want = *d;
    want.componentFlags = 0;
    want.componentFlagsMask = 0;
    unsafe { AudioComponentFindNext(std::ptr::null_mut(), NonNull::from(&mut want)) }
}

/// A unit's id: type, subtype and manufacturer, `aufx,gain,Exmp`.
fn id_of(d: &AudioComponentDescription) -> String {
    format!(
        "{},{},{}",
        fourcc(d.componentType),
        fourcc(d.componentSubType),
        fourcc(d.componentManufacturer)
    )
}

/// The component an id names. The codes are taken by position: one may hold a comma itself.
pub(crate) fn description_of(id: &str) -> Option<AudioComponentDescription> {
    let chars: Vec<char> = id.chars().collect();
    if chars.len() != 14 || chars[4] != ',' || chars[9] != ',' {
        return None;
    }
    Some(AudioComponentDescription {
        componentType: from_fourcc(&chars[..4])?,
        componentSubType: from_fourcc(&chars[5..9])?,
        componentManufacturer: from_fourcc(&chars[10..])?,
        componentFlags: 0,
        componentFlagsMask: 0,
    })
}

fn describe(c: AudioComponent) -> Option<PluginDescriptor> {
    let mut d = AudioComponentDescription {
        componentType: 0,
        componentSubType: 0,
        componentManufacturer: 0,
        componentFlags: 0,
        componentFlagsMask: 0,
    };
    if unsafe { AudioComponentGetDescription(c, NonNull::from(&mut d)) } != 0 {
        return None;
    }
    let mut name = std::ptr::null();
    let full = if unsafe { AudioComponentCopyName(c, NonNull::from(&mut name)) } == 0 {
        unsafe { take_string(name) }
    } else {
        String::new()
    };
    // The system's convention: "Manufacturer: Name".
    let (vendor, name) = match full.split_once(':') {
        Some((v, n)) => (v.trim().to_string(), n.trim().to_string()),
        None => (String::new(), full.trim().to_string()),
    };
    let mut version = 0u32;
    unsafe { AudioComponentGetVersion(c, NonNull::from(&mut version)) };
    let kind = match &d.componentType.to_be_bytes() {
        b"aumu" => "Instrument",
        b"aumf" => "Music Effect",
        b"augn" => "Generator",
        b"aumi" => "MIDI Processor",
        _ => "Effect",
    };
    let mut features = vec![kind.to_string()];
    if d.componentFlags & AudioComponentFlags::IsV3AudioUnit.0 != 0 {
        features.push("v3".into());
    }
    Some(PluginDescriptor {
        format: Format::Au,
        description: String::new(),
        path: PathBuf::new(),
        id: id_of(&d),
        name,
        vendor,
        version: format!(
            "{}.{}.{}",
            version >> 16,
            (version >> 8) & 0xFF,
            version & 0xFF
        ),
        features,
    })
}

pub(crate) fn list() -> Vec<PluginDescriptor> {
    let mut out = Vec::new();
    for t in TYPES {
        let mut want = AudioComponentDescription {
            componentType: u32::from_be_bytes(*t),
            componentSubType: 0,
            componentManufacturer: 0,
            componentFlags: 0,
            componentFlagsMask: 0,
        };
        let mut c: AudioComponent = std::ptr::null_mut();
        loop {
            c = unsafe { AudioComponentFindNext(c, NonNull::from(&mut want)) };
            if c.is_null() {
                break;
            }
            if let Some(d) = describe(c) {
                out.push(d);
            }
        }
    }
    out.sort_by(|a, b| {
        (a.vendor.as_str(), a.name.as_str()).cmp(&(b.vendor.as_str(), b.name.as_str()))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_round_trips_with_any_codes() {
        let codes = |a: &[u8; 4], b: &[u8; 4], c: &[u8; 4]| AudioComponentDescription {
            componentType: u32::from_be_bytes(*a),
            componentSubType: u32::from_be_bytes(*b),
            componentManufacturer: u32::from_be_bytes(*c),
            componentFlags: 0,
            componentFlagsMask: 0,
        };
        for (d, id) in [
            (codes(b"aufx", b"gain", b"Exmp"), "aufx,gain,Exmp"),
            (codes(b"aumu", b"dls ", b"appl"), "aumu,dls ,appl"),
            (codes(b"aufx", b"a,b,", b"\xA9abc"), "aufx,a,b,,\u{a9}abc"),
        ] {
            assert_eq!(id_of(&d), id);
            let back = description_of(id).unwrap();
            assert_eq!(
                (
                    back.componentType,
                    back.componentSubType,
                    back.componentManufacturer
                ),
                (d.componentType, d.componentSubType, d.componentManufacturer)
            );
        }
        for bad in [
            "",
            "aufx",
            "aufx,gain",
            "aufx,gain,Exm",
            "aufx,gain,Exmp,",
            "aufx-gain-Exmp",
        ] {
            assert!(description_of(bad).is_none(), "{bad:?}");
        }
    }
}
