//! Thread identity for CLAP's thread checks: a small number per thread, so it fits an atomic.

use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static ID: u64 = NEXT.fetch_add(1, Ordering::Relaxed);
}

/// This thread's id; never 0, which means "no thread".
pub fn current() -> u64 {
    ID.with(|id| *id)
}
