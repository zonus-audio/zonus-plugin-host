//! The atom helpers the LV2 headers define inline (`lv2/atom/util.h`, `forge.h`), which bindgen
//! cannot bind: walking a sequence, and writing one into a port buffer without allocating.

use crate::*;
use std::mem::size_of;

/// An atom body's size rounded up to the 64-bit boundary atoms are packed on.
pub const fn pad_size(size: u32) -> u32 {
    (size + 7) & !7
}

/// The events of a sequence, in order: `(frames, type, body bytes)`.
///
/// # Safety
/// `seq` points at a valid sequence of `atom.size` body bytes.
pub unsafe fn sequence_events<'a>(
    seq: *const LV2_Atom_Sequence,
) -> impl Iterator<Item = (i64, u32, &'a [u8])> {
    let total = unsafe { (*seq).atom.size } as usize;
    let body = unsafe { (seq as *const u8).add(size_of::<LV2_Atom>()) };
    let mut off = size_of::<LV2_Atom_Sequence_Body>();
    std::iter::from_fn(move || {
        if off + size_of::<LV2_Atom_Event>() > total {
            return None;
        }
        let ev = unsafe { &*(body.add(off) as *const LV2_Atom_Event) };
        let size = ev.body.size as usize;
        if off + size_of::<LV2_Atom_Event>() + size > total {
            return None;
        }
        let data = unsafe {
            std::slice::from_raw_parts(body.add(off + size_of::<LV2_Atom_Event>()), size)
        };
        off += size_of::<LV2_Atom_Event>() + pad_size(ev.body.size) as usize;
        Some((unsafe { ev.time.frames }, ev.body.type_, data))
    })
}

/// Writes a sequence into a port buffer the host owns (`capacity` bytes, 8-aligned).
pub struct SequenceWriter {
    buf: *mut u8,
    capacity: usize,
    used: usize,
}

impl SequenceWriter {
    /// Starts an empty sequence of frame-timed events.
    ///
    /// # Safety
    /// `buf` is valid for `capacity` bytes, 8-aligned, and nothing else writes it meanwhile.
    pub unsafe fn new(buf: *mut u8, capacity: usize, sequence_type: u32) -> Self {
        let head = size_of::<LV2_Atom_Sequence>();
        assert!(capacity >= head);
        unsafe {
            *(buf as *mut LV2_Atom_Sequence) = LV2_Atom_Sequence {
                atom: LV2_Atom {
                    size: size_of::<LV2_Atom_Sequence_Body>() as u32,
                    type_: sequence_type,
                },
                body: LV2_Atom_Sequence_Body { unit: 0, pad: 0 },
            };
        }
        Self {
            buf,
            capacity,
            used: head,
        }
    }

    /// Appends one event; `false` when it does not fit.
    pub fn push(&mut self, frames: i64, kind: u32, body: &[u8]) -> bool {
        self.push_with(frames, kind, body.len(), |dst| dst.copy_from_slice(body))
    }

    /// Appends one event of `size` body bytes that `fill` writes in place.
    pub fn push_with(
        &mut self,
        frames: i64,
        kind: u32,
        size: usize,
        fill: impl FnOnce(&mut [u8]),
    ) -> bool {
        let need = size_of::<LV2_Atom_Event>() + pad_size(size as u32) as usize;
        if self.used + need > self.capacity {
            return false;
        }
        unsafe {
            let ev = self.buf.add(self.used);
            *(ev as *mut LV2_Atom_Event) = LV2_Atom_Event {
                time: LV2_Atom_Event__bindgen_ty_1 { frames },
                body: LV2_Atom {
                    size: size as u32,
                    type_: kind,
                },
            };
            let data = ev.add(size_of::<LV2_Atom_Event>());
            std::ptr::write_bytes(data, 0, pad_size(size as u32) as usize);
            fill(std::slice::from_raw_parts_mut(data, size));
            (*(self.buf as *mut LV2_Atom_Sequence)).atom.size += need as u32;
        }
        self.used += need;
        true
    }
}

