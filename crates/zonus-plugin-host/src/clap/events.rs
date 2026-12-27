//! CLAP event lists: the input list the host fills, and the output list the plugin pushes into.

use super::params::{GESTURE_BEGIN, GESTURE_END, ParamTable};
use std::ffi::c_void;
use zonus_clap_sys::*;
use zonus_plugin_api::{Event, EventKind, EventList, ParamId};

/// One event of any kind the host sends, in a slot of fixed size.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) union Slot {
    header: clap_event_header,
    note: clap_event_note,
    midi: clap_event_midi,
    param: clap_event_param_value,
    modulation: clap_event_param_mod,
}

/// The input list, sized once off the audio thread and never grown inside a block. A full list
/// drops the excess and **counts** it: an allocation on the audio thread is a worse outcome than
/// a lost controller message, and a count turns "it sounds odd sometimes" into a number.
pub(crate) struct InputEvents {
    slots: Vec<Slot>,
    len: usize,
    pub dropped: usize,
    api: clap_input_events,
}

fn header(type_: u32, size: usize, time: u32) -> clap_event_header {
    clap_event_header {
        size: size as u32,
        time,
        space_id: CLAP_CORE_EVENT_SPACE_ID,
        type_: type_ as u16,
        flags: 0,
    }
}

unsafe extern "C" fn in_size(l: *const clap_input_events) -> u32 {
    unsafe { (*((*l).ctx as *const InputEvents)).len as u32 }
}

unsafe extern "C" fn in_get(l: *const clap_input_events, i: u32) -> *const clap_event_header {
    let me = unsafe { &*((*l).ctx as *const InputEvents) };
    if (i as usize) < me.len {
        unsafe { &me.slots[i as usize].header }
    } else {
        std::ptr::null()
    }
}

impl InputEvents {
    pub fn with_capacity(n: usize) -> Self {
        let empty = Slot {
            param: clap_event_param_value::default(),
        };
        Self {
            slots: vec![empty; n.max(1)],
            len: 0,
            dropped: 0,
            api: clap_input_events {
                ctx: std::ptr::null_mut(),
                size: Some(in_size),
                get: Some(in_get),
            },
        }
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    pub fn len(&self) -> usize {
        self.len
    }

    fn push(&mut self, s: Slot) {
        if self.len == self.slots.len() {
            self.dropped += 1;
            return;
        }
        self.slots[self.len] = s;
        self.len += 1;
    }

    /// The list as CLAP sees it; valid while `self` is neither moved nor changed.
    pub fn api(&mut self) -> *const clap_input_events {
        self.api.ctx = (self as *mut Self).cast();
        &self.api
    }

    pub fn param_value(&mut self, time: u32, id: clap_id, cookie: usize, value: f64) {
        self.push(Slot {
            param: clap_event_param_value {
                header: header(
                    CLAP_EVENT_PARAM_VALUE,
                    size_of::<clap_event_param_value>(),
                    time,
                ),
                param_id: id,
                cookie: cookie as *mut c_void,
                // -1 is the wildcard: every note, port, channel and key.
                note_id: -1,
                port_index: -1,
                channel: -1,
                key: -1,
                value,
            },
        });
    }

    fn param_mod(&mut self, time: u32, id: clap_id, cookie: usize, amount: f64) {
        self.push(Slot {
            modulation: clap_event_param_mod {
                header: header(
                    CLAP_EVENT_PARAM_MOD,
                    size_of::<clap_event_param_mod>(),
                    time,
                ),
                param_id: id,
                cookie: cookie as *mut c_void,
                note_id: -1,
                port_index: -1,
                channel: -1,
                key: -1,
                amount,
            },
        });
    }

    #[allow(clippy::too_many_arguments)] // the fields of one note event, nothing to group
    fn note(
        &mut self,
        time: u32,
        on: bool,
        port: u16,
        channel: u8,
        key: u8,
        velocity: f32,
        note_id: i32,
    ) {
        let type_ = if on {
            CLAP_EVENT_NOTE_ON
        } else {
            CLAP_EVENT_NOTE_OFF
        };
        self.push(Slot {
            note: clap_event_note {
                header: header(type_, size_of::<clap_event_note>(), time),
                note_id,
                port_index: port as i16,
                channel: i16::from(channel.min(15)),
                key: i16::from(key.min(127)),
                velocity: f64::from(velocity.clamp(0.0, 1.0)),
            },
        });
    }

    fn midi(&mut self, time: u32, port: u16, data: [u8; 3]) {
        self.push(Slot {
            midi: clap_event_midi {
                header: header(CLAP_EVENT_MIDI, size_of::<clap_event_midi>(), time),
                port_index: port,
                data,
            },
        });
    }

    /// One engine event, in the plugin's terms.
    ///
    /// **Notes have dialects, and the port says which.** Note-ons and note-offs become CLAP notes
    /// where the port speaks them (they carry a note id and a float velocity); otherwise MIDI
    /// bytes. Everything else that is MIDI goes as MIDI, the only way to say "pitch bend" or
    /// "CC 74". A port that speaks neither (MIDI 2 only) is sent nothing: MIDI 1 bytes down a
    /// MIDI 2 port is not the honest alternative.
    pub fn push_engine(&mut self, e: &Event, dialects: u32, params: &ParamTable) {
        let clap_notes = dialects & CLAP_NOTE_DIALECT_CLAP != 0;
        let midi = dialects & CLAP_NOTE_DIALECT_MIDI != 0;
        match e.kind {
            EventKind::NoteOn {
                port,
                channel,
                key,
                velocity,
                note_id,
            }
            | EventKind::NoteOff {
                port,
                channel,
                key,
                velocity,
                note_id,
            } => {
                let on = matches!(e.kind, EventKind::NoteOn { .. });
                if clap_notes {
                    self.note(e.time, on, port, channel, key, velocity, note_id);
                } else if midi {
                    let status = if on { 0x90 } else { 0x80 } | (channel & 0x0F);
                    // A note-on of velocity 0 means note-off in MIDI 1, so it is lifted to 1.
                    let v = (velocity.clamp(0.0, 1.0) * 127.0).round() as u8;
                    self.midi(
                        e.time,
                        port,
                        [status, key & 0x7F, if on { v.max(1) } else { v }],
                    );
                }
            }
            EventKind::Midi { port, bytes } => {
                if midi {
                    self.midi(e.time, port, bytes);
                }
            }
            EventKind::ParamValue { id, value } => {
                if let Some(i) = params.index_of(id.0) {
                    self.param_value(e.time, id.0, params.cookies[i], value);
                }
            }
            EventKind::ParamMod { id, amount } => {
                if let Some(i) = params.index_of(id.0) {
                    self.param_mod(e.time, id.0, params.cookies[i], amount);
                }
            }
        }
    }
}

/// What the plugin pushes during one block (or one flush).
pub(crate) struct OutputEvents<'a> {
    pub out: Option<&'a mut EventList>,
    pub params: &'a ParamTable,
    pub frames: u32,
}

