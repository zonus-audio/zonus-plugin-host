//! One Audio Unit, on the main thread.

use super::cf::{self, Unit, get, get_bytes, read_string, set};
use super::editor::AuEditor;
use super::events::{Listener, Pending};
use super::list::{component_of, description_of};
use super::processor::{AuProcessor, Setup};
use objc2_audio_toolbox::*;
use objc2_core_audio_types::*;
use objc2_core_foundation::*;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};
use zonus_plugin_api::*;

const GLOBAL: AudioUnitScope = kAudioUnitScope_Global;
const INPUT: AudioUnitScope = kAudioUnitScope_Input;
const OUTPUT: AudioUnitScope = kAudioUnitScope_Output;

/// What property listeners tell the main thread.
#[derive(Default)]
pub(crate) struct Changes {
    pub latency: AtomicBool,
    pub params: AtomicBool,
}

pub struct AuInstance {
    pub(crate) unit: Unit,
    descriptor: PluginDescriptor,
    ports: AudioPortLayout,
    notes: NotePorts,
    params: Vec<ParamInfo>,
    changes: Arc<Changes>,
    activated: Option<ProcessSpec>,
    pending: Vec<Notification>,
    latency: u32,
    editor: Option<AuEditor>,
    /// The unit's own view's gestures and edits; `None` if the system refused a listener.
    listener: Option<Listener>,
}

/// `kAudioUnitProperty_MIDIOutputCallbackInfo`: a unit that answers it has a MIDI output.
pub(crate) const MIDI_OUTPUT_CALLBACK_INFO: AudioUnitPropertyID = 47;

/// An audio unit's float, deinterleaved stream format with `channels` channels.
pub(crate) fn float_format(rate: f64, channels: u32) -> AudioStreamBasicDescription {
    AudioStreamBasicDescription {
        mSampleRate: rate,
        mFormatID: kAudioFormatLinearPCM,
        mFormatFlags: kAudioFormatFlagIsFloat
            | kAudioFormatFlagIsPacked
            | kAudioFormatFlagIsNonInterleaved,
        mBytesPerPacket: 4,
        mFramesPerPacket: 1,
        mBytesPerFrame: 4,
        mChannelsPerFrame: channels,
        mBitsPerChannel: 32,
        mReserved: 0,
    }
}

unsafe extern "C-unwind" fn property_changed(
    user: NonNull<std::ffi::c_void>,
    _unit: Unit,
    id: AudioUnitPropertyID,
    _scope: AudioUnitScope,
    _el: AudioUnitElement,
) {
    let c = unsafe { user.cast::<Changes>().as_ref() };
    match id {
        kAudioUnitProperty_Latency => c.latency.store(true, Ordering::Release),
        kAudioUnitProperty_ParameterList | kAudioUnitProperty_ParameterInfo => {
            c.params.store(true, Ordering::Release)
        }
        _ => {}
    }
}

fn read_ports(unit: Unit) -> AudioPortLayout {
    let mut layout = AudioPortLayout::default();
    for (scope, input) in [(INPUT, true), (OUTPUT, false)] {
        let n: u32 = unsafe { get(unit, kAudioUnitProperty_ElementCount, scope, 0) }.unwrap_or(0);
        for bus in 0..n {
            let format: Option<AudioStreamBasicDescription> =
                unsafe { get(unit, kAudioUnitProperty_StreamFormat, scope, bus) };
            let channels = format.map_or(2, |f| f.mChannelsPerFrame);
            let name: Option<*const CFString> =
                unsafe { get(unit, kAudioUnitProperty_ElementName, scope, bus) };
            let name = name
                .map(|s| unsafe { cf::take_string(s) })
                .filter(|s| !s.is_empty());
            let port = AudioPort {
                name: name.unwrap_or_else(|| {
                    (if input {
                        if bus == 0 { "Input" } else { "Sidechain" }
                    } else {
                        "Output"
                    })
                    .to_string()
                }),
                channels,
                main: bus == 0,
                // Inputs past the first are sidechains.
                sidechain: input && bus > 0,
            };
            if input {
                layout.inputs.push(port)
            } else {
                layout.outputs.push(port)
            }
        }
    }
    layout
}

