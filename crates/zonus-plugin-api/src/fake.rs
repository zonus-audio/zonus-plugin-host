//! A fake plugin and format for engine tests, playing the role `tests/FakePlugin.h` plays in the
//! C++ suite.
//!
//! [`FakeGain`] is a stereo gain with a sample-accurate `gain` parameter, an optional sidechain
//! input it ignores, MIDI thru, and an optional fixed latency (a pure delay), so tests can check
//! parameter timing, event routing and latency compensation. [`FakeGain::with_zonus`] adds the
//! Zonus device extension with presets and a gain-reduction reading.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::zonus::*;
use crate::*;

pub const GAIN: ParamId = ParamId(0);
pub const GAIN_KEY: &str = "gain";

/// The descriptor [`FakeFormat`] lists for the fake gain.
pub fn gain_descriptor() -> PluginDescriptor {
    PluginDescriptor {
        format: Format::Fake,
        id: "fake.gain".into(),
        name: "Fake Gain".into(),
        vendor: "Zonus tests".into(),
        version: "1".into(),
        features: vec!["audio-effect".into()],
        description: String::new(),
        path: PathBuf::from("/fake/gain"),
    }
}

pub struct FakeGain {
    descriptor: PluginDescriptor,
    gain: Arc<AtomicU64>,
    latency: u32,
    sidechain: bool,
    zonus: Option<FakeZonus>,
    pending: Vec<Notification>,
    active: bool,
}

impl FakeGain {
    pub fn new() -> Self {
        Self {
            descriptor: gain_descriptor(),
            gain: Arc::new(AtomicU64::new(1.0f64.to_bits())),
            latency: 0,
            sidechain: false,
            zonus: None,
            pending: Vec::new(),
            active: false,
        }
    }

    pub fn with_latency(mut self, frames: u32) -> Self {
        self.latency = frames;
        self
    }

    pub fn with_sidechain(mut self) -> Self {
        self.sidechain = true;
        self
    }

    pub fn with_zonus(mut self) -> Self {
        self.zonus = Some(FakeZonus::default());
        self
    }

    /// Changes the latency the way a real plugin would: it asks for a restart.
    pub fn set_latency(&mut self, frames: u32) {
        self.latency = frames;
        self.pending.push(Notification::LatencyChanged);
        self.pending.push(Notification::RestartRequested);
    }
}

impl Default for FakeGain {
    fn default() -> Self {
        Self::new()
    }
}

struct FakeGainProcessor {
    gain: Arc<AtomicU64>,
    current: f64,
    /// One delay line per output channel, preallocated at activation.
    delay: Vec<VecDeque<f32>>,
}

impl PluginProcessor for FakeGainProcessor {
    fn process(&mut self, io: &mut ProcessIo<'_>) -> ProcessStatus {
        let frames = io.frames;
        let events = io.events_in.as_slice();
        let mut next = 0;
        let main_in = &io.inputs[0];
        let main_out = &mut io.outputs[0];
        for i in 0..frames {
            while next < events.len() && events[next].time as usize <= i {
                match events[next].kind {
                    EventKind::ParamValue { id, value } if id == GAIN => {
                        self.current = value;
                        self.gain.store(value.to_bits(), Ordering::Relaxed);
                    }
                    _ => {}
                }
                next += 1;
            }
            for (ch, out) in main_out.channels.iter_mut().enumerate() {
                let x = main_in.channels.get(ch).map_or(0.0, |c| c[i]) * self.current as f32;
                let line = &mut self.delay[ch];
                if line.capacity() == 0 {
                    out[i] = x;
                } else {
                    line.push_back(x);
                    out[i] = line.pop_front().unwrap_or(0.0);
                }
            }
        }
        for e in events {
            if matches!(
                e.kind,
                EventKind::NoteOn { .. } | EventKind::NoteOff { .. } | EventKind::Midi { .. }
            ) {
                io.events_out.push(*e);
            }
        }
        ProcessStatus::Continue
    }

    fn reset(&mut self) {
        for line in &mut self.delay {
            let n = line.len();
            line.clear();
            line.extend(std::iter::repeat_n(0.0, n));
        }
    }
}

impl PluginInstance for FakeGain {
    fn descriptor(&self) -> &PluginDescriptor {
        &self.descriptor
    }

