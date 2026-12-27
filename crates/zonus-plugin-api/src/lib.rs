//! The plugin-instance interface the Zonus engine programs against.
//!
//! Every format — CLAP, VST3, AU, LV2, JSFX, and Zonus's own devices, which are a CLAP bundle —
//! is reached through these traits, so the engine never names one. The concrete hosts live in
//! `zonus-plugin-host`; [`fake`] is a plugin for tests.
//!
//! # Threading (shaped after CLAP, the strictest of the formats)
//!
//! - A [`PluginInstance`] lives on the **main thread**. Everything that queries or configures the
//!   plugin happens there: parameters, state, the editor, the Zonus extension.
//! - [`PluginInstance::activate`] hands out a [`PluginProcessor`], which is `Send` and lives on the
//!   **audio thread**. It only processes. Parameter changes reach it as [`Event`]s inside a block,
//!   never as calls from the main thread.
//! - The processor goes back through [`PluginInstance::deactivate`] before the instance is
//!   reconfigured or dropped.
//!
//! # Real-time contract
//!
//! [`PluginProcessor::process`] does not allocate, lock or block in the host's own code. Event
//! lists are fixed-capacity buffers the host preallocates.

pub mod devices;
pub mod events;
pub mod fake;
mod reference;
mod state;
pub mod view;
pub mod zonus;

pub use events::*;
pub use reference::PluginRef;
pub use state::PluginState;

use std::fmt;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Format {
    Clap,
    Vst3,
    Au,
    Lv2,
    Jsfx,
    /// [`fake`] — tests only.
    Fake,
}

/// What a scan found. A project stores a [`PluginRef`] made from it, never the `path`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginDescriptor {
    pub format: Format,
    /// Which plug-in it is within its format, the same on every machine and system:
    ///
    /// - CLAP: the plug-in ID;
    /// - VST3: the class ID, 32 upper-case hexadecimal digits in the order of its bytes on macOS
    ///   and Linux;
    /// - AU: type, subtype and manufacturer, `aufx,gain,Exmp`;
    /// - LV2: the plug-in's URI;
    /// - JSFX: the file's path inside its effects folder, with `/` on every system.
    pub id: String,
    pub name: String,
    pub vendor: String,
    pub version: String,
    /// CLAP feature strings, or the format's nearest equivalent (`instrument`, `audio-effect`, …).
    pub features: Vec<String>,
    /// The plug-in's own one-line description: CLAP's `description`; empty where a format has none.
    /// The device bundle writes each built-in device's category here ("Zonus Gain (Utility)").
    pub description: String,
    /// The file or bundle it is loaded from; empty for an Audio Unit, which the system finds by `id`.
    pub path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioPort {
    pub name: String,
    pub channels: u32,
    /// The port the host connects first; at most one per direction.
    pub main: bool,
    pub sidechain: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AudioPortLayout {
    pub inputs: Vec<AudioPort>,
    pub outputs: Vec<AudioPort>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NotePorts {
    pub inputs: u32,
    pub outputs: u32,
}

/// A parameter's numeric id within its instance (CLAP and VST3 ids, AU parameter ids, LV2 port
/// indices).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ParamId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ParamFlags {
    pub automatable: bool,
    pub stepped: bool,
    pub bypass: bool,
    pub hidden: bool,
    pub read_only: bool,
}

/// A parameter as the plugin declares it. Values are **plain**, in the parameter's own units.
#[derive(Debug, Clone, PartialEq)]
pub struct ParamInfo {
    pub id: ParamId,
    /// A stable textual key: the Zonus device parameter id (`DeviceContract.inc`), `sym:<symbol>`
    /// for an LV2 port, or the numeric id as text for formats without one. Projects
    /// and automation store this.
    pub key: String,
    pub name: String,
    /// Grouping path, `/`-separated, empty for none.
    pub module: String,
    pub min: f64,
    pub max: f64,
    pub default: f64,
    pub flags: ParamFlags,
}

/// How the instance will be run.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProcessSpec {
    pub sample_rate: f64,
    pub min_frames: u32,
    pub max_frames: u32,
}

/// The musical position at the start of a block.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Transport {
    pub playing: bool,
    pub recording: bool,
    pub tempo_bpm: f64,
    pub time_signature: (u16, u16),
    /// Song position in quarter notes.
    pub position_beats: f64,
    pub position_seconds: f64,
    /// Start of the current bar, in quarter notes.
    pub bar_start_beats: f64,
    /// Loop range in quarter notes, when looping.
    pub loop_beats: Option<(f64, f64)>,
}

/// One audio port's channels for one block.
pub struct PortBuffers<'a> {
    pub channels: &'a [&'a [f32]],
}

pub struct PortBuffersMut<'a> {
    pub channels: &'a mut [&'a mut [f32]],
}

/// Everything one block of processing sees. Port order follows [`AudioPortLayout`].
pub struct ProcessIo<'a> {
    pub frames: usize,
    /// Frames processed since activation; never goes backwards.
    pub steady_time: u64,
    pub transport: &'a Transport,
    pub inputs: &'a [PortBuffers<'a>],
    pub outputs: &'a mut [PortBuffersMut<'a>],
    /// Sorted by time. Parameter changes from the main thread arrive here.
    pub events_in: &'a EventList,
    /// The plugin's output events: notes, MIDI, and parameter changes it made itself.
    pub events_out: &'a mut EventList,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessStatus {
    /// Output written; call again next block.
    Continue,
    /// Output written; the tail is over, the host may stop calling until input arrives.
    Sleep,
    Error,
}

