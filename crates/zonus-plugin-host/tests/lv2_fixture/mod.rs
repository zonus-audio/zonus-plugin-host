//! What the LV2 host's tests share: the test plug-in installed per test, a block on an audio
//! thread of its own, its probe's journal.

#![allow(dead_code)]

use crate::common::*;
use std::path::PathBuf;
use zonus_plugin_api::*;
use zonus_plugin_host::lv2::*;

pub const GAIN: ParamId = ParamId(5);
pub const MODE: ParamId = ParamId(6);
pub const INVERT: ParamId = ParamId(7);
pub const FRAMES: usize = 64;
pub const URI: &str = "urn:zonus:test:lv2";

pub struct Fixture {
    pub bundle: PathBuf,
    pub probe: Probe,
}

impl Fixture {
    pub fn new(test: &str) -> Fixture {
        let bundle = installed_lv2(&temp_dir(test), "zonus-test");
        let probe = Probe::open(&bundle.join(lv2_test_plugin().file_name().unwrap()));
        probe.lv2_clear_journal();
        Fixture { bundle, probe }
    }

    pub fn open(&self) -> Lv2Instance {
        let desc = Lv2Format::scan_file(&self.bundle).unwrap().remove(0);
        Lv2Format::new().instantiate_lv2(&desc).unwrap()
    }

    /// Journal lines that start with `prefix`.
    pub fn lines(&self, prefix: &str) -> Vec<String> {
        self.probe
            .lv2_journal()
            .into_iter()
            .filter(|l| l.starts_with(prefix))
            .collect()
    }
}

pub fn spec() -> ProcessSpec {
    ProcessSpec {
        sample_rate: 48000.0,
        min_frames: 1,
        max_frames: FRAMES as u32,
    }
}

/// One block on an audio thread of its own: main output, output events.
pub fn block(
    p: &mut Box<dyn PluginProcessor>,
    input: &[f32],
    side: &[f32],
    events: &[Event],
    transport: Transport,
) -> (Vec<[f32; 2]>, EventList) {
    std::thread::scope(|s| {
        s.spawn(|| {
            let (l, r) = (
                input.to_vec(),
                input.iter().map(|x| -x).collect::<Vec<f32>>(),
            );
            let main_in: [&[f32]; 2] = [&l, &r];
            let side_in: [&[f32]; 1] = [side];
            let inputs = [
                PortBuffers { channels: &main_in },
                PortBuffers { channels: &side_in },
            ];
            let (mut ol, mut or) = (vec![9.0f32; input.len()], vec![9.0f32; input.len()]);
            let mut ev_out = EventList::with_capacity(64);
            {
                let mut out_ch: [&mut [f32]; 2] = [&mut ol, &mut or];
                let mut outputs = [PortBuffersMut {
                    channels: &mut out_ch,
                }];
                let mut ev_in = EventList::with_capacity(64);
                for e in events {
                    ev_in.push(*e);
                }
                let mut io = ProcessIo {
                    frames: input.len(),
                    steady_time: 0,
                    transport: &transport,
                    inputs: &inputs,
                    outputs: &mut outputs,
                    events_in: &ev_in,
                    events_out: &mut ev_out,
                };
                p.process(&mut io);
            }
            (
                ol.iter().zip(or.iter()).map(|(a, b)| [*a, *b]).collect(),
                ev_out,
            )
        })
        .join()
        .unwrap()
    })
}

pub fn quiet() -> Transport {
    Transport::default()
}

pub fn ramp() -> Vec<f32> {
    (0..FRAMES).map(|i| i as f32 / FRAMES as f32).collect()
}

pub fn notifications(i: &mut Lv2Instance) -> Vec<Notification> {
    let mut seen = Vec::new();
    i.drain_notifications(&mut |n| seen.push(n));
    seen
}
