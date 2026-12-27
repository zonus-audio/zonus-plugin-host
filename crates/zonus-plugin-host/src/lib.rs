//! Plugin hosting for Zonus, behind `zonus-plugin-api`.
//!
//! - [`clap`]: the CLAP host (P4), with the Zonus extensions mapped onto `ZonusDevice`.
//! - [`devices`]: the C++ device bundle (and hosted CLAPs) as the runtime's device factory.
//! - [`vst3`]: the VST3 host (P7).
//! - [`au`]: the Audio Unit host (P7, macOS).
//! - [`jsfx`]: JSFX through ysfx (P7).
//! - [`lv2`]: the LV2 host through lilv and suil (P7).
//! - [`formats`]: the one list of formats, which the app and the scanner both read.
//! - [`scan`]: the out-of-process scanner and the cache it writes.

pub mod au;
pub mod clap;
#[cfg(target_os = "macos")]
mod cocoa;
pub mod devices;
#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) mod fd_poll;
pub mod formats;
pub mod jsfx;
pub mod lv2;
pub mod scan;
pub mod vst3;