    fn audio_ports(&self) -> AudioPortLayout {
        let main = |name: &str| AudioPort {
            name: name.into(),
            channels: 2,
            main: true,
            sidechain: false,
        };
        let mut inputs = vec![main("In")];
        if self.sidechain {
            inputs.push(AudioPort {
                name: "Sidechain".into(),
                channels: 2,
                main: false,
                sidechain: true,
            });
        }
        AudioPortLayout {
            inputs,
            outputs: vec![main("Out")],
        }
    }

    fn note_ports(&self) -> NotePorts {
        NotePorts {
            inputs: 1,
            outputs: 1,
        }
    }

    fn params(&self) -> Vec<ParamInfo> {
        vec![ParamInfo {
            id: GAIN,
            key: GAIN_KEY.into(),
            name: "Gain".into(),
            module: String::new(),
            min: 0.0,
            max: 2.0,
            default: 1.0,
            flags: ParamFlags {
                automatable: true,
                ..Default::default()
            },
        }]
    }

    fn param_value(&self, id: ParamId) -> Option<f64> {
        (id == GAIN).then(|| f64::from_bits(self.gain.load(Ordering::Relaxed)))
    }

    fn format_param(&self, _id: ParamId, value: f64) -> String {
        format!("{value:.2}")
    }

    fn parse_param(&self, id: ParamId, text: &str) -> Option<f64> {
        (id == GAIN).then(|| text.trim().parse().ok()).flatten()
    }

    fn set_param(&mut self, id: ParamId, value: f64) {
        if id == GAIN {
            self.gain.store(value.to_bits(), Ordering::Relaxed);
        }
    }

    fn latency_frames(&self) -> u32 {
        self.latency
    }

    fn tail_frames(&self) -> Option<u32> {
        Some(self.latency)
    }

    fn activate(&mut self, spec: &ProcessSpec) -> PluginResult<Box<dyn PluginProcessor>> {
        if self.active {
            return Err(PluginError::Refused("already active".into()));
        }
        if spec.max_frames == 0 {
            return Err(PluginError::Refused("max_frames 0".into()));
        }
        self.active = true;
        let n = self.latency as usize;
        let delay = (0..2)
            .map(|_| {
                if n == 0 {
                    VecDeque::new()
                } else {
                    let mut q = VecDeque::with_capacity(n + 1);
                    q.extend(std::iter::repeat_n(0.0, n));
                    q
                }
            })
            .collect();
        let current = f64::from_bits(self.gain.load(Ordering::Relaxed));
        Ok(Box::new(FakeGainProcessor {
            gain: self.gain.clone(),
            current,
            delay,
        }))
    }

    fn deactivate(&mut self, _processor: Box<dyn PluginProcessor>) {
        self.active = false;
    }

    fn save_state(&mut self) -> PluginResult<PluginState> {
        let gain = f64::from_bits(self.gain.load(Ordering::Relaxed));
        Ok(PluginState::new().with(PluginState::DATA, format!("gain={gain}")))
    }

    fn load_state(&mut self, state: &PluginState) -> PluginResult<()> {
        let text = std::str::from_utf8(state.require(PluginState::DATA)?)
            .map_err(|e| PluginError::BadState(e.to_string()))?;
        let value: f64 = text
            .strip_prefix("gain=")
            .and_then(|v| v.parse().ok())
            .ok_or_else(|| PluginError::BadState(format!("not a fake gain state: {text:?}")))?;
        self.gain.store(value.to_bits(), Ordering::Relaxed);
        Ok(())
    }

    fn editor(&mut self) -> Option<&mut dyn PluginEditor> {
        None
    }

    fn zonus(&mut self) -> Option<&mut dyn ZonusDevice> {
        self.zonus.as_mut().map(|z| z as &mut dyn ZonusDevice)
    }

    fn drain_notifications(&mut self, sink: &mut dyn FnMut(Notification)) {
        for n in self.pending.drain(..) {
            sink(n);
        }
    }
}

/// The Zonus extension of the fake: two factory presets, user presets in memory, −3 dB of gain
/// reduction, no mini view.
#[derive(Default)]
pub struct FakeZonus {
    user: Vec<Preset>,
    forwarder: Option<KeyForwarder>,
}

