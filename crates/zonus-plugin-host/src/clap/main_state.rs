//! What an instance keeps for host callbacks that may only come on the main thread: the plugin's
//! timers and file descriptors, the key forwarder and the theme.

use std::ffi::{CString, c_char};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zonus_clap_sys::*;
use zonus_plugin_api::zonus::{ForwardedKey, KeyForwarder};

/// The app's theme as device editors read it (`eu.zonus.theme/1`): the `zonus-theme`
/// JSON, resolved, and a revision that changes whenever it does. Shared by every instance the
/// format creates; after [`HostTheme::set`], tell each Zonus device with `theme_changed`.
#[derive(Clone, Debug, Default)]
pub struct HostTheme(Arc<Mutex<(String, u64)>>);

impl HostTheme {
    pub fn new(json: impl Into<String>) -> Self {
        Self(Arc::new(Mutex::new((json.into(), 1))))
    }

    pub fn set(&self, json: impl Into<String>) {
        let mut t = self.0.lock().unwrap_or_else(|e| e.into_inner());
        t.0 = json.into();
        t.1 += 1;
    }

    pub fn json(&self) -> String {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).0.clone()
    }

    pub fn revision(&self) -> u64 {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).1
    }
}

pub(crate) struct Timer {
    pub id: clap_id,
    pub period: Duration,
    pub due: Instant,
}

#[derive(Default)]
pub(crate) struct MainState {
    pub timers: Vec<Timer>,
    next_timer: clap_id,
    pub fds: Vec<(i32, clap_posix_fd_flags_t)>,
    forwarder: Option<KeyForwarder>,
    theme: Option<HostTheme>,
    theme_cache: CString,
}

impl MainState {
    pub fn new(theme: Option<HostTheme>) -> Self {
        Self {
            theme,
            ..Self::default()
        }
    }

    pub fn register_timer(&mut self, period_ms: u32) -> clap_id {
        let id = self.next_timer;
        self.next_timer += 1;
        // CLAP lets the host pick a coarser period; a zero period would spin.
        let period = Duration::from_millis(u64::from(period_ms.max(1)));
        self.timers.push(Timer {
            id,
            period,
            due: Instant::now() + period,
        });
        id
    }

    pub fn unregister_timer(&mut self, id: clap_id) -> bool {
        let before = self.timers.len();
        self.timers.retain(|t| t.id != id);
        self.timers.len() != before
    }

    /// The timers due at `now`, rescheduled from `now` (a late tick is not followed by a burst).
    pub fn due_timers(&mut self, now: Instant) -> Vec<clap_id> {
        let mut due = Vec::new();
        for t in &mut self.timers {
            if t.due <= now {
                due.push(t.id);
                t.due = now + t.period;
            }
        }
        due
    }

    pub fn next_timer_due(&self) -> Option<Instant> {
        self.timers.iter().map(|t| t.due).min()
    }

    pub fn register_fd(&mut self, fd: i32, flags: clap_posix_fd_flags_t) -> bool {
        if fd < 0 || self.fds.iter().any(|(f, _)| *f == fd) {
            return false;
        }
        self.fds.push((fd, flags));
        true
    }

    pub fn modify_fd(&mut self, fd: i32, flags: clap_posix_fd_flags_t) -> bool {
        self.fds
            .iter_mut()
            .find(|(f, _)| *f == fd)
            .map(|e| e.1 = flags)
            .is_some()
    }

    pub fn unregister_fd(&mut self, fd: i32) -> bool {
        let before = self.fds.len();
        self.fds.retain(|(f, _)| *f != fd);
        self.fds.len() != before
    }

    pub fn set_forwarder(&mut self, f: KeyForwarder) {
        self.forwarder = Some(f);
    }

    pub fn forward_key(&mut self, key: u32, modifiers: u32, text: u32) -> bool {
        self.forwarder.as_mut().is_some_and(|f| {
            f(ForwardedKey {
                key,
                modifiers,
                text,
            })
        })
    }

    /// Valid until the next call: the cache is replaced each time.
    pub fn theme_json(&mut self) -> *const c_char {
        let Some(t) = &self.theme else {
            return std::ptr::null();
        };
        self.theme_cache = CString::new(t.json()).unwrap_or_default();
        self.theme_cache.as_ptr()
    }

    pub fn theme_revision(&self) -> u64 {
        self.theme.as_ref().map_or(0, HostTheme::revision)
    }
}
