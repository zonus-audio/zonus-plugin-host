//! What crosses the atom ports, as bytes: the engine's notes as MIDI and back, the transport as
//! a `time:Position` object, `patch:Set` and `patch:Get` objects. Allocation-free: everything is
//! written into the caller's buffers.

use super::urid::map;
use zonus_lv2_sys::atom::ObjectWriter;
use zonus_lv2_sys::*;
use zonus_plugin_api::*;

/// The URIDs the audio thread needs, mapped once off it.
pub(crate) struct Urids {
    pub sequence: u32,
    pub chunk: u32,
    pub midi: u32,
    pub object: u32,
    pub blank: u32,
    pub urid: u32,
    pub patch_set: u32,
    pub patch_get: u32,
    pub property: u32,
    pub value: u32,
    position: u32,
    frame: u32,
    speed: u32,
    bar: u32,
    bar_beat: u32,
    bpm: u32,
    beat: u32,
    beat_unit: u32,
    beats_per_bar: u32,
    long: u32,
    float: u32,
    double: u32,
    int: u32,
}

impl Urids {
    pub fn new() -> Self {
        Self {
            sequence: map(LV2_ATOM__Sequence),
            chunk: map(LV2_ATOM__Chunk),
            midi: map(LV2_MIDI__MidiEvent),
            object: map(LV2_ATOM__Object),
            blank: map(LV2_ATOM__Blank),
            urid: map(LV2_ATOM__URID),
            patch_set: map(LV2_PATCH__Set),
            patch_get: map(LV2_PATCH__Get),
            property: map(LV2_PATCH__property),
            value: map(LV2_PATCH__value),
            position: map(LV2_TIME__Position),
            frame: map(LV2_TIME__frame),
            speed: map(LV2_TIME__speed),
            bar: map(LV2_TIME__bar),
            bar_beat: map(LV2_TIME__barBeat),
            bpm: map(LV2_TIME__beatsPerMinute),
            beat: map(LV2_TIME__beat),
            beat_unit: map(LV2_TIME__beatUnit),
            beats_per_bar: map(LV2_TIME__beatsPerBar),
            long: map(LV2_ATOM__Long),
            float: map(LV2_ATOM__Float),
            double: map(LV2_ATOM__Double),
            int: map(LV2_ATOM__Int),
        }
    }
}

/// An engine event as MIDI 1.0 bytes and their count, or `None` for one that is not MIDI.
pub(crate) fn midi_of(kind: &EventKind) -> Option<([u8; 3], usize)> {
    let vel = |v: f32| (v * 127.0).round().clamp(0.0, 127.0) as u8;
    Some(match *kind {
        EventKind::NoteOn {
            channel,
            key,
            velocity,
            ..
        } => ([0x90 | (channel & 15), key & 127, vel(velocity).max(1)], 3),
        EventKind::NoteOff {
            channel,
            key,
            velocity,
            ..
        } => ([0x80 | (channel & 15), key & 127, vel(velocity)], 3),
        EventKind::Midi { bytes, .. } => {
            let n = if matches!(bytes[0] & 0xf0, 0xc0 | 0xd0) {
                2
            } else {
                3
            };
            (bytes, n)
        }
        _ => return None,
    })
}

/// MIDI bytes as an engine event.
pub(crate) fn event_of(body: &[u8]) -> EventKind {
    let b = |i: usize| body.get(i).copied().unwrap_or(0);
    let (status, ch) = (b(0) & 0xf0, b(0) & 15);
    match status {
        0x90 if b(2) > 0 => EventKind::NoteOn {
            port: 0,
            channel: ch,
            key: b(1),
            velocity: f32::from(b(2)) / 127.0,
            note_id: -1,
        },
        0x80 | 0x90 => EventKind::NoteOff {
            port: 0,
            channel: ch,
            key: b(1),
            velocity: f32::from(b(2)) / 127.0,
            note_id: -1,
        },
        _ => EventKind::Midi {
            port: 0,
            bytes: [b(0), b(1), b(2)],
        },
    }
}

