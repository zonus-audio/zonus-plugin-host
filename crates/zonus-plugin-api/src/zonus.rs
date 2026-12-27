//! The Zonus device extension: what the app needs from its own devices beyond any plugin API.
//!
//! On the wire this is a set of custom CLAP extensions (specified in `zonus-device-sdk`,
//! `docs/clap-extensions.md`); the CLAP host maps them onto this trait. It replaces the C ABI in
//! `sdk/nativelib/ZonusDeviceAbi.h` of the C++ app, function for function.
//!
//! Values are **plain** parameter values keyed by the parameter's stable key
//! ([`crate::ParamInfo::key`]). The device never writes a parameter itself: it answers with
//! (key, value) pairs and the host applies them, so undo, automation and the project file stay on
//! the host's side.

/// A preset: a name, tags from the vocabulary, and (key, value) pairs. Factory presets are sparse
/// (they set what they care about); user presets are full snapshots.
#[derive(Debug, Clone, PartialEq)]
pub struct Preset {
    pub name: String,
    /// A sentence or two for the preset browser; `None` when the preset has none.
    pub description: Option<String>,
    pub tags: Vec<String>,
    pub values: Vec<(String, f64)>,
}

/// A tag group of the closed preset vocabulary ("Source", "Character", …).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagGroup {
    pub id: String,
    pub name: String,
    pub tags: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidechainInput {
    pub name: String,
    /// Switched on to listen (only the device knows which of its parameters means that).
    pub in_use: bool,
}

/// The mini view's pixel format: 4 bytes per pixel, **B, G, R, A**, straight alpha.
pub const MINI_VIEW_BYTES_PER_PIXEL: usize = 4;

/// A key press the device's editor did not handle, forwarded so the app's shortcuts keep working
/// while an editor has focus. Codes and bits are those of the `eu.zonus.key-forward/1`
/// extension (`zonus-device-sdk`, `docs/clap-extensions.md`), repeated in [`keys`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ForwardedKey {
    /// A character key's Unicode scalar (letters upper-case), or a named key (see [`keys`]).
    pub key: u32,
    /// [`keys::MOD_SHIFT`] and friends.
    pub modifiers: u32,
    /// The Unicode scalar the key produced, 0 for none.
    pub text: u32,
}

/// The key codes and modifier bits of [`ForwardedKey`], as the `key-forward/1` extension defines
/// them. The modifiers are read physically: CTRL is the Control key everywhere, META is ⌘ on macOS.
pub mod keys {
    pub const MOD_SHIFT: u32 = 1 << 0;
    pub const MOD_CTRL: u32 = 1 << 1;
    pub const MOD_ALT: u32 = 1 << 2;
    pub const MOD_META: u32 = 1 << 3;

    /// Named keys start here, above the Unicode range.
    pub const NAMED: u32 = 0x11_0000;
    pub const SPACE: u32 = NAMED + 1;
    pub const RETURN: u32 = NAMED + 2;
    pub const ESCAPE: u32 = NAMED + 3;
    pub const BACKSPACE: u32 = NAMED + 4;
    pub const TAB: u32 = NAMED + 5;
    pub const DELETE: u32 = NAMED + 6;
    pub const INSERT: u32 = NAMED + 7;
    pub const LEFT: u32 = NAMED + 8;
    pub const RIGHT: u32 = NAMED + 9;
    pub const UP: u32 = NAMED + 10;
    pub const DOWN: u32 = NAMED + 11;
    pub const PAGE_UP: u32 = NAMED + 12;
    pub const PAGE_DOWN: u32 = NAMED + 13;
    pub const HOME: u32 = NAMED + 14;
    pub const END: u32 = NAMED + 15;
    pub const PLAY: u32 = NAMED + 16;
    pub const STOP: u32 = NAMED + 17;
    pub const FAST_FORWARD: u32 = NAMED + 18;
    pub const REWIND: u32 = NAMED + 19;
    /// F1..F35 are `F1 + 0..34`.
    pub const F1: u32 = NAMED + 0x100;
    /// The number pad's digits are `NUMPAD_0 + 0..9`.
    pub const NUMPAD_0: u32 = NAMED + 0x200;
    pub const NUMPAD_ADD: u32 = NUMPAD_0 + 10;
    pub const NUMPAD_SUBTRACT: u32 = NUMPAD_0 + 11;
    pub const NUMPAD_MULTIPLY: u32 = NUMPAD_0 + 12;
    pub const NUMPAD_DIVIDE: u32 = NUMPAD_0 + 13;
    pub const NUMPAD_DECIMAL: u32 = NUMPAD_0 + 14;
    pub const NUMPAD_EQUALS: u32 = NUMPAD_0 + 15;
    pub const NUMPAD_SEPARATOR: u32 = NUMPAD_0 + 16;
    pub const NUMPAD_DELETE: u32 = NUMPAD_0 + 17;
}

/// Returns whether the host handled the key.
pub type KeyForwarder = Box<dyn FnMut(ForwardedKey) -> bool>;

/// What Zonus's own devices expose beyond the plugin API. Main thread only, except where noted.
pub trait ZonusDevice {
    /// The registry id a project stores and presets are filed under.
    fn persistent_id(&self) -> &str;

    fn factory_presets(&self) -> Vec<Preset>;
    fn user_presets(&self) -> Vec<Preset>;
    /// Captures every parameter under `name`, replacing one of the same name.
    fn save_user_preset(&mut self, name: &str) -> bool;
    fn delete_user_preset(&mut self, name: &str) -> bool;
    fn tag_vocabulary(&self) -> Vec<TagGroup>;

    /// `None` for devices without gain reduction; otherwise dB ≤ 0. May be read from any thread
    /// (the device publishes it atomically).
    fn gain_reduction_db(&self) -> Option<f32>;

    fn sidechain_inputs(&self) -> Vec<SidechainInput>;

    fn has_mini_view(&self) -> bool;
    /// Whether the picture moves with the audio (redraw on the meter tick) or only with the
    /// parameters (cacheable).
    fn mini_view_is_live(&self) -> bool;
    /// Draws into `pixels` (`height * stride` bytes, see [`MINI_VIEW_BYTES_PER_PIXEL`]) over a
    /// background of `background_argb`. Returns whether something was drawn.
    fn render_mini_view(
        &mut self,
        pixels: &mut [u8],
        width: u32,
        height: u32,
        stride: usize,
        background_argb: u32,
    ) -> bool;
    /// The draggable handle at (x, y), if any. Handle numbers mean nothing to the host.
    fn mini_view_handle_at(&self, width: u32, height: u32, x: i32, y: i32) -> Option<u32>;
    /// What dragging `handle` to (x, y) would set, as (key, plain value) pairs. Stateless.
    fn mini_view_drag_to(
        &self,
        handle: u32,
        width: u32,
        height: u32,
        x: i32,
        y: i32,
    ) -> Vec<(String, f64)>;

    /// Where the editor sends keys it did not handle.
    fn set_key_forwarder(&mut self, forwarder: KeyForwarder);

    /// The app's theme changed; the device re-reads it and repaints its editor.
    fn theme_changed(&mut self) {}
}
