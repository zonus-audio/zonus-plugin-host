//! The editor: records the protocol (attached, size, removed) and asks the host to resize it.

use crate::probe;
use std::ffi::{CStr, c_void};
use std::sync::Mutex;
use vst3::Steinberg::*;
use vst3::{Class, ComPtr, ComRef};

pub struct View {
    size: Mutex<(i32, i32)>,
    frame: Mutex<Option<ComPtr<IPlugFrame>>>,
}

unsafe impl Send for View {}
unsafe impl Sync for View {}

impl Class for View {
    type Interfaces = (IPlugView,);
}

impl View {
    pub fn new() -> Self {
        Self {
            size: Mutex::new((300, 200)),
            frame: Mutex::new(None),
        }
    }
}

fn platform() -> &'static CStr {
    if cfg!(target_os = "macos") {
        c"NSView"
    } else if cfg!(windows) {
        c"HWND"
    } else {
        c"X11EmbedWindowID"
    }
}

impl IPlugViewTrait for View {
    unsafe fn isPlatformTypeSupported(&self, kind: FIDString) -> tresult {
        if !kind.is_null() && unsafe { CStr::from_ptr(kind) } == platform() {
            kResultTrue
        } else {
            kResultFalse
        }
    }

    unsafe fn attached(&self, parent: *mut c_void, kind: FIDString) -> tresult {
        let ok = !parent.is_null() && unsafe { self.isPlatformTypeSupported(kind) } == kResultTrue;
        probe::journal(format!("view.attached {ok}"));
        if !ok {
            return kResultFalse;
        }
        // Asks to grow, as an editor opening a panel would.
        if let Some(frame) = self.frame.lock().unwrap().clone() {
            let mut r = ViewRect {
                left: 0,
                top: 0,
                right: 320,
                bottom: 240,
            };
            let me = std::ptr::null_mut();
            unsafe { frame.resizeView(me, &mut r) };
        }
        kResultOk
    }

    unsafe fn removed(&self) -> tresult {
        probe::journal("view.removed");
        kResultOk
    }

    unsafe fn onWheel(&self, _: f32) -> tresult {
        kResultFalse
    }

    unsafe fn onKeyDown(&self, _: char16, _: int16, _: int16) -> tresult {
        kResultFalse
    }

    unsafe fn onKeyUp(&self, _: char16, _: int16, _: int16) -> tresult {
        kResultFalse
    }

    unsafe fn getSize(&self, size: *mut ViewRect) -> tresult {
        let (w, h) = *self.size.lock().unwrap();
        unsafe {
            *size = ViewRect {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            }
        };
        kResultOk
    }

    unsafe fn onSize(&self, size: *mut ViewRect) -> tresult {
        let r = unsafe { &*size };
        *self.size.lock().unwrap() = (r.right - r.left, r.bottom - r.top);
        probe::journal(format!(
            "view.onSize {}x{}",
            r.right - r.left,
            r.bottom - r.top
        ));
        kResultOk
    }

    unsafe fn onFocus(&self, _: TBool) -> tresult {
        kResultOk
    }

    unsafe fn setFrame(&self, frame: *mut IPlugFrame) -> tresult {
        *self.frame.lock().unwrap() = unsafe { ComRef::from_raw(frame) }.map(|r| r.to_com_ptr());
        kResultOk
    }

    unsafe fn canResize(&self) -> tresult {
        kResultTrue
    }

    unsafe fn checkSizeConstraint(&self, rect: *mut ViewRect) -> tresult {
        // Multiples of ten, as the CLAP test plugin's adjust_size.
        let r = unsafe { &mut *rect };
        r.right = r.left + ((r.right - r.left) / 10 * 10).max(100);
        r.bottom = r.top + ((r.bottom - r.top) / 10 * 10).max(100);
        kResultOk
    }
}
