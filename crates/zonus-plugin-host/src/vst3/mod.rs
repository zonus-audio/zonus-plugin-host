//! The VST3 host (P7), on the `vst3` crate's bindings (SDK 3.8, MIT) with our own host layer:
//! modules reference-counted per file and loaded `RTLD_LOCAL`, a separate controller connected
//! through the host's connection points and messages, the component handler and plug frame, the
//! parameter queues and event lists of the audio thread, and the state as the component's and the
//! controller's own bytes.

// The bindings' enum constants are `u32` on macOS and Linux and `i32` on Windows (C++ enums), so a
// cast that is a no-op on one platform is needed on another.
#![allow(clippy::unnecessary_cast)]

mod changes;
mod class_id;
mod com;
mod editor;
mod format;
mod instance;
mod instance_state;
mod module;
mod params;
mod paths;
mod processor;
#[cfg(all(unix, not(target_os = "macos")))]
mod run_loop;

pub use class_id::{ByteOrder, cid_from_text, cid_text};
pub use format::Vst3Format;
pub use instance::Vst3Instance;
pub use module::Vst3Module;
pub use paths::*;
