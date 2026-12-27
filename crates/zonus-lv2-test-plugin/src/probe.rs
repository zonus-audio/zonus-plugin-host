//! What the tests read back: counters, and a journal of calls whose order matters.

use std::ffi::{CStr, CString, c_char};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, Debug)]
#[repr(usize)]
pub enum Counter {
    Instantiated,
    Alive,
    Runs,
    NotesIn,
    WorkerRuns,
    UiAlive,
    UiIdle,
}

const NAMES: [&str; 7] = [
    "instantiated",
    "alive",
    "runs",
    "notes_in",
    "worker_runs",
    "ui_alive",
    "ui_idle",
];

static COUNTERS: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];
static JOURNAL: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub fn bump(c: Counter) {
    COUNTERS[c as usize].fetch_add(1, Ordering::SeqCst);
}

pub fn drop_one(c: Counter) {
    COUNTERS[c as usize].fetch_sub(1, Ordering::SeqCst);
}

pub fn journal(line: impl Into<String>) {
    if let Ok(mut j) = JOURNAL.lock() {
        j.push(line.into());
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn zonus_lv2_test_counter(name: *const c_char) -> u64 {
    if name.is_null() {
        return u64::MAX;
    }
    let name = unsafe { CStr::from_ptr(name) }.to_string_lossy();
    NAMES
        .iter()
        .position(|n| *n == name)
        .map_or(u64::MAX, |i| COUNTERS[i].load(Ordering::SeqCst))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn zonus_lv2_test_journal(buffer: *mut c_char, capacity: usize) -> usize {
    let text = JOURNAL.lock().map(|j| j.join("\n")).unwrap_or_default();
    if !buffer.is_null() && capacity > 0 {
        let n = text.len().min(capacity - 1);
        unsafe {
            std::ptr::copy_nonoverlapping(text.as_ptr(), buffer.cast(), n);
            *buffer.add(n) = 0;
        }
    }
    text.len()
}

#[unsafe(no_mangle)]
pub extern "C" fn zonus_lv2_test_clear_journal() {
    if let Ok(mut j) = JOURNAL.lock() {
        j.clear();
    }
}

static FILE: Mutex<Option<CString>> = Mutex::new(None);

/// The file the plug-in uses, when it was given one.
pub fn file() -> Option<CString> {
    FILE.lock().ok()?.clone()
}

/// Gives the plug-in (every instance of this copy) a file to use.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zonus_lv2_test_set_file(path: *const c_char) {
    if let (Ok(mut f), false) = (FILE.lock(), path.is_null()) {
        *f = Some(unsafe { CStr::from_ptr(path) }.to_owned());
    }
}
