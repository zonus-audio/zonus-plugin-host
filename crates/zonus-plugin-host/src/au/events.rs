//! A unit's own edits, as its view makes them: `AUEventListener` tells the host of gestures and
//! values (plug-ins made with JUCE send both), delivered on the run loop
//! of the thread that made the instance, the app's main thread.

use super::cf::Unit;
use objc2_core_foundation::{CFRunLoop, CFString, kCFRunLoopDefaultMode};
use std::ffi::c_void;
use std::sync::{Arc, Mutex};
use zonus_plugin_api::{Notification, ParamId};

/// `AudioUnitEvent`, its union's parameter case.
#[repr(C)]
pub(crate) struct UnitEvent {
    kind: u32,
    unit: Unit,
    parameter: u32,
    scope: u32,
    element: u32,
}

const VALUE: u32 = 0; // kAudioUnitEvent_ParameterValueChange
const BEGIN: u32 = 1; // kAudioUnitEvent_BeginParameterChangeGesture
const END: u32 = 2; // kAudioUnitEvent_EndParameterChangeGesture

type Proc = unsafe extern "C" fn(*mut c_void, *mut c_void, *const UnitEvent, u64, f32);

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn AUEventListenerCreate(
        proc_: Proc,
        user: *mut c_void,
        run_loop: *const CFRunLoop,
        mode: *const CFString,
        interval: f32,
        granularity: f32,
        out: *mut *mut c_void,
    ) -> i32;
    fn AUEventListenerAddEventType(
        listener: *mut c_void,
        object: *mut c_void,
        event: *const UnitEvent,
    ) -> i32;
    fn AUListenerDispose(listener: *mut c_void) -> i32;
}

pub(crate) type Pending = Arc<Mutex<Vec<Notification>>>;

unsafe extern "C" fn heard(
    user: *mut c_void,
    _: *mut c_void,
    e: *const UnitEvent,
    _: u64,
    value: f32,
) {
    let (Some(pending), Some(e)) = (
        unsafe { (user as *const Mutex<Vec<Notification>>).as_ref() },
        unsafe { e.as_ref() },
    ) else {
        return;
    };
    let id = ParamId(e.parameter);
    let n = match e.kind {
        BEGIN => Notification::ParamGesture { id, begin: true },
        END => Notification::ParamGesture { id, begin: false },
        VALUE => Notification::ParamValue {
            id,
            value: f64::from(value),
        },
        _ => return,
    };
    if let Ok(mut p) = pending.lock() {
        p.push(n);
    }
}

pub(crate) struct Listener {
    listener: *mut c_void,
    unit: Unit,
    pending: Pending,
}

impl Listener {
    /// Listens on this thread's run loop; `None` when the system refuses.
    pub fn new(unit: Unit, pending: Pending) -> Option<Listener> {
        let mut listener = std::ptr::null_mut();
        let run_loop = CFRunLoop::current()?;
        let st = unsafe {
            AUEventListenerCreate(
                heard,
                Arc::as_ptr(&pending).cast_mut().cast(),
                &*run_loop,
                kCFRunLoopDefaultMode.map_or(std::ptr::null(), |m| m as *const CFString),
                0.0,
                0.0,
                &mut listener,
            )
        };
        (st == 0 && !listener.is_null()).then_some(Listener {
            listener,
            unit,
            pending,
        })
    }

    /// Hears `ids`' gestures and values.
    pub fn watch(&self, ids: impl IntoIterator<Item = u32>) {
        for parameter in ids {
            for kind in [BEGIN, VALUE, END] {
                let e = UnitEvent {
                    kind,
                    unit: self.unit,
                    parameter,
                    scope: 0,
                    element: 0,
                };
                unsafe { AUEventListenerAddEventType(self.listener, std::ptr::null_mut(), &e) };
            }
        }
    }

    pub fn drain(&self, sink: &mut dyn FnMut(Notification)) {
        let taken = self
            .pending
            .lock()
            .map(|mut p| std::mem::take(&mut *p))
            .unwrap_or_default();
        for n in taken {
            sink(n);
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        unsafe { AUListenerDispose(self.listener) };
    }
}