impl FakeZonus {
    /// Sends a key the way an editor would when it does not handle it.
    pub fn forward_key(&mut self, key: ForwardedKey) -> bool {
        self.forwarder.as_mut().is_some_and(|f| f(key))
    }
}

impl ZonusDevice for FakeZonus {
    fn persistent_id(&self) -> &str {
        "fake.gain"
    }

    fn factory_presets(&self) -> Vec<Preset> {
        vec![
            Preset {
                name: "Unity".into(),
                description: None,
                tags: vec![],
                values: vec![(GAIN_KEY.into(), 1.0)],
            },
            Preset {
                name: "Half".into(),
                description: Some("Half the level.".into()),
                tags: vec!["quiet".into()],
                values: vec![(GAIN_KEY.into(), 0.5)],
            },
        ]
    }

    fn user_presets(&self) -> Vec<Preset> {
        self.user.clone()
    }

    fn save_user_preset(&mut self, name: &str) -> bool {
        self.user.retain(|p| p.name != name);
        self.user.push(Preset {
            name: name.into(),
            description: None,
            tags: vec![],
            values: vec![(GAIN_KEY.into(), 1.0)],
        });
        true
    }

    fn delete_user_preset(&mut self, name: &str) -> bool {
        let before = self.user.len();
        self.user.retain(|p| p.name != name);
        self.user.len() != before
    }

    fn tag_vocabulary(&self) -> Vec<TagGroup> {
        vec![TagGroup {
            id: "character".into(),
            name: "Character".into(),
            tags: vec![("quiet".into(), "Quiet".into())],
        }]
    }

    fn gain_reduction_db(&self) -> Option<f32> {
        Some(-3.0)
    }

    fn sidechain_inputs(&self) -> Vec<SidechainInput> {
        Vec::new()
    }

    fn has_mini_view(&self) -> bool {
        false
    }

    fn mini_view_is_live(&self) -> bool {
        false
    }

    fn render_mini_view(&mut self, _: &mut [u8], _: u32, _: u32, _: usize, _: u32) -> bool {
        false
    }

    fn mini_view_handle_at(&self, _: u32, _: u32, _: i32, _: i32) -> Option<u32> {
        None
    }

    fn mini_view_drag_to(&self, _: u32, _: u32, _: u32, _: i32, _: i32) -> Vec<(String, f64)> {
        Vec::new()
    }

    fn set_key_forwarder(&mut self, forwarder: KeyForwarder) {
        self.forwarder = Some(forwarder);
    }
}

/// A format that lists the fake gain and instantiates it.
pub struct FakeFormat;

impl PluginFormat for FakeFormat {
    fn format(&self) -> Format {
        Format::Fake
    }

    fn scan(&self, _paths: &[PathBuf]) -> Vec<PluginResult<PluginDescriptor>> {
        vec![Ok(gain_descriptor())]
    }

