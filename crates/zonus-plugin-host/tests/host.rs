//! The host's tests, one binary (macOS's first-launch assessment costs about 20 s per test binary):
//! each file under `tests/` is a module here, the shared fixtures at the root. The checks of real
//! installed plug-ins, which need the process's main thread, are the other binary, `installed`.

#[cfg(target_os = "macos")]
mod au_fake;
mod common;
#[cfg(target_os = "macos")]
mod lv2_fixture;

mod au_host;
mod clap_format;
mod clap_instance;
mod clap_zonus;
mod device_factory;
mod jsfx_host;
mod lv2_extras;
mod lv2_host;
mod scan;
mod vst3_host;
