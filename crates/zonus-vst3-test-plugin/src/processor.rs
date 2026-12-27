//! The audio module: out = (main + sidechain when the switch is on) × gain, sample-accurately,
//! with the peak reported back as an output parameter change.

use crate::probe::{self, Counter};
use crate::util::copy_wstring;
use std::ffi::{CStr, c_void};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use vst3::{Class, ComPtr, ComRef, uid};

pub const GAIN: ParamID = 0;
pub const MODE: ParamID = 1;
pub const HIDDEN: ParamID = 2;
pub const PEAK: ParamID = 3;
pub const LATENCY: u32 = 7;
pub const TAIL: u32 = 100;

pub struct Atomic(AtomicU64);

impl Atomic {
    pub fn new(v: f64) -> Self {
        Self(AtomicU64::new(v.to_bits()))
    }
    pub fn get(&self) -> f64 {
        f64::from_bits(self.0.load(Ordering::Relaxed))
    }
    pub fn set(&self, v: f64) {
        self.0.store(v.to_bits(), Ordering::Relaxed)
    }
}

pub struct Processor {
    /// Normalised values, as VST3 carries them. Gain's plain range is 0..2.
    gain: Atomic,
    mode: Atomic,
    hidden: Atomic,
    active: AtomicBool,
    side_active: AtomicBool,
    host: Mutex<Option<ComPtr<IHostApplication>>>,
    peer: Mutex<Option<ComPtr<IConnectionPoint>>>,
}

// The host pointers are only touched on the main thread.
unsafe impl Send for Processor {}
unsafe impl Sync for Processor {}

impl Class for Processor {
    type Interfaces = (IComponent, IAudioProcessor, IConnectionPoint);
}

impl Processor {
    pub const CID: TUID = uid(0x5A6F6E75, 0x73565354, 0x50726F63, 0x00000001);

    pub fn new() -> Self {
        probe::bump(Counter::ProcessorsAlive);
        Self {
            gain: Atomic::new(0.5),
            mode: Atomic::new(0.0),
            hidden: Atomic::new(0.0),
            active: AtomicBool::new(false),
            side_active: AtomicBool::new(false),
            host: Mutex::new(None),
            peer: Mutex::new(None),
        }
    }

    /// Tells the controller something, through a message the host allocates.
    fn send(&self, id: &CStr, value: i64) {
        let host = self.host.lock().unwrap().clone();
        let peer = self.peer.lock().unwrap().clone();
        let (Some(host), Some(peer)) = (host, peer) else {
            return;
        };
        let mut cid = IMessage_iid();
        let mut iid = IMessage_iid();
        let mut obj: *mut c_void = std::ptr::null_mut();
        if unsafe { host.createInstance(&mut cid, &mut iid, &mut obj) } != kResultOk
            || obj.is_null()
        {
            return;
        }
        let Some(msg) = (unsafe { ComPtr::from_raw(obj as *mut IMessage) }) else {
            return;
        };
        unsafe {
            msg.setMessageID(id.as_ptr());
            if let Some(attrs) = ComRef::from_raw(msg.getAttributes()) {
                attrs.setInt(c"value".as_ptr(), value);
            }
            peer.notify(msg.as_ptr());
        }
    }
}

pub fn IMessage_iid() -> TUID {
    let g = <IMessage as vst3::Interface>::IID;
    g.map(|b| b as std::ffi::c_char)
}

impl Drop for Processor {
    fn drop(&mut self) {
        probe::drop_one(Counter::ProcessorsAlive);
    }
}

impl IPluginBaseTrait for Processor {
    unsafe fn initialize(&self, context: *mut FUnknown) -> tresult {
        let host = unsafe { ComRef::from_raw(context) }.and_then(|c| c.cast::<IHostApplication>());
        *self.host.lock().unwrap() = host;
        probe::journal("processor.initialize");
        kResultOk
    }

    unsafe fn terminate(&self) -> tresult {
        *self.host.lock().unwrap() = None;
        probe::journal("processor.terminate");
        kResultOk
    }
}

impl IComponentTrait for Processor {
    unsafe fn getControllerClassId(&self, class_id: *mut TUID) -> tresult {
        unsafe { *class_id = crate::controller::Controller::CID };
        kResultOk
    }

    unsafe fn setIoMode(&self, _mode: IoMode) -> tresult {
        kResultOk
    }

    unsafe fn getBusCount(&self, media: MediaType, dir: BusDirection) -> i32 {
        match (media as MediaTypes, dir as BusDirections) {
            (MediaTypes_::kAudio, BusDirections_::kInput) => 2,
            (MediaTypes_::kAudio, BusDirections_::kOutput) => 1,
            (MediaTypes_::kEvent, BusDirections_::kInput) => 1,
            _ => 0,
        }
    }

