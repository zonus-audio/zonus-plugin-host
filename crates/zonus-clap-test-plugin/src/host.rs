//! The plugin's view of the host: its extensions, and the thread checks every callback makes.

use crate::probe::{self, Counter};
use std::ffi::CStr;
use zonus_clap_sys::*;

#[derive(Clone, Copy)]
pub struct Host(pub *const clap_host);

impl Host {
    pub fn ext<T>(self, id: &CStr) -> Option<&'static T> {
        let h = unsafe { self.0.as_ref()? };
        let p = unsafe { h.get_extension?(self.0, id.as_ptr()) } as *const T;
        unsafe { p.as_ref() }
    }

    fn thread_check(self) -> Option<&'static clap_host_thread_check> {
        self.ext(cstr(CLAP_EXT_THREAD_CHECK))
    }

    /// Counts (and logs) a call made off the main thread. A host without `thread-check` cannot be
    /// checked, which itself counts: this host is expected to offer it.
    pub fn expect_main(self, what: &str) {
        let ok = self
            .thread_check()
            .and_then(|t| t.is_main_thread)
            .is_some_and(|f| unsafe { f(self.0) });
        if !ok {
            self.violation(what, "main");
        }
    }

    pub fn expect_audio(self, what: &str) {
        let ok = self
            .thread_check()
            .and_then(|t| t.is_audio_thread)
            .is_some_and(|f| unsafe { f(self.0) });
        if !ok {
            self.violation(what, "audio");
        }
    }

    fn violation(self, what: &str, thread: &str) {
        probe::bump(Counter::ThreadViolations);
        self.log(
            CLAP_LOG_HOST_MISBEHAVING as clap_log_severity,
            &format!("{what} called off the {thread} thread"),
        );
    }

    pub fn log(self, severity: clap_log_severity, text: &str) {
        if let Some(log) = self
            .ext::<clap_host_log>(cstr(CLAP_EXT_LOG))
            .and_then(|l| l.log)
        {
            let msg = std::ffi::CString::new(text).unwrap_or_default();
            unsafe { log(self.0, severity, msg.as_ptr()) };
        }
    }

    pub fn request_callback(self) {
        if let Some(f) = unsafe { self.0.as_ref() }.and_then(|h| h.request_callback) {
            unsafe { f(self.0) };
        }
    }

    pub fn latency_changed(self) {
        if let Some(f) = self
            .ext::<clap_host_latency>(cstr(CLAP_EXT_LATENCY))
            .and_then(|l| l.changed)
        {
            unsafe { f(self.0) };
        }
    }

    pub fn register_timer(self, period_ms: u32) -> Option<clap_id> {
        let t = self.ext::<clap_host_timer_support>(cstr(CLAP_EXT_TIMER_SUPPORT))?;
        let mut id = CLAP_INVALID_ID;
        unsafe { t.register_timer?(self.0, period_ms, &mut id) }.then_some(id)
    }

    pub fn unregister_timer(self, id: clap_id) {
        if let Some(f) = self
            .ext::<clap_host_timer_support>(cstr(CLAP_EXT_TIMER_SUPPORT))
            .and_then(|t| t.unregister_timer)
        {
            unsafe { f(self.0, id) };
        }
    }

    #[cfg(unix)]
    pub fn register_fd(self, fd: i32) -> bool {
        self.ext::<clap_host_posix_fd_support>(cstr(CLAP_EXT_POSIX_FD_SUPPORT))
            .and_then(|p| p.register_fd)
            .is_some_and(|f| unsafe { f(self.0, fd, CLAP_POSIX_FD_READ) })
    }

    #[cfg(unix)]
    pub fn unregister_fd(self, fd: i32) {
        if let Some(f) = self
            .ext::<clap_host_posix_fd_support>(cstr(CLAP_EXT_POSIX_FD_SUPPORT))
            .and_then(|p| p.unregister_fd)
        {
            unsafe { f(self.0, fd) };
        }
    }

    pub fn request_pool(self, tasks: u32) -> bool {
        self.ext::<clap_host_thread_pool>(cstr(CLAP_EXT_THREAD_POOL))
            .and_then(|p| p.request_exec)
            .is_some_and(|f| unsafe { f(self.0, tasks) })
    }
}