fn read_params(unit: Unit) -> Vec<ParamInfo> {
    let ids: Vec<AudioUnitParameterID> =
        unsafe { get_bytes(unit, kAudioUnitProperty_ParameterList, GLOBAL, 0) }
            .map(|b| {
                b.chunks_exact(4)
                    .map(|c| u32::from_ne_bytes([c[0], c[1], c[2], c[3]]))
                    .collect()
            })
            .unwrap_or_default();
    let mut out = Vec::new();
    for id in ids {
        let Some(info) = (unsafe {
            get::<AudioUnitParameterInfo>(unit, kAudioUnitProperty_ParameterInfo, GLOBAL, id)
        }) else {
            continue;
        };
        let flags = info.flags.0;
        let has = |f: AudioUnitParameterOptions| flags & f.0 != 0;
        let name = if has(AudioUnitParameterOptions::Flag_HasCFNameString)
            && !info.cfNameString.is_null()
        {
            let n = unsafe { read_string(info.cfNameString) };
            if has(AudioUnitParameterOptions::Flag_CFNameRelease) {
                drop(unsafe { cf::take_string(info.cfNameString) });
            }
            n
        } else {
            let bytes: Vec<u8> = info
                .name
                .iter()
                .take_while(|c| **c != 0)
                .map(|c| *c as u8)
                .collect();
            String::from_utf8_lossy(&bytes).into_owned()
        };
        let stepped = matches!(
            info.unit,
            AudioUnitParameterUnit::Indexed | AudioUnitParameterUnit::Boolean
        );
        out.push(ParamInfo {
            id: ParamId(id),
            key: id.to_string(),
            name: if name.is_empty() {
                format!("Parameter {id}")
            } else {
                name
            },
            module: String::new(),
            min: f64::from(info.minValue),
            max: f64::from(info.maxValue),
            default: f64::from(info.defaultValue),
            flags: ParamFlags {
                automatable: has(AudioUnitParameterOptions::Flag_IsWritable),
                stepped,
                bypass: false,
                hidden: false,
                read_only: !has(AudioUnitParameterOptions::Flag_IsWritable),
            },
        });
    }
    out
}

/// A component asking for asynchronous instantiation (AUv3 extensions) is made that way, out of
/// process; the main run loop turns while waiting, in case the answer is sent there.
fn instantiate(component: AudioComponent, name: &str) -> PluginResult<Unit> {
    let mut d = AudioComponentDescription {
        componentType: 0,
        componentSubType: 0,
        componentManufacturer: 0,
        componentFlags: 0,
        componentFlagsMask: 0,
    };
    unsafe { AudioComponentGetDescription(component, NonNull::from(&mut d)) };
    if d.componentFlags & AudioComponentFlags::RequiresAsyncInstantiation.0 == 0 {
        let mut unit: AudioComponentInstance = std::ptr::null_mut();
        let st = unsafe { AudioComponentInstanceNew(component, NonNull::from(&mut unit)) };
        return if st == 0 && !unit.is_null() {
            Ok(unit)
        } else {
            Err(PluginError::LoadFailed(format!(
                "{name}: AudioComponentInstanceNew failed ({st})"
            )))
        };
    }
    let (tx, rx) = mpsc::channel::<(usize, i32)>();
    let tx = Mutex::new(tx);
    let block = block2::RcBlock::new(move |unit: AudioComponentInstance, st: i32| {
        if let Ok(tx) = tx.lock() {
            let _ = tx.send((unit as usize, st));
        }
    });
    unsafe {
        AudioComponentInstantiate(
            component,
            AudioComponentInstantiationOptions::LoadOutOfProcess,
            &block,
        )
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Ok((unit, st)) = rx.try_recv() {
            return if st == 0 && unit != 0 {
                Ok(unit as Unit)
            } else {
                Err(PluginError::LoadFailed(format!(
                    "{name}: AudioComponentInstantiate failed ({st})"
                )))
            };
        }
        if Instant::now() > deadline {
            return Err(PluginError::LoadFailed(format!(
                "{name}: no answer from AudioComponentInstantiate in 30 s"
            )));
        }
        CFRunLoop::run_in_mode(unsafe { kCFRunLoopDefaultMode }, 0.01, true);
    }
}