/// The audio-thread half. See the crate-level threading rules.
pub trait PluginProcessor: Send {
    fn process(&mut self, io: &mut ProcessIo<'_>) -> ProcessStatus;

    /// Clears delay lines, envelopes and voices (transport jump, bypass toggle).
    fn reset(&mut self);
}

/// Where an editor goes: a native view the **host** owns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParentWindow {
    /// `NSView*`.
    AppKit(usize),
    /// `HWND`.
    Win32(usize),
    /// X11 `Window`.
    X11(u64),
}

/// A plugin's own editor, embedded in a host view.
pub trait PluginEditor {
    /// Logical pixels.
    fn preferred_size(&self) -> (u32, u32);
    fn can_resize(&self) -> bool;
    fn open(&mut self, parent: ParentWindow, scale: f64) -> PluginResult<()>;
    /// Asks for a size; returns what the editor took.
    fn set_size(&mut self, width: u32, height: u32) -> (u32, u32);
    fn close(&mut self);
}

/// Things a plugin tells the host between blocks, collected on the main thread.
#[derive(Debug, Clone, PartialEq)]
pub enum Notification {
    LatencyChanged,
    ParamsChanged,
    /// A parameter moved in the plugin's own editor; `begin`/`end` bracket a gesture.
    ParamGesture {
        id: ParamId,
        begin: bool,
    },
    ParamValue {
        id: ParamId,
        value: f64,
    },
    StateDirty,
    EditorResized {
        width: u32,
        height: u32,
    },
    /// The plugin needs deactivating and activating again (its ports or latency changed).
    RestartRequested,
}

/// The main-thread half.
pub trait PluginInstance {
    fn descriptor(&self) -> &PluginDescriptor;
    fn audio_ports(&self) -> AudioPortLayout;
    fn note_ports(&self) -> NotePorts;
    fn params(&self) -> Vec<ParamInfo>;
    fn param_value(&self, id: ParamId) -> Option<f64>;
    fn format_param(&self, id: ParamId, value: f64) -> String;
    /// The plugin's own reading of a typed value, or `None` when it has none.
    fn parse_param(&self, _id: ParamId, _text: &str) -> Option<f64> {
        None
    }
    /// Sets a parameter from the main thread, outside any block: a control the person moved. It
    /// reaches the plugin at the top of the next block, or at once when nothing is processing.
    /// The engine's own changes (automation) travel as [`Event`]s inside the block instead.
    fn set_param(&mut self, _id: ParamId, _value: f64) {}
    fn latency_frames(&self) -> u32;
    /// `None` for an infinite tail.
    fn tail_frames(&self) -> Option<u32>;

    fn activate(&mut self, spec: &ProcessSpec) -> PluginResult<Box<dyn PluginProcessor>>;
    fn deactivate(&mut self, processor: Box<dyn PluginProcessor>);

    /// Everything the plug-in keeps, loadable by any other copy of it on any machine.
    fn save_state(&mut self) -> PluginResult<PluginState>;
    /// Restores what [`save_state`](Self::save_state) gave. [`PluginError::BadState`] when a part
    /// the format needs is missing or malformed; the instance then stays as it was, as far as the
    /// plug-in itself keeps to that. Parts with unknown names are ignored.
    fn load_state(&mut self, state: &PluginState) -> PluginResult<()>;

    fn editor(&mut self) -> Option<&mut dyn PluginEditor>;

    /// A face the host draws itself, for plug-ins without a native editor (JSFX's `@gfx`); `None`
    /// for the rest.
    fn software_view(&mut self) -> Option<&mut dyn view::SoftwareView> {
        None
    }

    /// Zonus's own devices answer this; every other plugin returns `None`.
    fn zonus(&mut self) -> Option<&mut dyn zonus::ZonusDevice> {
        None
    }

    /// Called on the main thread when the plugin asked for it, and once per UI tick otherwise.
    fn on_main_thread(&mut self) {}

    fn drain_notifications(&mut self, sink: &mut dyn FnMut(Notification));
}

/// One plugin format's host.
pub trait PluginFormat: Send + Sync {
    fn format(&self) -> Format;

    /// Finds plugins under `paths`. Runs in the scanner process, never in the app.
    fn scan(&self, paths: &[PathBuf]) -> Vec<PluginResult<PluginDescriptor>>;

    fn instantiate(&self, descriptor: &PluginDescriptor) -> PluginResult<Box<dyn PluginInstance>>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginError {
    NotFound(String),
    LoadFailed(String),
    Refused(String),
    BadState(String),
}

impl fmt::Display for PluginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PluginError::NotFound(m) => write!(f, "not found: {m}"),
            PluginError::LoadFailed(m) => write!(f, "load failed: {m}"),
            PluginError::Refused(m) => write!(f, "refused: {m}"),
            PluginError::BadState(m) => write!(f, "bad state: {m}"),
        }
    }
}

impl std::error::Error for PluginError {}

pub type PluginResult<T> = Result<T, PluginError>;
