//! `process`: the gain (sample-accurate parameter events, a sidechain when the switch is on, the
//! peak reported back) and the note doubler (every note again an octave up, the tempo as CC 20).

use crate::plugin::{GAIN, INTERNAL, Kind, MODE, PEAK, Plugin};
use crate::probe::{self, Counter};
use zonus_clap_sys::*;

/// Applies one parameter event; returns whether it was one of ours.
pub fn apply_param(me: &Plugin, header: *const clap_event_header) -> bool {
    let h = unsafe { &*header };
    if h.space_id != CLAP_CORE_EVENT_SPACE_ID || h.type_ != CLAP_EVENT_PARAM_VALUE as u16 {
        return false;
    }
    let e = unsafe { &*(header as *const clap_event_param_value) };
    match e.param_id {
        GAIN => me.gain.set(e.value.clamp(0.0, 2.0)),
        // Stepped: the plugin holds the rounded value, which is what the host must show.
        MODE => me.mode.set(e.value.round().clamp(0.0, 1.0)),
        INTERNAL => me.internal.set(e.value),
        _ => return false,
    }
    true
}

fn events(list: *const clap_input_events) -> impl Iterator<Item = *const clap_event_header> {
    let l = unsafe { &*list };
    let n = unsafe { l.size.map_or(0, |f| f(list)) };
    (0..n).map(move |i| unsafe { l.get.map_or(std::ptr::null(), |f| f(list, i)) })
}

fn push(out: *const clap_output_events, header: *const clap_event_header) {
    let o = unsafe { &*out };
    if let Some(f) = o.try_push {
        unsafe { f(out, header) };
    }
}

pub unsafe extern "C" fn process(
    p: *const clap_plugin,
    process: *const clap_process,
) -> clap_process_status {
    let me = unsafe { Plugin::get(p) };
    me.host.expect_audio("process");
    probe::bump(Counter::Processed);
    let pr = unsafe { &*process };
    match me.kind {
        Kind::Notes => notes(me, pr),
        _ => gain(me, pr),
    }
}

fn gain(me: &Plugin, pr: &clap_process) -> clap_process_status {
    if pr.audio_inputs_count < 2 || pr.audio_outputs_count < 1 {
        return CLAP_PROCESS_ERROR as clap_process_status;
    }
    let frames = pr.frames_count as usize;
    let input = unsafe { &*pr.audio_inputs };
    let side = unsafe { &*pr.audio_inputs.add(1) };
    let output = unsafe { &*pr.audio_outputs };
    if input.channel_count != 2 || side.channel_count != 2 || output.channel_count != 2 {
        return CLAP_PROCESS_ERROR as clap_process_status;
    }
    let mut pending = events(pr.in_events).peekable();
    let mut peak = 0.0f32;
    for i in 0..frames {
        while let Some(&e) = pending.peek() {
            if e.is_null() || unsafe { (*e).time } as usize > i {
                break;
            }
            apply_param(me, e);
            pending.next();
        }
        let g = me.gain.get() as f32;
        let with_side = me.mode.get() >= 0.5;
        for ch in 0..2 {
            let x = unsafe { *(*input.data32.add(ch)).add(i) };
            let s = if with_side {
                unsafe { *(*side.data32.add(ch)).add(i) }
            } else {
                0.0
            };
            let y = (x + s) * g;
            unsafe { *(*output.data32.add(ch)).add(i) = y };
            peak = peak.max(y.abs());
        }
    }
    me.peak.set(peak as f64);
    let report = clap_event_param_value {
        header: clap_event_header {
            size: size_of::<clap_event_param_value>() as u32,
            time: pr.frames_count.saturating_sub(1),
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            type_: CLAP_EVENT_PARAM_VALUE as u16,
            flags: 0,
        },
        param_id: PEAK,
        cookie: std::ptr::null_mut(),
        note_id: -1,
        port_index: -1,
        channel: -1,
        key: -1,
        value: peak as f64,
    };
    push(pr.out_events, &report.header);
    // Four tasks a block, counted in exec; the host may run them anywhere, but all before
    // request_exec returns.
    me.host.request_pool(4);
    CLAP_PROCESS_CONTINUE as clap_process_status
}

fn note_event(
    time: u32,
    type_: u32,
    port: i16,
    channel: i16,
    key: i16,
    velocity: f64,
) -> clap_event_note {
    clap_event_note {
        header: clap_event_header {
            size: size_of::<clap_event_note>() as u32,
            time,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            type_: type_ as u16,
            flags: 0,
        },
        note_id: -1,
        port_index: port,
        channel,
        key,
        velocity,
    }
}

/// What the block's transport said of the position, both ways: CLAP's fixed point and, when the host
/// wrote it for this call, `transport/1`'s `double`.
fn note_positions(me: &Plugin, pr: &clap_process) {
    let Some(t) = (unsafe { pr.transport.as_ref() }) else {
        return;
    };
    probe::set(Counter::TransportBeats, t.song_pos_beats as u64);
    let exact = unsafe { me.exact_transport.as_ref() }
        .filter(|e| pr.steady_time >= 0 && e.steady_time == pr.steady_time);
    for (counter, field) in [
        (Counter::ExactBeats, exact.map(|e| e.song_pos_beats)),
        (Counter::ExactSeconds, exact.map(|e| e.song_pos_seconds)),
        (Counter::ExactBarStart, exact.map(|e| e.bar_start_beats)),
        (Counter::ExactLoopStart, exact.map(|e| e.loop_start_beats)),
        (Counter::ExactLoopEnd, exact.map(|e| e.loop_end_beats)),
    ] {
        probe::set(counter, field.unwrap_or(f64::NAN).to_bits());
    }
}

fn notes(me: &Plugin, pr: &clap_process) -> clap_process_status {
    note_positions(me, pr);
    if let Some(t) = unsafe { pr.transport.as_ref() }
        && t.flags & CLAP_TRANSPORT_HAS_TEMPO != 0
    {
        {
            let cc = clap_event_midi {
                header: clap_event_header {
                    size: size_of::<clap_event_midi>() as u32,
                    time: 0,
                    space_id: CLAP_CORE_EVENT_SPACE_ID,
                    type_: CLAP_EVENT_MIDI as u16,
                    flags: 0,
                },
                port_index: 0,
                data: [0xB0, 20, t.tempo.clamp(0.0, 127.0) as u8],
            };
            push(pr.out_events, &cc.header);
        }
    }
    for e in events(pr.in_events) {
        let Some(h) = (unsafe { e.as_ref() }) else {
            continue;
        };
        if h.space_id != CLAP_CORE_EVENT_SPACE_ID {
            continue;
        }
        match h.type_ as u32 {
            CLAP_EVENT_NOTE_ON | CLAP_EVENT_NOTE_OFF => {
                let n = unsafe { &*(e as *const clap_event_note) };
                push(pr.out_events, e);
                if n.key >= 0 && n.key + 12 <= 127 {
                    let up = note_event(
                        h.time,
                        h.type_ as u32,
                        n.port_index,
                        n.channel,
                        n.key + 12,
                        n.velocity,
                    );
                    push(pr.out_events, &up.header);
                }
            }
            CLAP_EVENT_MIDI => push(pr.out_events, e),
            _ => {}
        }
    }
    CLAP_PROCESS_CONTINUE as clap_process_status
}
