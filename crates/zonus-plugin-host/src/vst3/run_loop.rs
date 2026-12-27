//! VST3's `Linux::IRunLoop`, which a plug-in's editor asks of its `IPlugFrame` on Linux to have its
//! file descriptors watched and its timers run on the host's main thread (JUCE-based editors draw
//! and take input only through it). One registry for the process, on the main thread, pumped at
//! every VST3 instance's main-thread turn.

use std::cell::RefCell;
use std::time::{Duration, Instant};
use vst3::ComPtr;
use vst3::Steinberg::Linux::*;
use vst3::Steinberg::*;

struct Timer {
    handler: ComPtr<ITimerHandler>,
    every: Duration,
    due: Instant,
}

#[derive(Default)]
struct Registry {
    handlers: Vec<(ComPtr<IEventHandler>, FileDescriptor)>,
    timers: Vec<Timer>,
}

thread_local! {
    static REGISTRY: RefCell<Registry> = RefCell::new(Registry::default());
}

/// A pointer the plug-in lends, held with a reference of our own.
fn hold<I: vst3::Interface>(p: *mut I) -> Option<ComPtr<I>> {
    // SAFETY: the plug-in passes a live interface; `ComRef` borrows it and `to_com_ptr` adds a
    // reference, released when the registry lets it go.
    unsafe { vst3::ComRef::from_raw(p) }.map(|r| r.to_com_ptr())
}

pub fn register_event_handler(handler: *mut IEventHandler, fd: FileDescriptor) -> tresult {
    let Some(h) = hold(handler) else {
        return kInvalidArgument;
    };
    REGISTRY.with_borrow_mut(|r| r.handlers.push((h, fd)));
    kResultOk
}

pub fn unregister_event_handler(handler: *mut IEventHandler) -> tresult {
    REGISTRY.with_borrow_mut(|r| r.handlers.retain(|(h, _)| h.as_ptr() != handler));
    kResultOk
}

pub fn register_timer(handler: *mut ITimerHandler, ms: TimerInterval) -> tresult {
    let Some(h) = hold(handler) else {
        return kInvalidArgument;
    };
    let every = Duration::from_millis(ms.max(1));
    REGISTRY.with_borrow_mut(|r| {
        r.timers.push(Timer {
            handler: h,
            every,
            due: Instant::now() + every,
        })
    });
    kResultOk
}

pub fn unregister_timer(handler: *mut ITimerHandler) -> tresult {
    REGISTRY.with_borrow_mut(|r| r.timers.retain(|t| t.handler.as_ptr() != handler));
    kResultOk
}

/// The ready descriptors' handlers and the due timers called, outside the registry's borrow (a
/// handler may register or unregister). A late timer is rescheduled from now, not caught up.
pub fn pump() {
    let (ready, due) = REGISTRY.with_borrow_mut(|r| {
        let watched: Vec<(i32, u32)> = r
            .handlers
            .iter()
            .map(|(_, fd)| (*fd, crate::fd_poll::READ))
            .collect();
        let fds: Vec<i32> = crate::fd_poll::ready(&watched)
            .into_iter()
            .map(|(fd, _)| fd)
            .collect();
        let ready: Vec<(ComPtr<IEventHandler>, FileDescriptor)> = r
            .handlers
            .iter()
            .filter(|(_, fd)| fds.contains(fd))
            .cloned()
            .collect();
        let now = Instant::now();
        let due: Vec<ComPtr<ITimerHandler>> = r
            .timers
            .iter_mut()
            .filter(|t| t.due <= now)
            .map(|t| {
                t.due = now + t.every;
                t.handler.clone()
            })
            .collect();
        (ready, due)
    });
    for (h, fd) in ready {
        unsafe { h.onFDIsSet(fd) };
    }
    for t in due {
        unsafe { t.onTimer() };
    }
}