impl AuInstance {
    pub fn create(desc: &PluginDescriptor) -> PluginResult<AuInstance> {
        let d = description_of(&desc.id).ok_or_else(|| {
            PluginError::NotFound(format!(
                "{}: {:?} is not an Audio Unit's id",
                desc.name, desc.id
            ))
        })?;
        let component = component_of(&d);
        if component.is_null() {
            return Err(PluginError::NotFound(format!(
                "{}: no such Audio Unit on this Mac",
                desc.name
            )));
        }
        let unit = instantiate(component, &desc.name)?;
        let changes = Arc::new(Changes::default());
        for id in [
            kAudioUnitProperty_Latency,
            kAudioUnitProperty_ParameterList,
            kAudioUnitProperty_ParameterInfo,
        ] {
            unsafe {
                AudioUnitAddPropertyListener(
                    unit,
                    id,
                    Some(property_changed),
                    Arc::as_ptr(&changes) as *mut _,
                )
            };
        }
        let ports = read_ports(unit);
        let takes_notes = matches!(&d.componentType.to_be_bytes(), b"aumu" | b"aumf" | b"aumi");
        let params = read_params(unit);
        let editor = AuEditor::find(unit);
        let mut size = 0u32;
        let mut writable = 0u8;
        let midi_out = unsafe {
            AudioUnitGetPropertyInfo(
                unit,
                MIDI_OUTPUT_CALLBACK_INFO,
                GLOBAL,
                0,
                &mut size,
                &mut writable,
            )
        } == 0;
        let listener = Listener::new(unit, Pending::default());
        if let Some(l) = &listener {
            l.watch(params.iter().map(|p| p.id.0));
        }
        Ok(AuInstance {
            unit,
            descriptor: desc.clone(),
            ports,
            notes: NotePorts {
                inputs: u32::from(takes_notes),
                outputs: u32::from(midi_out),
            },
            params,
            changes,
            activated: None,
            pending: Vec::new(),
            latency: 0,
            editor,
            listener,
        })
    }

    /// The unit itself, for what this crate does not wrap.
    pub fn unit_ptr(&self) -> Unit {
        self.unit
    }

    fn query_latency(&mut self) {
        let seconds: f64 =
            unsafe { get(self.unit, kAudioUnitProperty_Latency, GLOBAL, 0) }.unwrap_or(0.0);
        let rate = self.activated.map_or(48000.0, |s| s.sample_rate);
        self.latency = (seconds * rate).round().max(0.0) as u32;
    }

    fn uninitialize(&mut self) {
        if self.activated.take().is_some() {
            unsafe { AudioUnitUninitialize(self.unit) };
        }
    }
}

impl Drop for AuInstance {
    fn drop(&mut self) {
        if let Some(e) = self.editor.as_mut() {
            e.close();
        }
        self.editor = None;
        self.listener = None;
        self.uninitialize();
        for id in [
            kAudioUnitProperty_Latency,
            kAudioUnitProperty_ParameterList,
            kAudioUnitProperty_ParameterInfo,
        ] {
            unsafe {
                AudioUnitRemovePropertyListenerWithUserData(
                    self.unit,
                    id,
                    Some(property_changed),
                    Arc::as_ptr(&self.changes) as *mut _,
                )
            };
        }
        unsafe { AudioComponentInstanceDispose(self.unit) };
    }
}

impl PluginInstance for AuInstance {
    fn descriptor(&self) -> &PluginDescriptor {
        &self.descriptor
    }

    fn audio_ports(&self) -> AudioPortLayout {
        self.ports.clone()
    }

