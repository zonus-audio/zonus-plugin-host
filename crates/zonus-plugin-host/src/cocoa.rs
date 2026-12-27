//! The bit of AppKit geometry the editors need (an Audio Unit's view, an LV2 UI's widget):
//! `CGSize`/`CGRect` as `objc2` messages carry them.

use objc2::encode::{Encode, Encoding};
use objc2::msg_send;
use objc2::runtime::AnyObject;

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Size {
    pub width: f64,
    pub height: f64,
}

unsafe impl Encode for Size {
    const ENCODING: Encoding = Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]);
}

impl Size {
    const ENCODING_POINT: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);

    pub fn of(width: u32, height: u32) -> Size {
        Size {
            width: f64::from(width),
            height: f64::from(height),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Rect {
    pub origin: Size,
    pub size: Size,
}

unsafe impl Encode for Rect {
    const ENCODING: Encoding = Encoding::Struct("CGRect", &[Size::ENCODING_POINT, Size::ENCODING]);
}

/// An `NSView`'s frame size, rounded to whole points.
///
/// # Safety
/// `view` is a live `NSView`.
pub(crate) unsafe fn view_size(view: &AnyObject) -> (u32, u32) {
    let frame: Rect = unsafe { msg_send![view, frame] };
    (
        frame.size.width.round() as u32,
        frame.size.height.round() as u32,
    )
}
