//! A VST3 class ID as text: 32 upper-case hexadecimal digits, the same on every system.
//!
//! The SDK writes an ID as four 32-bit numbers, and lays them out as 16 bytes in two ways. On macOS
//! and Linux each number is stored from its highest byte. On Windows the bytes are a COM `GUID`:
//! one 32-bit and two 16-bit fields, stored from their lowest byte, then eight plain bytes. The text
//! has the bytes of macOS and Linux.

use std::ffi::c_char;
use vst3::Steinberg::TUID;

/// How a system lays a class ID out in memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ByteOrder {
    /// macOS and Linux: the order of the text.
    Plain,
    /// Windows: a COM `GUID`.
    Guid,
}

impl ByteOrder {
    /// This system's.
    pub const HERE: ByteOrder = if cfg!(windows) {
        ByteOrder::Guid
    } else {
        ByteOrder::Plain
    };

    /// Between this order and the plain one; the same step leads both ways.
    fn swapped(self, mut cid: TUID) -> TUID {
        if self == ByteOrder::Guid {
            cid[0..4].reverse();
            cid[4..6].reverse();
            cid[6..8].reverse();
        }
        cid
    }
}

/// The text of a class ID whose bytes are in `order`.
pub fn cid_text(cid: &TUID, order: ByteOrder) -> String {
    order
        .swapped(*cid)
        .iter()
        .map(|b| format!("{:02X}", *b as u8))
        .collect()
}

/// The class ID of a text, its bytes in `order`. `None` when it is not 32 hexadecimal digits.
pub fn cid_from_text(text: &str, order: ByteOrder) -> Option<TUID> {
    if text.len() != 32 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut cid: TUID = [0; 16];
    for (i, b) in cid.iter_mut().enumerate() {
        *b = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).ok()? as c_char;
    }
    Some(order.swapped(cid))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The class ID the SDK would write as `0x01234567, 0x89ABCDEF, 0x02468ACE, 0x13579BDF`.
    const TEXT: &str = "0123456789ABCDEF02468ACE13579BDF";
    const PLAIN: [u8; 16] = [
        0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF, 0x02, 0x46, 0x8A, 0xCE, 0x13, 0x57, 0x9B,
        0xDF,
    ];
    /// The same ID in a Windows binary: the GUID {01234567-89AB-CDEF-0246-8ACE13579BDF}.
    const WINDOWS: [u8; 16] = [
        0x67, 0x45, 0x23, 0x01, 0xAB, 0x89, 0xEF, 0xCD, 0x02, 0x46, 0x8A, 0xCE, 0x13, 0x57, 0x9B,
        0xDF,
    ];

    #[test]
    fn one_class_has_one_text_whatever_the_system() {
        let tuid = |b: [u8; 16]| b.map(|b| b as c_char);
        assert_eq!(cid_text(&tuid(PLAIN), ByteOrder::Plain), TEXT);
        assert_eq!(cid_text(&tuid(WINDOWS), ByteOrder::Guid), TEXT);
        assert_eq!(cid_from_text(TEXT, ByteOrder::Plain), Some(tuid(PLAIN)));
        assert_eq!(cid_from_text(TEXT, ByteOrder::Guid), Some(tuid(WINDOWS)));
        // The bindings lay an ID out as this system's SDK does.
        let here = vst3::uid(0x01234567, 0x89ABCDEF, 0x02468ACE, 0x13579BDF);
        assert_eq!(cid_text(&here, ByteOrder::HERE), TEXT);
        assert_eq!(cid_from_text(TEXT, ByteOrder::HERE), Some(here));
    }

    #[test]
    fn what_is_not_a_class_id_is_refused() {
        for bad in [
            "",
            "0123",
            "0123456789ABCDEF02468ACE13579BDF00",
            "+123456789ABCDEF02468ACE13579BDF",
            "G123456789ABCDEF02468ACE13579BDF",
            "\u{e9}\u{e9}23456789ABCDEF02468ACE1357",
        ] {
            assert_eq!(cid_from_text(bad, ByteOrder::Plain), None, "{bad:?}");
        }
    }
}