    fn instantiate(&self, descriptor: &PluginDescriptor) -> PluginResult<Box<dyn PluginInstance>> {
        if descriptor.id == "fake.gain" {
            Ok(Box::new(FakeGain::new()))
        } else {
            Err(PluginError::NotFound(descriptor.id.clone()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEC: ProcessSpec = ProcessSpec {
        sample_rate: 48_000.0,
        min_frames: 1,
        max_frames: 64,
    };

    /// Runs one block of `frames` ones through `p` with `events`; returns output channel 0.
    fn run(p: &mut dyn PluginProcessor, frames: usize, events: &[Event]) -> (Vec<f32>, EventList) {
        let ones = vec![1.0f32; frames];
        let ins_ch: [&[f32]; 2] = [&ones, &ones];
        let inputs = [PortBuffers { channels: &ins_ch }];
        let mut l = vec![0.0f32; frames];
        let mut r = vec![0.0f32; frames];
        let mut outs_ch: [&mut [f32]; 2] = [&mut l, &mut r];
        let mut outputs = [PortBuffersMut {
            channels: &mut outs_ch,
        }];
        let mut events_in = EventList::with_capacity(16);
        events.iter().for_each(|e| assert!(events_in.push(*e)));
        let mut events_out = EventList::with_capacity(16);
        let transport = Transport::default();
        let mut io = ProcessIo {
            frames,
            steady_time: 0,
            transport: &transport,
            inputs: &inputs,
            outputs: &mut outputs,
            events_in: &events_in,
            events_out: &mut events_out,
        };
        assert_eq!(p.process(&mut io), ProcessStatus::Continue);
        (l, events_out)
    }

    #[test]
    fn parameter_changes_are_sample_accurate() {
        let mut g = FakeGain::new();
        let mut p = g.activate(&SPEC).unwrap();
        let ev = Event {
            time: 3,
            kind: EventKind::ParamValue {
                id: GAIN,
                value: 0.5,
            },
        };
        let (out, _) = run(p.as_mut(), 6, &[ev]);
        assert_eq!(out, vec![1.0, 1.0, 1.0, 0.5, 0.5, 0.5]);
        assert_eq!(
            g.param_value(GAIN),
            Some(0.5),
            "the instance sees the value the block applied"
        );
    }

    #[test]
    fn latency_is_a_pure_delay() {
        let mut g = FakeGain::new().with_latency(4);
        assert_eq!(g.latency_frames(), 4);
        let mut p = g.activate(&SPEC).unwrap();
        let (out, _) = run(p.as_mut(), 6, &[]);
        assert_eq!(out, vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0]);
    }

    #[test]
    fn midi_passes_through_and_params_do_not() {
        let mut g = FakeGain::new();
        let mut p = g.activate(&SPEC).unwrap();
        let note = Event {
            time: 1,
            kind: EventKind::NoteOn {
                port: 0,
                channel: 0,
                key: 60,
                velocity: 0.8,
                note_id: -1,
            },
        };
        let param = Event {
            time: 2,
            kind: EventKind::ParamValue {
                id: GAIN,
                value: 1.0,
            },
        };
        let (_, out) = run(p.as_mut(), 4, &[note, param]);
        assert_eq!(out.as_slice(), &[note]);
    }

    #[test]
    fn state_round_trips_and_rejects_garbage() {
        let mut g = FakeGain::new();
        let state = PluginState::new().with("data", "gain=0.25");
        g.load_state(&state).unwrap();
        assert_eq!(g.save_state().unwrap(), state);
        g.load_state(&state.clone().with("later", "unknown"))
            .expect("a part it does not know is ignored");
        for bad in [
            PluginState::new(),
            PluginState::new().with("data", ""),
            PluginState::new().with("data", "nonsense"),
            PluginState::new().with("other", "gain=0.5"),
        ] {
            assert!(matches!(g.load_state(&bad), Err(PluginError::BadState(_))));
            assert_eq!(g.param_value(GAIN), Some(0.25), "refused: left as it was");
        }
    }

    #[test]
    fn activation_is_exclusive_and_latency_change_asks_for_restart() {
        let mut g = FakeGain::new();
        let p = g.activate(&SPEC).unwrap();
        assert!(g.activate(&SPEC).is_err());
        g.deactivate(p);
        g.set_latency(10);
        let mut got = Vec::new();
        g.drain_notifications(&mut |n| got.push(n));
        assert_eq!(
            got,
            vec![Notification::LatencyChanged, Notification::RestartRequested]
        );
    }

    #[test]
    fn zonus_extension_is_reachable_and_absent_by_default() {
        assert!(FakeGain::new().zonus().is_none());
        let mut g = FakeGain::new().with_zonus();
        let z = g.zonus().unwrap();
        assert_eq!(z.factory_presets().len(), 2);
        assert!(z.save_user_preset("Mine") && z.delete_user_preset("Mine"));
        assert_eq!(z.gain_reduction_db(), Some(-3.0));
    }

    #[test]
    fn a_parameter_set_from_the_main_thread_is_read_back_and_text_parses() {
        let mut g = FakeGain::new();
        g.set_param(GAIN, 0.25);
        assert_eq!(g.param_value(GAIN), Some(0.25));
        assert_eq!(g.parse_param(GAIN, " 1.5 "), Some(1.5));
        assert_eq!(g.parse_param(GAIN, "loud"), None);
    }

    #[test]
    fn the_format_lists_and_builds_the_fake() {
        let f = FakeFormat;
        let found: Vec<_> = f.scan(&[]).into_iter().map(|r| r.unwrap()).collect();
        assert_eq!(found, vec![gain_descriptor()]);
        assert_eq!(f.instantiate(&found[0]).unwrap().params()[0].key, GAIN_KEY);
    }
}
