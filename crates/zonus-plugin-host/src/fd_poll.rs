//! The file descriptors plug-in editors ask the host to watch on Linux (CLAP's posix-fd support,
//! VST3's `IRunLoop`), polled without waiting on the main thread at each of its turns.

/// Readable.
pub const READ: u32 = 1;
/// Writable.
pub const WRITE: u32 = 2;
/// An error or a hang-up.
pub const ERROR: u32 = 4;

/// Of `fds` (each with the `READ | WRITE | ERROR` it wants), those ready now, with what they are
/// ready for (an error is always reported).
pub fn ready(fds: &[(i32, u32)]) -> Vec<(i32, u32)> {
    if fds.is_empty() {
        return Vec::new();
    }
    let mut polled: Vec<libc::pollfd> = fds
        .iter()
        .map(|&(fd, want)| libc::pollfd {
            fd,
            events: (if want & READ != 0 { libc::POLLIN } else { 0 })
                | (if want & WRITE != 0 { libc::POLLOUT } else { 0 }),
            revents: 0,
        })
        .collect();
    // SAFETY: a valid array of `polled.len()` pollfds; a zero timeout never blocks.
    let n = unsafe { libc::poll(polled.as_mut_ptr(), polled.len() as libc::nfds_t, 0) };
    if n <= 0 {
        return Vec::new();
    }
    polled
        .iter()
        .filter_map(|p| {
            let mut got = 0;
            if p.revents & libc::POLLIN != 0 {
                got |= READ;
            }
            if p.revents & libc::POLLOUT != 0 {
                got |= WRITE;
            }
            if p.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                got |= ERROR;
            }
            (got != 0).then_some((p.fd, got))
        })
        .collect()
}