/// The transport the plug-in was last told, to tell it again only when it jumps or changes.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Told {
    playing: bool,
    tempo: f64,
    signature: (u16, u16),
    next_seconds: f64,
}

/// A `time:Position` body for `t` into `buf` (its length), unless `told` says the plug-in
/// already has it by continuation.
pub(crate) fn position(
    u: &Urids,
    told: &mut Option<Told>,
    t: &Transport,
    frames: usize,
    rate: f64,
    buf: &mut [u8],
) -> Option<usize> {
    let now = Told {
        playing: t.playing,
        tempo: t.tempo_bpm,
        signature: t.time_signature,
        next_seconds: t.position_seconds + if t.playing { frames as f64 / rate } else { 0.0 },
    };
    let continues = told.is_some_and(|was| {
        was.playing == now.playing
            && was.tempo == now.tempo
            && was.signature == now.signature
            && (was.next_seconds - t.position_seconds).abs() * rate < 1.0
    });
    *told = Some(now);
    if continues {
        return None;
    }
    let (num, den) = (
        f64::from(t.time_signature.0.max(1)),
        f64::from(t.time_signature.1.max(1)),
    );
    // Quarter notes into the signature's beats.
    let per_quarter = den / 4.0;
    let bar_beats = t.bar_start_beats * per_quarter;
    let mut o = ObjectWriter::new(buf, u.position);
    o.property(
        u.frame,
        u.long,
        &((t.position_seconds * rate).round() as i64).to_ne_bytes(),
    );
    o.property(
        u.speed,
        u.float,
        &(if t.playing { 1.0f32 } else { 0.0 }).to_ne_bytes(),
    );
    o.property(
        u.bar,
        u.long,
        &((bar_beats / num).floor() as i64).to_ne_bytes(),
    );
    o.property(
        u.bar_beat,
        u.float,
        &(((t.position_beats - t.bar_start_beats) * per_quarter) as f32).to_ne_bytes(),
    );
    if t.tempo_bpm > 0.0 {
        o.property(u.bpm, u.float, &(t.tempo_bpm as f32).to_ne_bytes());
    }
    o.property(
        u.beat,
        u.double,
        &(t.position_beats * per_quarter).to_ne_bytes(),
    );
    o.property(u.beat_unit, u.int, &(den as i32).to_ne_bytes());
    o.property(u.beats_per_bar, u.float, &(num as f32).to_ne_bytes());
    Some(o.finish().len())
}

/// A `patch:Set` body (property, value of `kind`) into `buf`: its length.
pub(crate) fn patch_set(
    u: &Urids,
    property: u32,
    kind: u32,
    value: &[u8],
    buf: &mut [u8],
) -> usize {
    let mut o = ObjectWriter::new(buf, u.patch_set);
    o.property(u.property, u.urid, &property.to_ne_bytes());
    o.property(u.value, kind, value);
    o.finish().len()
}

/// A `patch:Get` body (every property) into `buf`: its length.
pub(crate) fn patch_get(u: &Urids, buf: &mut [u8]) -> usize {
    ObjectWriter::new(buf, u.patch_get).finish().len()
}

/// A `patch:Set` body's property and value, if it is one.
pub(crate) fn read_patch_set<'a>(
    u: &Urids,
    otype: u32,
    props: impl Iterator<Item = (u32, u32, &'a [u8])>,
) -> Option<(u32, u32, &'a [u8])> {
    if otype != u.patch_set {
        return None;
    }
    let (mut property, mut value) = (None, None);
    for (key, kind, v) in props {
        if key == u.property && kind == u.urid && v.len() == 4 {
            property = Some(u32::from_ne_bytes(v.try_into().ok()?));
        } else if key == u.value {
            value = Some((kind, v));
        }
    }
    let (kind, v) = value?;
    Some((property?, kind, v))
}