unsafe extern "C" fn out_push(l: *const clap_output_events, h: *const clap_event_header) -> bool {
    let me = unsafe { &mut *((*l).ctx as *mut OutputEvents) };
    if let Some(h) = unsafe { h.as_ref() } {
        me.handle(h);
    }
    // Everything is accepted; what is not understood is simply not acted on. `false` would be
    // read by some plugins as "stop sending".
    true
}

impl OutputEvents<'_> {
    pub fn api(&mut self) -> clap_output_events {
        clap_output_events {
            ctx: (self as *mut Self).cast(),
            try_push: Some(out_push),
        }
    }

    fn emit(&mut self, time: u32, kind: EventKind) {
        if let Some(out) = self.out.as_deref_mut() {
            out.push(Event {
                time: time.min(self.frames.saturating_sub(1)),
                kind,
            });
        }
    }

    fn handle(&mut self, h: &clap_event_header) {
        if h.space_id != CLAP_CORE_EVENT_SPACE_ID {
            return;
        }
        let ptr: *const clap_event_header = h;
        match h.type_ as u32 {
            CLAP_EVENT_PARAM_VALUE => {
                let e = unsafe { &*(ptr as *const clap_event_param_value) };
                if let Some(i) = self.params.index_of(e.param_id) {
                    self.params.plugin_set(i, e.value);
                    self.emit(
                        h.time,
                        EventKind::ParamValue {
                            id: ParamId(e.param_id),
                            value: e.value,
                        },
                    );
                }
            }
            t @ (CLAP_EVENT_PARAM_GESTURE_BEGIN | CLAP_EVENT_PARAM_GESTURE_END) => {
                let e = unsafe { &*(ptr as *const clap_event_param_gesture) };
                if let Some(i) = self.params.index_of(e.param_id) {
                    let bit = if t == CLAP_EVENT_PARAM_GESTURE_BEGIN {
                        GESTURE_BEGIN
                    } else {
                        GESTURE_END
                    };
                    self.params.plugin_gesture(i, bit);
                }
            }
            t @ (CLAP_EVENT_NOTE_ON | CLAP_EVENT_NOTE_OFF) => {
                let e = unsafe { &*(ptr as *const clap_event_note) };
                // A wildcard key on the way out has nothing to become: it is dropped rather than
                // turned into note 0, which is a real note somebody would hear. A wildcard
                // channel becomes channel 1 (0 here): MIDI cannot say "every channel".
                if e.key < 0 {
                    return;
                }
                let (port, channel, key) = (
                    e.port_index.max(0) as u16,
                    e.channel.clamp(0, 15) as u8,
                    e.key.min(127) as u8,
                );
                let velocity = e.velocity.clamp(0.0, 1.0) as f32;
                let note_id = e.note_id;
                let kind = if t == CLAP_EVENT_NOTE_ON {
                    EventKind::NoteOn {
                        port,
                        channel,
                        key,
                        velocity,
                        note_id,
                    }
                } else {
                    EventKind::NoteOff {
                        port,
                        channel,
                        key,
                        velocity,
                        note_id,
                    }
                };
                self.emit(h.time, kind);
            }
            CLAP_EVENT_MIDI => {
                let e = unsafe { &*(ptr as *const clap_event_midi) };
                self.emit(
                    h.time,
                    EventKind::Midi {
                        port: e.port_index,
                        bytes: e.data,
                    },
                );
            }
            // Note expressions, chokes, transport, SysEx, MIDI 2: each is a feature of its own,
            // and none is half-implemented here.
            _ => {}
        }
    }
}
