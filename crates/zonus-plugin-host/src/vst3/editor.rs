//! A plugin's VST3 editor (`IPlugView`), embedded in a native view the host owns.

use super::com::{HandlerState, PlugFrame};
use std::ffi::{CStr, c_void};
use std::sync::Arc;
use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use vst3::{ComPtr, ComWrapper};
use zonus_plugin_api::{ParentWindow, PluginEditor, PluginError, PluginResult};

fn platform() -> &'static CStr {
    if cfg!(target_os = "macos") {
        c"NSView"
    } else if cfg!(windows) {
        c"HWND"
    } else {
        c"X11EmbedWindowID"
    }
}

const FALLBACK_SIZE: (u32, u32) = (640, 480);

pub(crate) struct Vst3Editor {
    controller: ComPtr<IEditController>,
    state: Arc<HandlerState>,
    view: Option<ComPtr<IPlugView>>,
    frame: Option<ComPtr<IPlugFrame>>,
}

impl Vst3Editor {
    /// An editor when the controller makes one this platform can embed. The view made to ask is
    /// let go again; `open` makes the one that is shown.
    pub fn find(
        controller: ComPtr<IEditController>,
        state: Arc<HandlerState>,
    ) -> Option<Vst3Editor> {
        let view = unsafe { ComPtr::from_raw(controller.createView(c"editor".as_ptr())) }?;
        let ok = unsafe { view.isPlatformTypeSupported(platform().as_ptr()) } == kResultTrue;
        drop(view);
        ok.then_some(Vst3Editor {
            controller,
            state,
            view: None,
            frame: None,
        })
    }
}

impl PluginEditor for Vst3Editor {
    fn preferred_size(&self) -> (u32, u32) {
        let Some(v) = &self.view else {
            return FALLBACK_SIZE;
        };
        let mut r = ViewRect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if unsafe { v.getSize(&mut r) } == kResultOk && r.right > r.left && r.bottom > r.top {
            ((r.right - r.left) as u32, (r.bottom - r.top) as u32)
        } else {
            FALLBACK_SIZE
        }
    }

    fn can_resize(&self) -> bool {
        self.view
            .as_ref()
            .is_some_and(|v| unsafe { v.canResize() } == kResultTrue)
    }

    fn open(&mut self, parent: ParentWindow, scale: f64) -> PluginResult<()> {
        if self.view.is_some() {
            return Ok(());
        }
        let handle = match parent {
            ParentWindow::AppKit(p) if cfg!(target_os = "macos") => p as *mut c_void,
            ParentWindow::Win32(p) if cfg!(windows) => p as *mut c_void,
            ParentWindow::X11(x) if cfg!(all(unix, not(target_os = "macos"))) => {
                x as usize as *mut c_void
            }
            _ => {
                return Err(PluginError::Refused(
                    "parent is not this platform's window kind".into(),
                ));
            }
        };
        let view = unsafe { ComPtr::from_raw(self.controller.createView(c"editor".as_ptr())) }
            .ok_or_else(|| PluginError::Refused("the plugin made no editor".into()))?;
        let frame = ComWrapper::new(PlugFrame(self.state.clone())).to_com_ptr::<IPlugFrame>();
        if let Some(f) = &frame {
            unsafe { view.setFrame(f.as_ptr()) };
        }
        if let Some(scaling) = view.cast::<IPlugViewContentScaleSupport>() {
            unsafe { scaling.setContentScaleFactor(scale as f32) };
        }
        if unsafe { view.attached(handle, platform().as_ptr()) } != kResultOk {
            unsafe { view.setFrame(std::ptr::null_mut()) };
            return Err(PluginError::Refused(
                "the plugin would not take our parent view".into(),
            ));
        }
        self.view = Some(view);
        self.frame = frame;
        Ok(())
    }

    /// The plugin's size constraint first; then `onSize`, as the spec orders.
    fn set_size(&mut self, width: u32, height: u32) -> (u32, u32) {
        let Some(v) = &self.view else {
            return (width, height);
        };
        let mut r = ViewRect {
            left: 0,
            top: 0,
            right: width as i32,
            bottom: height as i32,
        };
        unsafe { v.checkSizeConstraint(&mut r) };
        unsafe { v.onSize(&mut r) };
        (
            (r.right - r.left).max(0) as u32,
            (r.bottom - r.top).max(0) as u32,
        )
    }

    /// Removed, unframed and let go, before the host frees its parent view.
    fn close(&mut self) {
        if let Some(v) = self.view.take() {
            unsafe {
                v.removed();
                v.setFrame(std::ptr::null_mut());
            }
        }
        self.frame = None;
    }
}