    unsafe fn getBusInfo(
        &self,
        media: MediaType,
        dir: BusDirection,
        index: i32,
        bus: *mut BusInfo,
    ) -> tresult {
        let bus = unsafe { &mut *bus };
        let (name, kind, channels, default_active) =
            match (media as MediaTypes, dir as BusDirections, index) {
                (MediaTypes_::kAudio, BusDirections_::kInput, 0) => {
                    ("Main In", BusTypes_::kMain, 2, true)
                }
                (MediaTypes_::kAudio, BusDirections_::kInput, 1) => {
                    ("Sidechain", BusTypes_::kAux, 2, false)
                }
                (MediaTypes_::kAudio, BusDirections_::kOutput, 0) => {
                    ("Main Out", BusTypes_::kMain, 2, true)
                }
                (MediaTypes_::kEvent, BusDirections_::kInput, 0) => {
                    ("Notes", BusTypes_::kMain, 16, true)
                }
                _ => return kInvalidArgument,
            };
        bus.mediaType = media;
        bus.direction = dir;
        bus.channelCount = channels;
        copy_wstring(name, &mut bus.name);
        bus.busType = kind as BusType;
        bus.flags = if default_active {
            BusInfo_::BusFlags_::kDefaultActive as u32
        } else {
            0
        };
        kResultOk
    }

    unsafe fn getRoutingInfo(&self, _: *mut RoutingInfo, _: *mut RoutingInfo) -> tresult {
        kNotImplemented
    }

    unsafe fn activateBus(
        &self,
        media: MediaType,
        dir: BusDirection,
        index: i32,
        state: TBool,
    ) -> tresult {
        if media as MediaTypes == MediaTypes_::kAudio
            && dir as BusDirections == BusDirections_::kInput
            && index == 1
        {
            self.side_active.store(state != 0, Ordering::Relaxed);
        }
        kResultOk
    }

    unsafe fn setActive(&self, state: TBool) -> tresult {
        self.active.store(state != 0, Ordering::Relaxed);
        probe::journal(format!("processor.setActive {}", state != 0));
        if state != 0 {
            self.send(c"activated", i64::from(LATENCY));
        }
        kResultOk
    }

    unsafe fn setState(&self, state: *mut IBStream) -> tresult {
        let Some(s) = (unsafe { ComRef::from_raw(state) }) else {
            return kInvalidArgument;
        };
        let mut buf = [0u8; 28];
        let mut got = 0;
        // Small reads: a host must serve them all.
        let mut at = 0;
        while at < buf.len() {
            let mut n = 0;
            let want = (buf.len() - at).min(5) as i32;
            if unsafe { s.read(buf[at..].as_mut_ptr().cast(), want, &mut n) } != kResultOk || n <= 0
            {
                break;
            }
            at += n as usize;
            got = at;
        }
        if got != buf.len() || &buf[..4] != b"ZV3C" {
            return kResultFalse;
        }
        let f = |i: usize| f64::from_le_bytes(buf[4 + i * 8..12 + i * 8].try_into().unwrap());
        self.gain.set(f(0));
        self.mode.set(f(1));
        self.hidden.set(f(2));
        kResultOk
    }

    unsafe fn getState(&self, state: *mut IBStream) -> tresult {
        let Some(s) = (unsafe { ComRef::from_raw(state) }) else {
            return kInvalidArgument;
        };
        let mut bytes = b"ZV3C".to_vec();
        for v in [self.gain.get(), self.mode.get(), self.hidden.get()] {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        for chunk in bytes.chunks(3) {
            let mut n = 0;
            if unsafe { s.write(chunk.as_ptr() as *mut c_void, chunk.len() as i32, &mut n) }
                != kResultOk
                || n != chunk.len() as i32
            {
                return kResultFalse;
            }
        }
        kResultOk
    }
}

impl IConnectionPointTrait for Processor {
    unsafe fn connect(&self, other: *mut IConnectionPoint) -> tresult {
        *self.peer.lock().unwrap() = unsafe { ComRef::from_raw(other) }.map(|r| r.to_com_ptr());
        probe::bump(Counter::Connections);
        kResultOk
    }

    unsafe fn disconnect(&self, _other: *mut IConnectionPoint) -> tresult {
        *self.peer.lock().unwrap() = None;
        kResultOk
    }

    unsafe fn notify(&self, _message: *mut IMessage) -> tresult {
        kResultOk
    }
}

impl IAudioProcessorTrait for Processor {
    unsafe fn setBusArrangements(
        &self,
        ins: *mut SpeakerArrangement,
        n_in: i32,
        outs: *mut SpeakerArrangement,
        n_out: i32,
    ) -> tresult {
        if n_in != 2 || n_out != 1 {
            return kResultFalse;
        }
        let ok = unsafe {
            *ins == SpeakerArr::kStereo
                && *ins.add(1) == SpeakerArr::kStereo
                && *outs == SpeakerArr::kStereo
        };
        if ok { kResultTrue } else { kResultFalse }
    }

