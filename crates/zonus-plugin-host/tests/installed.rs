//! Real installed plug-ins and the device bundle, on the process's main thread (JUCE-based plug-ins
//! expect their main thread to be the process's, which libtest's threads are not): one program
//! running each check in turn. `cargo test --test installed -- vst3 au` runs the checks whose
//! names contain a word given; none given runs them all. The bundle and editor checks also need
//! their environment (`ZONUS_DEVICES_CLAP`, `ZONUS_DEVICE_CONTRACT`, `ZONUS_EDITOR_TOUR`).

use std::sync::atomic::{AtomicBool, Ordering};

mod common;

mod au_installed;
mod clap_devices;
mod clap_editors;
mod clap_installed;
mod vst3_installed;

static FAILED: AtomicBool = AtomicBool::new(false);

/// A check program failed; the others still run, and the process exits 1 at the end.
pub fn fail() {
    FAILED.store(true, Ordering::SeqCst);
}

fn main() {
    let words: Vec<String> = std::env::args()
        .skip(1)
        .filter(|a| !a.starts_with('-'))
        .collect();
    let checks: [(&str, fn()); 5] = [
        ("clap_installed", clap_installed::main),
        ("vst3_installed", vst3_installed::main),
        ("au_installed", au_installed::main),
        ("clap_devices", clap_devices::main),
        ("clap_editors", clap_editors::main),
    ];
    for (name, run) in checks {
        if words.is_empty() || words.iter().any(|w| name.contains(w.as_str())) {
            println!("\n===== {name}");
            run();
        }
    }
    if FAILED.load(Ordering::SeqCst) {
        std::process::exit(1);
    }
}
