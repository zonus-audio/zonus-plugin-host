//! The CLAP host: a port of the C++ app's (`src/plugins/Clap*`).
//!
//! - One file holds any number of plugins; a plugin is named by its file **and** its CLAP id.
//! - Libraries are reference-counted per file and loaded `RTLD_LOCAL`.
//! - A [`ClapInstance`] lives on the main thread (the thread that created it); its processor on
//!   the audio thread. `thread-check` is answered from what actually happened.
//! - The Zonus extensions surface as `ZonusDevice`.

mod editor;
mod events;
mod format;
mod host;
mod instance;
mod instance_state;
mod library;
mod main_state;
mod params;
mod paths;
pub mod presets;
mod processor;
mod threads;
mod zonus;

pub use format::ClapFormat;
pub use instance::ClapInstance;
pub use instance_state::StateContext;
pub use library::ClapLibrary;
pub use main_state::HostTheme;
pub use paths::*;