    fn note_ports(&self) -> NotePorts {
        self.notes
    }

    fn params(&self) -> Vec<ParamInfo> {
        self.params.clone()
    }

    fn param_value(&self, id: ParamId) -> Option<f64> {
        self.params.iter().find(|p| p.id == id)?;
        let mut v: AudioUnitParameterValue = 0.0;
        (unsafe { AudioUnitGetParameter(self.unit, id.0, GLOBAL, 0, NonNull::from(&mut v)) } == 0)
            .then_some(f64::from(v))
    }

    fn format_param(&self, id: ParamId, value: f64) -> String {
        let v32 = value as f32;
        let mut s = AudioUnitParameterStringFromValue {
            inParamID: id.0,
            inValue: NonNull::from(&v32),
            outString: std::ptr::null(),
        };
        let size = size_of::<AudioUnitParameterStringFromValue>() as u32;
        let mut sz = size;
        let st = unsafe {
            AudioUnitGetProperty(
                self.unit,
                kAudioUnitProperty_ParameterStringFromValue,
                GLOBAL,
                0,
                NonNull::from(&mut s).cast(),
                NonNull::from(&mut sz),
            )
        };
        if st == 0 && !s.outString.is_null() {
            return unsafe { cf::take_string(s.outString) };
        }
        // An indexed parameter's names.
        if let Some(info) = self
            .params
            .iter()
            .find(|p| p.id == id)
            .filter(|p| p.flags.stepped)
            && let Some(names) = unsafe {
                get::<*const CFArray>(
                    self.unit,
                    kAudioUnitProperty_ParameterValueStrings,
                    GLOBAL,
                    id.0,
                )
            }
            && let Some(names) = unsafe { names.as_ref() }
        {
            let i = (value - info.min).round() as CFIndex;
            let text = (0..names.count())
                .nth(i as usize)
                .map(|k| unsafe { read_string(names.value_at_index(k) as *const CFString) });
            unsafe { CFRetained::from_raw(NonNull::from(names)) };
            if let Some(t) = text {
                return t;
            }
        }
        if value.fract() == 0.0 {
            format!("{value:.0}")
        } else {
            format!("{value:.3}")
        }
    }

    fn parse_param(&self, id: ParamId, text: &str) -> Option<f64> {
        let s = CFString::from_str(text);
        let mut v = AudioUnitParameterValueFromString {
            inParamID: id.0,
            inString: NonNull::from(&*s),
            outValue: 0.0,
        };
        let mut sz = size_of::<AudioUnitParameterValueFromString>() as u32;
        let st = unsafe {
            AudioUnitGetProperty(
                self.unit,
                kAudioUnitProperty_ParameterValueFromString,
                GLOBAL,
                0,
                NonNull::from(&mut v).cast(),
                NonNull::from(&mut sz),
            )
        };
        if st == 0 {
            Some(f64::from(v.outValue))
        } else {
            text.trim().parse().ok()
        }
    }

    /// Audio Units take a parameter from any thread; the next render uses it.
    fn set_param(&mut self, id: ParamId, value: f64) {
        if self.params.iter().any(|p| p.id == id) {
            unsafe { AudioUnitSetParameter(self.unit, id.0, GLOBAL, 0, value as f32, 0) };
        }
    }

    fn latency_frames(&self) -> u32 {
        self.latency
    }

    fn tail_frames(&self) -> Option<u32> {
        let seconds: f64 =
            unsafe { get(self.unit, kAudioUnitProperty_TailTime, GLOBAL, 0) }.unwrap_or(0.0);
        let rate = self.activated.map_or(48000.0, |s| s.sample_rate);
        Some((seconds * rate).round().clamp(0.0, u32::MAX as f64) as u32)
    }

