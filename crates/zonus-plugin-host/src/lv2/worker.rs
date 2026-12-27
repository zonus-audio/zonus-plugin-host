//! `worker:schedule`: work a plug-in asks for in `run` happens on a thread of its own, and the
//! answers come back at the end of a later `run`. Both directions go through zix's lock-free
//! rings ([`super::ring`]), so the audio thread neither locks nor allocates; it only wakes the
//! worker.

use super::ring::{MAX_MESSAGE, Ring};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::{JoinHandle, Thread};
use zonus_lv2_sys::*;

pub(crate) struct Shared {
    requests: Ring,
    responses: Ring,
    /// The plug-in's handle and worker interface, set once it is instantiated.
    handle: AtomicPtr<c_void>,
    iface: AtomicPtr<LV2_Worker_Interface>,
    stop: AtomicBool,
    thread: OnceLock<Thread>,
}

/// The worker of one plug-in instance.
pub(crate) struct Worker {
    shared: Arc<Shared>,
    schedule: Box<LV2_Worker_Schedule>,
    thread: Option<JoinHandle<()>>,
}

unsafe extern "C" fn schedule_work(
    handle: LV2_Worker_Schedule_Handle,
    size: u32,
    data: *const c_void,
) -> LV2_Worker_Status {
    let s = unsafe { &*(handle as *const Shared) };
    if s.iface.load(Ordering::Acquire).is_null() {
        return LV2_WORKER_ERR_UNKNOWN;
    }
    let bytes = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), size as usize) };
    if !s.requests.write(bytes) {
        return LV2_WORKER_ERR_NO_SPACE;
    }
    if let Some(t) = s.thread.get() {
        t.unpark();
    }
    LV2_WORKER_SUCCESS
}

unsafe extern "C" fn respond(
    handle: LV2_Worker_Respond_Handle,
    size: u32,
    data: *const c_void,
) -> LV2_Worker_Status {
    let s = unsafe { &*(handle as *const Shared) };
    let bytes = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), size as usize) };
    if s.responses.write(bytes) {
        LV2_WORKER_SUCCESS
    } else {
        LV2_WORKER_ERR_NO_SPACE
    }
}

impl Worker {
    pub fn new() -> Worker {
        let shared = Arc::new(Shared {
            requests: Ring::new(),
            responses: Ring::new(),
            handle: AtomicPtr::new(std::ptr::null_mut()),
            iface: AtomicPtr::new(std::ptr::null_mut()),
            stop: AtomicBool::new(false),
            thread: OnceLock::new(),
        });
        let schedule = Box::new(LV2_Worker_Schedule {
            handle: Arc::as_ptr(&shared).cast_mut().cast(),
            schedule_work: Some(schedule_work),
        });
        Worker {
            shared,
            schedule,
            thread: None,
        }
    }

    /// The `worker:schedule` feature's data.
    pub fn schedule_feature(&self) -> *const LV2_Worker_Schedule {
        &*self.schedule
    }

    /// Starts the thread once the plug-in exists and answers to `worker:interface`.
    pub fn start(&mut self, handle: LV2_Handle, iface: *const LV2_Worker_Interface) {
        if iface.is_null() || self.thread.is_some() {
            return;
        }
        let s = Arc::clone(&self.shared);
        s.handle.store(handle, Ordering::Release);
        let t = std::thread::Builder::new()
            .name("zonus-lv2-worker".into())
            .spawn(move || {
                let mut buf = vec![0u8; MAX_MESSAGE];
                while !s.stop.load(Ordering::Acquire) {
                    while let Some(msg) = s.requests.read(&mut buf) {
                        let iface = unsafe { &*s.iface.load(Ordering::Acquire) };
                        if let Some(work) = iface.work {
                            unsafe {
                                work(
                                    s.handle.load(Ordering::Acquire),
                                    Some(respond),
                                    Arc::as_ptr(&s).cast_mut().cast(),
                                    msg.len() as u32,
                                    msg.as_ptr().cast(),
                                )
                            };
                        }
                    }
                    std::thread::park();
                }
            })
            .expect("the LV2 worker thread starts");
        let _ = self.shared.thread.set(t.thread().clone());
        // Published last: `schedule_work` refuses until here, so nothing waits on a thread that
        // is not there.
        self.shared.iface.store(iface.cast_mut(), Ordering::Release);
        self.thread = Some(t);
    }

    /// A buffer for [`deliver`](Self::deliver), allocated once, off the audio thread.
    pub fn scratch() -> Vec<u8> {
        vec![0; MAX_MESSAGE]
    }

    /// Hands the plug-in its answers; on the audio thread (the one consumer), after `run`.
    pub fn deliver(&self, handle: LV2_Handle, scratch: &mut [u8]) {
        let iface = self.shared.iface.load(Ordering::Acquire);
        if iface.is_null() {
            return;
        }
        let iface = unsafe { &*iface };
        let mut any = false;
        while let Some(msg) = self.shared.responses.read(scratch) {
            any = true;
            if let Some(f) = iface.work_response {
                unsafe { f(handle, msg.len() as u32, msg.as_ptr().cast()) };
            }
        }
        if any && let Some(end) = iface.end_run {
            unsafe { end(handle) };
        }
    }

    /// Stops the thread; the plug-in may then be freed.
    pub fn stop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            t.thread().unpark();
            let _ = t.join();
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop();
    }
}
