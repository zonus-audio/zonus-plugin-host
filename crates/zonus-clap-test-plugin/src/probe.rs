//! What the tests read back: counters, and a journal of calls whose order matters.

use std::ffi::{CStr, c_char};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Counter {
    EntryInit,
    EntryDeinit,
    ThreadViolations,
    TimerTicks,
    FdReads,
    PoolTasks,
    OnMainThread,
    ThemeChanged,
    Flushes,
    Processed,
    Created,
    Destroyed,
    /// The last block's `song_pos_beats` (fixed point) as the notes plugin read it, as `u64` bits.
    TransportBeats,
    /// The last block's `transport/1` fields as the notes plugin read them, each as `f64` bits;
    /// NaN's when the host offered none or the struct was not this call's.
    ExactBeats,
    ExactSeconds,
    ExactBarStart,
    ExactLoopStart,
    ExactLoopEnd,
}

const NAMES: [&str; 18] = [
    "entry_init",
    "entry_deinit",
    "thread_violations",
    "timer_ticks",
    "fd_reads",
    "pool_tasks",
    "on_main_thread",
    "theme_changed",
    "flushes",
    "processed",
    "created",
    "destroyed",
    "transport_beats",
    "exact_beats_bits",
    "exact_seconds_bits",
    "exact_bar_start_bits",
    "exact_loop_start_bits",
    "exact_loop_end_bits",
];

static COUNTERS: [AtomicU64; 18] = [const { AtomicU64::new(0) }; 18];
static JOURNAL: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub fn bump(c: Counter) {
    COUNTERS[c as usize].fetch_add(1, Ordering::SeqCst);
}

pub fn add(c: Counter, n: u64) {
    COUNTERS[c as usize].fetch_add(n, Ordering::SeqCst);
}

/// A value rather than a count: what the last block saw.
pub fn set(c: Counter, v: u64) {
    COUNTERS[c as usize].store(v, Ordering::SeqCst);
}

/// Main-thread calls only: the audio thread never writes the journal (it would lock).
pub fn journal(line: String) {
    if let Ok(mut j) = JOURNAL.lock() {
        j.push(line);
    }
}

/// A counter by name (`thread_violations`, `timer_ticks`, …); `u64::MAX` for an unknown name.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zonus_test_plugin_counter(name: *const c_char) -> u64 {
    if name.is_null() {
        return u64::MAX;
    }
    let name = unsafe { CStr::from_ptr(name) }.to_string_lossy();
    NAMES
        .iter()
        .position(|n| *n == name)
        .map_or(u64::MAX, |i| COUNTERS[i].load(Ordering::SeqCst))
}

/// The journal, one call per line, copied into `buffer` (NUL-terminated, truncated to `capacity`).
/// Returns the full length in bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn zonus_test_plugin_journal(buffer: *mut c_char, capacity: usize) -> usize {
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

/// Clears the journal (counters keep counting; tests compare before and after).
#[unsafe(no_mangle)]
pub extern "C" fn zonus_test_plugin_clear_journal() {
    if let Ok(mut j) = JOURNAL.lock() {
        j.clear();
    }
}
