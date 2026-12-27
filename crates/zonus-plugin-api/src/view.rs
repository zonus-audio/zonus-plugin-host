//! A plug-in face the host draws itself: the plug-in renders frames into pixels the host owns and
//! takes the mouse and the keys from it, instead of embedding a native view (JSFX's `@gfx`).
//! Main thread, like the rest of a [`PluginInstance`](crate::PluginInstance).

use crate::zonus::ForwardedKey;

/// The pointer over a software view, in the view's logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ViewMouse {
    pub x: i32,
    pub y: i32,
    /// [`LEFT`](Self::LEFT), [`MIDDLE`](Self::MIDDLE), [`RIGHT`](Self::RIGHT).
    pub buttons: u32,
    /// The modifier bits of [`zonus::keys`](crate::zonus::keys): `MOD_SHIFT` and friends.
    pub modifiers: u32,
    /// Wheel steps since the last call: vertical and horizontal.
    pub wheel: f64,
    pub hwheel: f64,
}

impl ViewMouse {
    pub const LEFT: u32 = 1 << 0;
    pub const MIDDLE: u32 = 1 << 1;
    pub const RIGHT: u32 = 1 << 2;
}

pub trait SoftwareView {
    /// The logical size the plug-in asks for; `(0, 0)` when it states none.
    fn size(&self) -> (u32, u32);
    /// Whether it wants a framebuffer at the display's scale rather than at 1x.
    fn wants_retina(&self) -> bool;
    /// One frame into `pixels`: B, G, R, A bytes, `height * stride` of them, `width * height`
    /// pixels at `scale`. Whether the plug-in drew.
    fn render(
        &mut self,
        pixels: &mut [u8],
        width: u32,
        height: u32,
        stride: usize,
        scale: f64,
    ) -> bool;
    fn mouse(&mut self, m: ViewMouse);
    /// A key going down or up, in the app's own codes (those of CLAP key-forward).
    fn key(&mut self, key: ForwardedKey, pressed: bool);
}
