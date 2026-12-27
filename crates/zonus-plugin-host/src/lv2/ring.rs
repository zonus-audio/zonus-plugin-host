//! A single-producer, single-consumer queue of whole messages over zix's lock-free ring: what the
//! audio thread and another thread hand each other without locking or allocating (the worker's
//! requests and answers, the UI's atoms in both directions).

use zonus_lv2_sys::*;

pub(crate) const RING_BYTES: u32 = 1 << 16;
pub(crate) const MAX_MESSAGE: usize = 1 << 13;

pub(crate) struct Ring(*mut ZixRing);
unsafe impl Send for Ring {}
unsafe impl Sync for Ring {}

impl Ring {
    pub fn new() -> Ring {
        Ring(unsafe { zix_ring_new(std::ptr::null_mut(), RING_BYTES) })
    }

    /// One message: its size, then its bytes. All or nothing.
    pub fn write(&self, data: &[u8]) -> bool {
        let size = data.len() as u32;
        if (data.len() > MAX_MESSAGE) || unsafe { zix_ring_write_space(self.0) } < 4 + size {
            return false;
        }
        unsafe {
            zix_ring_write(self.0, (&size as *const u32).cast(), 4);
            zix_ring_write(self.0, data.as_ptr().cast(), size);
        }
        true
    }

    /// One message of two parts (a header and a body), without joining them first.
    pub fn write2(&self, head: &[u8], body: &[u8]) -> bool {
        let size = (head.len() + body.len()) as u32;
        if size as usize > MAX_MESSAGE || unsafe { zix_ring_write_space(self.0) } < 4 + size {
            return false;
        }
        unsafe {
            zix_ring_write(self.0, (&size as *const u32).cast(), 4);
            zix_ring_write(self.0, head.as_ptr().cast(), head.len() as u32);
            zix_ring_write(self.0, body.as_ptr().cast(), body.len() as u32);
        }
        true
    }

    /// The next message into `buf`, or `None` when empty.
    pub fn read<'a>(&self, buf: &'a mut [u8]) -> Option<&'a [u8]> {
        let mut size = 0u32;
        if unsafe { zix_ring_read_space(self.0) } < 4 {
            return None;
        }
        unsafe { zix_ring_read(self.0, (&mut size as *mut u32).cast(), 4) };
        let n = size as usize;
        if n > buf.len() {
            unsafe { zix_ring_skip(self.0, size) };
            return Some(&buf[..0]);
        }
        unsafe { zix_ring_read(self.0, buf.as_mut_ptr().cast(), size) };
        Some(&buf[..n])
    }
}

impl Drop for Ring {
    fn drop(&mut self) {
        unsafe { zix_ring_free(self.0) };
    }
}