    unsafe fn getBusArrangement(
        &self,
        dir: BusDirection,
        index: i32,
        arr: *mut SpeakerArrangement,
    ) -> tresult {
        let ok = match dir as BusDirections {
            BusDirections_::kInput => index < 2,
            BusDirections_::kOutput => index < 1,
            _ => false,
        };
        if !ok {
            return kInvalidArgument;
        }
        unsafe { *arr = SpeakerArr::kStereo };
        kResultOk
    }

    unsafe fn canProcessSampleSize(&self, size: i32) -> tresult {
        if size == SymbolicSampleSizes_::kSample32 as i32 {
            kResultOk
        } else {
            kNotImplemented
        }
    }

    unsafe fn getLatencySamples(&self) -> u32 {
        LATENCY
    }

    unsafe fn setupProcessing(&self, setup: *mut ProcessSetup) -> tresult {
        let s = unsafe { &*setup };
        probe::journal(format!(
            "processor.setupProcessing {} {}",
            s.sampleRate, s.maxSamplesPerBlock
        ));
        kResultOk
    }

    unsafe fn setProcessing(&self, state: TBool) -> tresult {
        probe::journal(format!("processor.setProcessing {}", state != 0));
        kResultOk
    }

    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        probe::bump(Counter::Processed);
        let d = unsafe { &*data };
        // Parameter queues: gain is applied at its points' offsets; the others take their last value.
        let mut gain_points: [(i32, f64); 16] = [(0, 0.0); 16];
        let mut n_points = 0;
        if let Some(changes) = unsafe { ComRef::from_raw(d.inputParameterChanges) } {
            for q in 0..unsafe { changes.getParameterCount() } {
                let Some(queue) = (unsafe { ComRef::from_raw(changes.getParameterData(q)) }) else {
                    continue;
                };
                let id = unsafe { queue.getParameterId() };
                for p in 0..unsafe { queue.getPointCount() } {
                    let (mut offset, mut value) = (0, 0.0);
                    if unsafe { queue.getPoint(p, &mut offset, &mut value) } != kResultTrue {
                        continue;
                    }
                    match id {
                        GAIN if n_points < gain_points.len() => {
                            gain_points[n_points] = (offset, value);
                            n_points += 1;
                        }
                        MODE => self.mode.set(value),
                        HIDDEN => self.hidden.set(value),
                        _ => {}
                    }
                }
            }
        }
        if let Some(events) = unsafe { ComRef::from_raw(d.inputEvents) } {
            for i in 0..unsafe { events.getEventCount() } {
                let mut e: Event = unsafe { std::mem::zeroed() };
                if unsafe { events.getEvent(i, &mut e) } == kResultOk
                    && e.r#type == Event_::EventTypes_::kNoteOnEvent as u16
                {
                    probe::bump(Counter::NotesIn);
                }
            }
        }
        if d.numInputs < 1 || d.numOutputs < 1 || d.numSamples <= 0 {
            return kResultOk;
        }
        let frames = d.numSamples as usize;
        let ins = unsafe { std::slice::from_raw_parts(d.inputs, d.numInputs as usize) };
        let out = unsafe { &*d.outputs };
        let main = unsafe {
            std::slice::from_raw_parts(
                ins[0].__field0.channelBuffers32,
                ins[0].numChannels as usize,
            )
        };
        let side = (ins.len() > 1 && ins[1].numChannels == 2)
            .then(|| unsafe { std::slice::from_raw_parts(ins[1].__field0.channelBuffers32, 2) });
        let outs = unsafe {
            std::slice::from_raw_parts(out.__field0.channelBuffers32, out.numChannels as usize)
        };
        let with_side = self.mode.get() >= 0.5;
        let mut next = 0;
        let mut peak = 0.0f32;
        for i in 0..frames {
            while next < n_points && gain_points[next].0 as usize <= i {
                self.gain.set(gain_points[next].1);
                next += 1;
            }
            let g = (self.gain.get() * 2.0) as f32;
            for (ch, o) in outs.iter().enumerate().take(2) {
                let x = main.get(ch).map_or(0.0, |c| unsafe { *c.add(i) });
                let s = match (with_side, side) {
                    (true, Some(sc)) => unsafe { *sc[ch].add(i) },
                    _ => 0.0,
                };
                let y = (x + s) * g;
                unsafe { *o.add(i) = y };
                peak = peak.max(y.abs());
            }
        }
        if let Some(out_changes) = unsafe { ComRef::from_raw(d.outputParameterChanges) } {
            let mut index = 0;
            let queue = unsafe { out_changes.addParameterData(&PEAK, &mut index) };
            if let Some(q) = unsafe { ComRef::from_raw(queue) } {
                let mut point = 0;
                unsafe {
                    q.addPoint(
                        frames as i32 - 1,
                        (f64::from(peak) / 4.0).min(1.0),
                        &mut point,
                    )
                };
            }
        }
        kResultOk
    }

    unsafe fn getTailSamples(&self) -> u32 {
        TAIL
    }
}