/// An object atom's body being built: `(key, value type, value bytes)` properties after the
/// object header (`LV2_Atom_Object_Body`). Writes into a caller's fixed buffer.
pub struct ObjectWriter<'a> {
    buf: &'a mut [u8],
    used: usize,
}

impl<'a> ObjectWriter<'a> {
    pub fn new(buf: &'a mut [u8], otype: u32) -> Self {
        let head = size_of::<LV2_Atom_Object_Body>();
        buf[..4].copy_from_slice(&0u32.to_ne_bytes());
        buf[4..8].copy_from_slice(&otype.to_ne_bytes());
        Self { buf, used: head }
    }

    /// Adds a property; `false` when it does not fit.
    pub fn property(&mut self, key: u32, kind: u32, value: &[u8]) -> bool {
        let need = 16 + pad_size(value.len() as u32) as usize;
        if self.used + need > self.buf.len() {
            return false;
        }
        let p = &mut self.buf[self.used..self.used + need];
        p.fill(0);
        p[0..4].copy_from_slice(&key.to_ne_bytes());
        p[8..12].copy_from_slice(&(value.len() as u32).to_ne_bytes());
        p[12..16].copy_from_slice(&kind.to_ne_bytes());
        p[16..16 + value.len()].copy_from_slice(value);
        self.used += need;
        true
    }

    /// The object body written so far.
    pub fn finish(self) -> &'a [u8] {
        &self.buf[..self.used]
    }
}

/// The properties of an object atom's body: `(key, value type, value bytes)`.
pub fn object_properties(body: &[u8]) -> (u32, impl Iterator<Item = (u32, u32, &[u8])>) {
    let otype = body
        .get(4..8)
        .map_or(0, |b| u32::from_ne_bytes(b.try_into().unwrap()));
    let mut off = size_of::<LV2_Atom_Object_Body>();
    let props = std::iter::from_fn(move || {
        let head = body.get(off..off + 16)?;
        let key = u32::from_ne_bytes(head[0..4].try_into().unwrap());
        let size = u32::from_ne_bytes(head[8..12].try_into().unwrap());
        let kind = u32::from_ne_bytes(head[12..16].try_into().unwrap());
        let value = body.get(off + 16..off + 16 + size as usize)?;
        off += 16 + pad_size(size) as usize;
        Some((key, kind, value))
    });
    (otype, props)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_written_sequence_reads_back() {
        let mut buf = vec![0u64; 64];
        let mut w = unsafe { SequenceWriter::new(buf.as_mut_ptr().cast(), 512, 7) };
        assert!(w.push(3, 9, &[0x90, 60, 100]));
        assert!(w.push(5, 10, &[1, 2, 3, 4, 5, 6, 7, 8, 9]));
        let got: Vec<(i64, u32, Vec<u8>)> = unsafe { sequence_events(buf.as_ptr().cast()) }
            .map(|(t, k, b)| (t, k, b.to_vec()))
            .collect();
        assert_eq!(
            got,
            vec![(3, 9, vec![0x90, 60, 100]), (5, 10, (1..=9).collect())]
        );
    }

    #[test]
    fn a_full_sequence_refuses() {
        let mut buf = vec![0u64; 6];
        let mut w = unsafe { SequenceWriter::new(buf.as_mut_ptr().cast(), 48, 7) };
        assert!(w.push(0, 9, &[1, 2, 3]));
        assert!(!w.push(1, 9, &[1, 2, 3]));
    }

    #[test]
    fn object_properties_round_trip() {
        let mut buf = [0u8; 128];
        let mut o = ObjectWriter::new(&mut buf, 42);
        assert!(o.property(1, 2, &120.0f32.to_ne_bytes()));
        assert!(o.property(3, 4, &7i64.to_ne_bytes()));
        let body = o.finish().to_vec();
        let (otype, props) = object_properties(&body);
        let props: Vec<_> = props.map(|(k, t, v)| (k, t, v.to_vec())).collect();
        assert_eq!(otype, 42);
        assert_eq!(props[0], (1, 2, 120.0f32.to_ne_bytes().to_vec()));
        assert_eq!(props[1], (3, 4, 7i64.to_ne_bytes().to_vec()));
    }
}
