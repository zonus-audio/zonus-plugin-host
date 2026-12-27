//! Block events and the fixed-capacity list that carries them.

use crate::ParamId;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EventKind {
    NoteOn {
        port: u16,
        channel: u8,
        key: u8,
        velocity: f32,
        note_id: i32,
    },
    NoteOff {
        port: u16,
        channel: u8,
        key: u8,
        velocity: f32,
        note_id: i32,
    },
    /// Any other short MIDI 1.0 message (CC, pitch bend, aftertouch, program change).
    Midi {
        port: u16,
        bytes: [u8; 3],
    },
    ParamValue {
        id: ParamId,
        value: f64,
    },
    /// A modulation offset on top of the parameter's value, where the format has one (CLAP).
    ParamMod {
        id: ParamId,
        amount: f64,
    },
}

/// An event at `time` frames into the block.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Event {
    pub time: u32,
    pub kind: EventKind,
}

/// A preallocated, fixed-capacity event list. Pushing never allocates; a full list refuses and
/// counts the refusal so the host can report it instead of losing events silently.
#[derive(Debug, Clone)]
pub struct EventList {
    events: Vec<Event>,
    capacity: usize,
    dropped: usize,
}

impl EventList {
    /// Allocates once, here, off the audio thread.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            events: Vec::with_capacity(capacity),
            capacity,
            dropped: 0,
        }
    }

    /// Returns `false` (and counts it) when full.
    pub fn push(&mut self, event: Event) -> bool {
        if self.events.len() == self.capacity {
            self.dropped += 1;
            return false;
        }
        self.events.push(event);
        true
    }

    /// Stable sort by time, for producers that push out of order. Allocation-free.
    pub fn sort_by_time(&mut self) {
        // Insertion sort: lists are short and mostly sorted, and `sort_by` may allocate.
        for i in 1..self.events.len() {
            let mut j = i;
            while j > 0 && self.events[j - 1].time > self.events[j].time {
                self.events.swap(j - 1, j);
                j -= 1;
            }
        }
    }

    pub fn clear(&mut self) {
        self.events.clear();
        self.dropped = 0;
    }

    pub fn as_slice(&self) -> &[Event] {
        &self.events
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// Events refused since the last [`clear`](Self::clear).
    pub fn dropped(&self) -> usize {
        self.dropped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(time: u32) -> Event {
        Event {
            time,
            kind: EventKind::ParamValue {
                id: ParamId(0),
                value: 0.0,
            },
        }
    }

    #[test]
    fn full_list_refuses_and_counts() {
        let mut l = EventList::with_capacity(2);
        assert!(l.push(ev(0)) && l.push(ev(1)));
        assert!(!l.push(ev(2)));
        assert_eq!((l.len(), l.dropped()), (2, 1));
    }

    #[test]
    fn sort_is_stable_and_never_grows_the_buffer() {
        let mut l = EventList::with_capacity(8);
        for (t, v) in [(5, 1.0), (1, 2.0), (5, 3.0), (0, 4.0)] {
            l.push(Event {
                time: t,
                kind: EventKind::ParamValue {
                    id: ParamId(0),
                    value: v,
                },
            });
        }
        let cap = l.events.capacity();
        l.sort_by_time();
        let got: Vec<(u32, f64)> = l
            .as_slice()
            .iter()
            .map(|e| match e.kind {
                EventKind::ParamValue { value, .. } => (e.time, value),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(got, vec![(0, 4.0), (1, 2.0), (5, 1.0), (5, 3.0)]);
        assert_eq!(l.events.capacity(), cap);
    }
}
