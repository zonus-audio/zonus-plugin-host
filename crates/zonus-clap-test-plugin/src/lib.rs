//! A CLAP bundle for the host's tests, built in this repository so they do not depend on what is
//! installed on the machine.
//!
//! One file, three plugins (a CLAP file is a list, and the host must not assume one):
//! - `org.zonus.test.gain`: a stereo gain with a sidechain input, a switch, a hidden parameter and
//!   a read-only peak it reports back; state (also through `state-context`), latency, tail, a GUI
//!   that registers a timer and a file descriptor, and a thread-pool request every block;
//! - `org.zonus.test.notes`: a note effect without audio ports that doubles every note an octave
//!   up and reports the transport's tempo as a controller;
//! - `org.zonus.test.device`: the gain again, with every Zonus extension.
//!
//! Every callback checks the CLAP thread rule it is annotated with, through the host's own
//! `thread-check`, and counts violations instead of asserting, so a test can read the count.
//! Counters and a journal of GUI calls are exported as plain C functions (`zonus_test_plugin_*`).

#![allow(clippy::missing_safety_doc)]

mod exts;
mod factory;
mod host;
mod plugin;
mod presets;
mod probe;
mod process;
mod zonus;

pub use probe::*;

use std::ffi::{CStr, c_char, c_void};
use zonus_clap_sys::*;

/// A copy of the bundle whose file name says "Crash" dies in `init`, and one that says "Hang"
/// never returns from it: what the scanner exists to survive.
unsafe extern "C" fn entry_init(path: *const c_char) -> bool {
    probe::bump(probe::Counter::EntryInit);
    if !path.is_null() {
        let path = unsafe { CStr::from_ptr(path) }
            .to_string_lossy()
            .into_owned();
        let name = std::path::Path::new(&path)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        if name.contains("Crash") {
            std::process::abort();
        }
        if name.contains("Hang") {
            loop {
                std::thread::sleep(std::time::Duration::from_secs(3600));
            }
        }
        probe::journal(format!("entry_init {path}"));
    }
    true
}

unsafe extern "C" fn entry_deinit() {
    probe::bump(probe::Counter::EntryDeinit);
}

unsafe extern "C" fn entry_get_factory(id: *const c_char) -> *const c_void {
    if id.is_null() {
        return std::ptr::null();
    }
    let id = unsafe { CStr::from_ptr(id) };
    if id == cstr(CLAP_PLUGIN_FACTORY_ID) {
        return (&factory::PLUGIN_FACTORY as *const clap_plugin_factory).cast();
    }
    if id == zonus_clap_ext::id::TAG_VOCABULARY_FACTORY {
        return (&zonus::TAG_VOCABULARY
            as *const zonus_clap_ext::clap_zonus_tag_vocabulary_factory)
            .cast();
    }
    if id == cstr(CLAP_PRESET_DISCOVERY_FACTORY_ID) {
        return (&zonus::PRESET_DISCOVERY as *const clap_preset_discovery_factory).cast();
    }
    std::ptr::null()
}

#[allow(non_upper_case_globals)]
#[unsafe(no_mangle)]
pub static clap_entry: clap_plugin_entry = clap_plugin_entry {
    clap_version: CLAP_VERSION,
    init: Some(entry_init),
    deinit: Some(entry_deinit),
    get_factory: Some(entry_get_factory),
};
