//! An Audio Unit's Cocoa view (`kAudioUnitProperty_CocoaUI`), embedded in the host's view.

use super::cf::{Unit, get};
use crate::cocoa::{Size, view_size};
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{msg_send, rc::Retained};
use objc2_audio_toolbox::*;
use objc2_core_foundation::*;
use std::ptr::NonNull;
use zonus_plugin_api::{ParentWindow, PluginEditor, PluginError, PluginResult};

const FALLBACK: (u32, u32) = (640, 480);

pub(crate) struct AuEditor {
    unit: Unit,
    view: Option<Retained<AnyObject>>,
}

/// The view factory's class name, and its bundle loaded.
fn factory_class(unit: Unit) -> Option<&'static AnyClass> {
    let info: AudioUnitCocoaViewInfo =
        unsafe { get(unit, kAudioUnitProperty_CocoaUI, kAudioUnitScope_Global, 0) }?;
    let url = unsafe { CFRetained::from_raw(info.mCocoaAUViewBundleLocation) };
    let class = unsafe { CFRetained::from_raw(info.mCocoaAUViewClass[0]) };
    let bundle = CFBundle::new(None, Some(&url))?;
    if !unsafe { bundle.load_executable() } {
        return None;
    }
    let name = std::ffi::CString::new(class.to_string()).ok()?;
    AnyClass::get(&name)
}

impl AuEditor {
    pub fn find(unit: Unit) -> Option<AuEditor> {
        let mut size = 0u32;
        let mut writable = 0u8;
        let has = unsafe {
            AudioUnitGetPropertyInfo(
                unit,
                kAudioUnitProperty_CocoaUI,
                kAudioUnitScope_Global,
                0,
                &mut size,
                &mut writable,
            )
        } == 0
            && size > 0;
        has.then_some(AuEditor { unit, view: None })
    }
}

impl PluginEditor for AuEditor {
    fn preferred_size(&self) -> (u32, u32) {
        let Some(v) = &self.view else { return FALLBACK };
        unsafe { view_size(v) }
    }

    fn can_resize(&self) -> bool {
        true
    }

    fn open(&mut self, parent: ParentWindow, _scale: f64) -> PluginResult<()> {
        if self.view.is_some() {
            return Ok(());
        }
        let ParentWindow::AppKit(parent) = parent else {
            return Err(PluginError::Refused(
                "an Audio Unit embeds in an NSView".into(),
            ));
        };
        let parent = NonNull::new(parent as *mut AnyObject)
            .ok_or_else(|| PluginError::Refused("no parent view".into()))?;
        let class = factory_class(self.unit)
            .ok_or_else(|| PluginError::Refused("the Cocoa view's class did not load".into()))?;
        let factory: Option<Retained<AnyObject>> =
            unsafe { msg_send![msg_send![class, alloc], init] };
        let factory = factory
            .ok_or_else(|| PluginError::Refused("the view factory did not initialise".into()))?;
        let want = Size::of(FALLBACK.0, FALLBACK.1);
        let view: Option<Retained<AnyObject>> =
            unsafe { msg_send![&*factory, uiViewForAudioUnit: self.unit, withSize: want] };
        let view =
            view.ok_or_else(|| PluginError::Refused("the view factory made no view".into()))?;
        let _: () = unsafe { msg_send![parent.as_ref(), addSubview: &*view] };
        self.view = Some(view);
        Ok(())
    }

    fn set_size(&mut self, width: u32, height: u32) -> (u32, u32) {
        if let Some(v) = &self.view {
            let _: () = unsafe { msg_send![&**v, setFrameSize: Size::of(width, height)] };
        }
        self.preferred_size()
    }

    fn close(&mut self) {
        if let Some(v) = self.view.take() {
            let _: () = unsafe { msg_send![&*v, removeFromSuperview] };
        }
    }
}
