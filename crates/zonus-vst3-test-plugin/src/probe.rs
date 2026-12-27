//! What the tests read back: counters, and a journal of calls whose order matters.

use std::ffi::{CStr, c_char};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, Debug)]
#[repr(usize)]
pub enum Counter {
    ModuleEntry,
    ModuleExit,
    Processed,
    NotesIn,
    Messages,
    Connections,
    ProcessorsAlive,
    ControllersAlive,
}

const NAMES: [&str; 8] = [
    "module_entry",
    "module_exit",
    "processed",
    "notes_in",
    "messages",
    "connections",
    "processors_alive",
    "controllers_alive",
];

static COUNTERS: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];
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
pub unsafe extern "C" fn zonus_vst3_test_counter(name: *const c_char) -> u64 {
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
pub unsafe extern "C" fn zonus_vst3_test_journal(buffer: *mut c_char, capacity: usize) -> usize {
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
pub extern "C" fn zonus_vst3_test_clear_journal() {
    if let Ok(mut j) = JOURNAL.lock() {
        j.clear();
    }
}
