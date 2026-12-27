//! The plugin factory: three descriptors in one file.

use crate::plugin::{Kind, Plugin};
use std::ffi::{CStr, c_char};
use std::sync::OnceLock;
use zonus_clap_sys::*;

pub const GAIN_ID: &CStr = c"org.zonus.test.gain";
pub const NOTES_ID: &CStr = c"org.zonus.test.notes";
pub const DEVICE_ID: &CStr = c"org.zonus.test.device";

struct Descriptors {
    list: [clap_plugin_descriptor; 3],
    _features: [[*const c_char; 4]; 3],
}

// The descriptors point at static strings only.
unsafe impl Sync for Descriptors {}
unsafe impl Send for Descriptors {}

fn descriptors() -> &'static Descriptors {
    static D: OnceLock<Box<Descriptors>> = OnceLock::new();
    D.get_or_init(|| {
        let null = std::ptr::null();
        let effect = cstr(CLAP_PLUGIN_FEATURE_AUDIO_EFFECT).as_ptr();
        let mut d = Box::new(Descriptors {
            list: [clap_plugin_descriptor {
                clap_version: CLAP_VERSION,
                ..Default::default()
            }; 3],
            _features: [
                [
                    effect,
                    c"utility".as_ptr(),
                    cstr(CLAP_PLUGIN_FEATURE_STEREO).as_ptr(),
                    null,
                ],
                [
                    cstr(CLAP_PLUGIN_FEATURE_NOTE_EFFECT).as_ptr(),
                    c"arpeggiator".as_ptr(),
                    null,
                    null,
                ],
                [effect, c"dynamics".as_ptr(), null, null],
            ],
        });
        let names = [
            (GAIN_ID, c"Test Gain", c"A gain with a sidechain."),
            (
                NOTES_ID,
                c"Test Note Doubler",
                c"Doubles every note an octave up.",
            ),
            (
                DEVICE_ID,
                c"Test Zonus Device",
                c"The gain, as a Zonus device.",
            ),
        ];
        for (i, (id, name, description)) in names.into_iter().enumerate() {
            let features = d._features[i].as_ptr();
            d.list[i] = clap_plugin_descriptor {
                clap_version: CLAP_VERSION,
                id: id.as_ptr(),
                name: name.as_ptr(),
                vendor: c"Zonus tests".as_ptr(),
                url: c"".as_ptr(),
                manual_url: null,
                support_url: null,
                version: c"1.2.3".as_ptr(),
                description: description.as_ptr(),
                features,
            };
        }
        d
    })
}

unsafe extern "C" fn count(_: *const clap_plugin_factory) -> u32 {
    3
}

unsafe extern "C" fn descriptor(
    _: *const clap_plugin_factory,
    index: u32,
) -> *const clap_plugin_descriptor {
    descriptors()
        .list
        .get(index as usize)
        .map_or(std::ptr::null(), |d| d as *const _)
}

unsafe extern "C" fn create(
    _: *const clap_plugin_factory,
    host: *const clap_host,
    id: *const c_char,
) -> *const clap_plugin {
    if id.is_null() || host.is_null() {
        return std::ptr::null();
    }
    let id = unsafe { CStr::from_ptr(id) };
    let (kind, index) = match id {
        x if x == GAIN_ID => (Kind::Gain, 0),
        x if x == NOTES_ID => (Kind::Notes, 1),
        x if x == DEVICE_ID => (Kind::Device, 2),
        _ => return std::ptr::null(),
    };
    Plugin::create(kind, &descriptors().list[index], host)
}

pub static PLUGIN_FACTORY: clap_plugin_factory = clap_plugin_factory {
    get_plugin_count: Some(count),
    get_plugin_descriptor: Some(descriptor),
    create_plugin: Some(create),
};