    fn activate(&mut self, spec: &ProcessSpec) -> PluginResult<Box<dyn PluginProcessor>> {
        if self.activated.is_some() {
            return Err(PluginError::Refused("already active".into()));
        }
        let max = spec.max_frames;
        unsafe {
            set(
                self.unit,
                kAudioUnitProperty_MaximumFramesPerSlice,
                GLOBAL,
                0,
                &max,
            )
        };
        for (scope, ports) in [(INPUT, &self.ports.inputs), (OUTPUT, &self.ports.outputs)] {
            for (bus, p) in ports.iter().enumerate() {
                let f = float_format(spec.sample_rate, p.channels);
                let st = unsafe {
                    set(
                        self.unit,
                        kAudioUnitProperty_StreamFormat,
                        scope,
                        bus as u32,
                        &f,
                    )
                };
                if st != 0 && bus == 0 {
                    return Err(PluginError::Refused(format!(
                        "{} refused {} Hz, {} channels ({st})",
                        self.descriptor.name, spec.sample_rate, p.channels
                    )));
                }
            }
        }
        let processor = AuProcessor::new(Setup {
            unit: self.unit,
            ports: self.ports.clone(),
            spec: *spec,
            takes_notes: self.notes.inputs > 0,
            midi_out: self.notes.outputs > 0,
        });
        let st = unsafe { AudioUnitInitialize(self.unit) };
        if st != 0 {
            return Err(PluginError::Refused(format!(
                "{} refused to initialise ({st})",
                self.descriptor.name
            )));
        }
        self.activated = Some(*spec);
        self.query_latency();
        Ok(Box::new(processor))
    }

    fn deactivate(&mut self, processor: Box<dyn PluginProcessor>) {
        // The callbacks point into the processor: the unit is uninitialised first.
        self.uninitialize();
        drop(processor);
    }

    /// The `ClassInfo` property list, as a binary plist.
    fn save_state(&mut self) -> PluginResult<PluginState> {
        let list: Option<*const CFPropertyList> =
            unsafe { get(self.unit, kAudioUnitProperty_ClassInfo, GLOBAL, 0) };
        let list = list
            .and_then(|p| NonNull::new(p as *mut CFPropertyList))
            .map(|p| unsafe { CFRetained::from_raw(p) });
        list.and_then(|l| cf::plist_bytes(&l))
            .map(|bytes| PluginState::new().with(PluginState::DATA, bytes))
            .ok_or_else(|| PluginError::BadState(format!("{} gave no state", self.descriptor.name)))
    }

    fn load_state(&mut self, state: &PluginState) -> PluginResult<()> {
        let bytes = state.require(PluginState::DATA)?;
        // Class info is a dictionary; a unit may not check before it reads one.
        let list = cf::plist_from(bytes)
            .filter(|l| cf::is_dictionary(l))
            .ok_or_else(|| {
                PluginError::BadState(format!("not class info ({} bytes)", bytes.len()))
            })?;
        let ptr: *const CFPropertyList = &*list;
        if unsafe { set(self.unit, kAudioUnitProperty_ClassInfo, GLOBAL, 0, &ptr) } != 0 {
            return Err(PluginError::BadState(format!(
                "{} refused the state it was given",
                self.descriptor.name
            )));
        }
        for p in self.params.clone() {
            if let Some(value) = self.param_value(p.id) {
                self.pending
                    .push(Notification::ParamValue { id: p.id, value });
            }
        }
        Ok(())
    }

    fn editor(&mut self) -> Option<&mut dyn PluginEditor> {
        self.editor.as_mut().map(|e| e as &mut dyn PluginEditor)
    }

    fn drain_notifications(&mut self, sink: &mut dyn FnMut(Notification)) {
        if self.changes.latency.swap(false, Ordering::AcqRel) {
            self.query_latency();
            sink(Notification::LatencyChanged);
        }
        if self.changes.params.swap(false, Ordering::AcqRel) {
            self.params = read_params(self.unit);
            if let Some(l) = &self.listener {
                l.watch(self.params.iter().map(|p| p.id.0));
            }
            sink(Notification::ParamsChanged);
        }
        if let Some(l) = &self.listener {
            l.drain(sink);
        }
        for n in self.pending.drain(..) {
            sink(n);
        }
    }
}
