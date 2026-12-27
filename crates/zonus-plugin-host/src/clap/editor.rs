//! A plugin's own editor, embedded in a native view the host owns (CLAP `gui`).
//!
//! **The plugin is asked whether it supports the API this platform can embed**, rather than being
//! handed whichever it prefers: a plugin that only offers a floating window is declined (no
//! editor; the host shows its generic one), not opened wrongly.

use std::ffi::{CStr, c_void};
use zonus_clap_sys::*;
use zonus_plugin_api::{ParentWindow, PluginEditor, PluginError, PluginResult};

pub(crate) fn platform_api() -> &'static CStr {
    if cfg!(target_os = "macos") {
        cstr(CLAP_WINDOW_API_COCOA)
    } else if cfg!(windows) {
        cstr(CLAP_WINDOW_API_WIN32)
    } else {
        cstr(CLAP_WINDOW_API_X11)
    }
}

/// The fallback for a plugin that will not say how big it is: obviously a fallback, not a guess
/// dressed up as an answer.
const FALLBACK_SIZE: (u32, u32) = (640, 480);

pub(crate) struct ClapEditor {
    plugin: *const clap_plugin,
    gui: &'static clap_plugin_gui,
    created: bool,
    open: bool,
}

impl ClapEditor {
    pub fn find(plugin: *const clap_plugin, gui: *const clap_plugin_gui) -> Option<ClapEditor> {
        let gui = unsafe { gui.as_ref() }?;
        gui.create?;
        gui.set_parent?;
        let supported = gui
            .is_api_supported
            .is_none_or(|f| unsafe { f(plugin, platform_api().as_ptr(), false) });
        supported.then_some(ClapEditor {
            plugin,
            gui,
            created: false,
            open: false,
        })
    }

    fn ensure_created(&mut self) -> bool {
        if !self.created {
            self.created = self
                .gui
                .create
                .is_some_and(|f| unsafe { f(self.plugin, platform_api().as_ptr(), false) });
        }
        self.created
    }
}

fn window_for(parent: ParentWindow) -> Option<clap_window> {
    let mut w = clap_window {
        api: platform_api().as_ptr(),
        __bindgen_anon_1: clap_window__bindgen_ty_1 {
            ptr: std::ptr::null_mut(),
        },
    };
    match parent {
        ParentWindow::AppKit(view) if cfg!(target_os = "macos") => {
            w.__bindgen_anon_1.cocoa = view as *mut c_void
        }
        ParentWindow::Win32(hwnd) if cfg!(windows) => {
            w.__bindgen_anon_1.win32 = hwnd as *mut c_void
        }
        ParentWindow::X11(xid) if cfg!(all(unix, not(target_os = "macos"))) => {
            w.__bindgen_anon_1.x11 = xid as _
        }
        _ => return None,
    }
    Some(w)
}

impl PluginEditor for ClapEditor {
    fn preferred_size(&self) -> (u32, u32) {
        // CLAP answers sizes only once the editor is created; `open` creates it, and asking
        // before that gets the fallback.
        if !self.created {
            return FALLBACK_SIZE;
        }
        let (mut w, mut h) = (0, 0);
        let ok = self
            .gui
            .get_size
            .is_some_and(|f| unsafe { f(self.plugin, &mut w, &mut h) });
        if ok && w > 0 && h > 0 {
            (w, h)
        } else {
            FALLBACK_SIZE
        }
    }

    fn can_resize(&self) -> bool {
        self.gui
            .can_resize
            .is_some_and(|f| unsafe { f(self.plugin) })
    }

    /// The DAW mints the parent view; the plugin puts its own inside it.
    fn open(&mut self, parent: ParentWindow, scale: f64) -> PluginResult<()> {
        if self.open {
            return Ok(());
        }
        let window = window_for(parent).ok_or_else(|| {
            PluginError::Refused("parent is not this platform's window kind".into())
        })?;
        if !self.ensure_created() {
            return Err(PluginError::Refused(
                "the plugin would not create its editor".into(),
            ));
        }
        // On macOS CLAP sizes are logical points and set_scale is ignored, so its answer does not
        // matter; elsewhere a plugin that declines draws at its own scale.
        if let Some(set_scale) = self.gui.set_scale {
            unsafe { set_scale(self.plugin, scale) };
        }
        let set_parent = self
            .gui
            .set_parent
            .ok_or_else(|| PluginError::Refused("no set_parent".into()))?;
        if !unsafe { set_parent(self.plugin, &window) } {
            self.close();
            return Err(PluginError::Refused(
                "the plugin would not take our parent view".into(),
            ));
        }
        // Not suggest_title: it is for a floating window, and this one is embedded (the plugin
        // said so itself through the log, in the C++ host).
        if let Some(show) = self.gui.show {
            unsafe { show(self.plugin) };
        }
        self.open = true;
        Ok(())
    }

    /// The plugin rounds the request to something it can draw; a size it did not agree to is one
    /// it draws wrongly at.
    fn set_size(&mut self, width: u32, height: u32) -> (u32, u32) {
        if !self.created {
            return (width, height);
        }
        let (mut w, mut h) = (width.max(1), height.max(1));
        if let Some(adjust) = self.gui.adjust_size {
            unsafe { adjust(self.plugin, &mut w, &mut h) };
        }
        if let Some(set) = self.gui.set_size
            && !unsafe { set(self.plugin, w, h) }
        {
            return self.preferred_size();
        }
        (w, h)
    }

    /// Hidden, then destroyed; only after that may the host free its parent view, or the plugin
    /// is left holding a parent that no longer exists.
    fn close(&mut self) {
        if self.open
            && let Some(hide) = self.gui.hide
        {
            unsafe { hide(self.plugin) };
        }
        if self.created
            && let Some(destroy) = self.gui.destroy
        {
            unsafe { destroy(self.plugin) };
        }
        self.open = false;
        self.created = false;
    }
}
