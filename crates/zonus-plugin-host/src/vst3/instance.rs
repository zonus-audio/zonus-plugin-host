//! One VST3 plugin, on the main thread: its component and controller (one object or two,
//! connected through the host), its buses, parameters, state and editor.

use super::class_id::{ByteOrder, cid_from_text};
use super::com::{ComponentHandler, Edit, HandlerState, HostApplication, MemoryStream};
use super::editor::Vst3Editor;
use super::module::Vst3Module;
use super::params::{Vst3Params, wtext};
use super::processor::{Vst3Processor, Vst3ProcessorSetup};
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use vst3::{ComPtr, ComWrapper, Interface};
use zonus_plugin_api::*;

pub(crate) fn tuid_of<I: Interface>() -> TUID {
    I::IID.map(|b| b as std::ffi::c_char)
}

/// The audio buses as VST3 declares them, and their default arrangements.
pub(crate) struct Buses {
    pub layout: AudioPortLayout,
    pub in_arr: Vec<SpeakerArrangement>,
    pub out_arr: Vec<SpeakerArrangement>,
    pub event_inputs: i32,
    pub event_outputs: i32,
}

pub struct Vst3Instance {
    // Field order is drop order after `Drop::drop`; the module goes last.
    pub(crate) component: ComPtr<IComponent>,
    pub(crate) processor: ComPtr<IAudioProcessor>,
    pub(crate) controller: Option<ComPtr<IEditController>>,
    separate_controller: bool,
    connection: Option<(ComPtr<IConnectionPoint>, ComPtr<IConnectionPoint>)>,
    /// The host context the plugin was initialised with; it may keep the pointer.
    _host: ComPtr<FUnknown>,
    pub(crate) handler_state: Arc<HandlerState>,
    _handler: Option<ComPtr<IComponentHandler>>,
    pub(crate) params: Arc<Vst3Params>,
    pub(crate) started: Arc<AtomicBool>,
    pub(crate) activated: Option<ProcessSpec>,
    pub(crate) pending: Vec<Notification>,
    buses: Buses,
    descriptor: PluginDescriptor,
    latency: u32,
    editor: Option<Vst3Editor>,
    pub(crate) module: Arc<Vst3Module>,
}

fn read_buses(c: &ComPtr<IComponent>) -> Buses {
    let mut layout = AudioPortLayout::default();
    let (mut in_arr, mut out_arr) = (Vec::new(), Vec::new());
    let processor = c.cast::<IAudioProcessor>();
    let audio = MediaTypes_::kAudio as MediaType;
    for (dir, input) in [
        (BusDirections_::kInput as BusDirection, true),
        (BusDirections_::kOutput as BusDirection, false),
    ] {
        for i in 0..unsafe { c.getBusCount(audio, dir) } {
            let mut info: BusInfo = unsafe { std::mem::zeroed() };
            if unsafe { c.getBusInfo(audio, dir, i, &mut info) } != kResultOk {
                continue;
            }
            let main = info.busType == BusTypes_::kMain as BusType;
            let name = wtext(&info.name);
            let port = AudioPort {
                name: if name.is_empty() {
                    (if input { "Input" } else { "Output" }).into()
                } else {
                    name
                },
                channels: info.channelCount.max(0) as u32,
                main: main && i == 0,
                sidechain: input && !main,
            };
            let mut arr: SpeakerArrangement = 0;
            let got = processor
                .as_ref()
                .is_some_and(|p| unsafe { p.getBusArrangement(dir, i, &mut arr) } == kResultOk);
            if !got {
                // A channel per bit, the arrangement's own encoding.
                arr = if port.channels >= 64 {
                    u64::MAX
                } else {
                    (1u64 << port.channels) - 1
                };
            }
            if input {
                layout.inputs.push(port);
                in_arr.push(arr);
            } else {
                layout.outputs.push(port);
                out_arr.push(arr);
            }
        }
    }
    let event = MediaTypes_::kEvent as MediaType;
    let event_inputs = unsafe { c.getBusCount(event, BusDirections_::kInput as BusDirection) };
    let event_outputs = unsafe { c.getBusCount(event, BusDirections_::kOutput as BusDirection) };
    Buses {
        layout,
        in_arr,
        out_arr,
        event_inputs,
        event_outputs,
    }
}

impl Vst3Instance {
    /// Creates class `cid` (32 hex digits) of `module` and makes it ready: initialised with the
    /// host context, its controller found or created and connected, its buses active.
    pub fn create(module: Arc<Vst3Module>, cid: &str) -> PluginResult<Vst3Instance> {
        let descriptor = module
            .descriptors()
            .into_iter()
            .find(|d| d.id == cid)
            .ok_or_else(|| {
                PluginError::NotFound(format!(
                    "{} holds no audio module {cid}",
                    module.path().display()
                ))
            })?;
        let tuid = cid_from_text(&descriptor.id, ByteOrder::HERE)
            .ok_or_else(|| PluginError::NotFound(descriptor.id.clone()))?;
        let factory = module.factory();
        let host = ComWrapper::new(HostApplication)
            .to_com_ptr::<FUnknown>()
            .expect("the host application");
        let create = |cid: &TUID, iid: TUID| -> Option<*mut c_void> {
            let mut obj = std::ptr::null_mut();
            let ok = unsafe { factory.createInstance(cid.as_ptr(), iid.as_ptr(), &mut obj) }
                == kResultOk;
            (ok && !obj.is_null()).then_some(obj)
        };
        let component = create(&tuid, tuid_of::<IComponent>())
            .and_then(|p| unsafe { ComPtr::from_raw(p as *mut IComponent) })
            .ok_or_else(|| {
                PluginError::LoadFailed(format!(
                    "{}: the factory made no component",
                    descriptor.name
                ))
            })?;
        if unsafe { component.initialize(host.as_ptr()) } != kResultOk {
            return Err(PluginError::Refused(format!(
                "{} refused to initialise",
                descriptor.name
            )));
        }
        let processor = component.cast::<IAudioProcessor>().ok_or_else(|| {
            PluginError::LoadFailed(format!("{}: no audio processor", descriptor.name))
        })?;
        // The controller: the component itself (single-component plugins), or a class of its own.
        let (controller, separate) = match component.cast::<IEditController>() {
            Some(c) => (Some(c), false),
            None => {
                let mut ccid: TUID = [0; 16];
                let made = (unsafe { component.getControllerClassId(&mut ccid) } == kResultOk)
                    .then(|| create(&ccid, tuid_of::<IEditController>()))
                    .flatten()
                    .and_then(|p| unsafe { ComPtr::from_raw(p as *mut IEditController) });
                match made {
                    Some(c) if unsafe { c.initialize(host.as_ptr()) } == kResultOk => {
                        (Some(c), true)
                    }
                    _ => (None, false),
                }
            }
        };
        // Two objects talk through connection points, connected by the host, both ways.
        let connection = controller.as_ref().filter(|_| separate).and_then(|c| {
            let a = component.cast::<IConnectionPoint>()?;
            let b = c.cast::<IConnectionPoint>()?;
            unsafe {
                a.connect(b.as_ptr());
                b.connect(a.as_ptr());
            }
            Some((a, b))
        });
        let handler_state = Arc::new(HandlerState::default());
        let handler = ComWrapper::new(ComponentHandler(handler_state.clone()))
            .to_com_ptr::<IComponentHandler>();
        if let (Some(c), Some(h)) = (&controller, &handler) {
            unsafe { c.setComponentHandler(h.as_ptr()) };
        }
        // The controller starts where the component is.
        if let Some(c) = controller.as_ref().filter(|_| separate) {
            let stream = ComWrapper::new(MemoryStream::default());
            if let Some(s) = stream.to_com_ptr::<IBStream>()
                && unsafe { component.getState(s.as_ptr()) } == kResultOk
            {
                stream.rewind();
                unsafe { c.setComponentState(s.as_ptr()) };
            }
        }
        let buses = read_buses(&component);
        // Every audio bus active, sidechains included (the engine feeds silence when nothing is
        // routed), and the first event input.
        let audio = MediaTypes_::kAudio as MediaType;
        for (dir, n) in [
            (BusDirections_::kInput, buses.layout.inputs.len()),
            (BusDirections_::kOutput, buses.layout.outputs.len()),
        ] {
            for i in 0..n {
                unsafe { component.activateBus(audio, dir as BusDirection, i as i32, 1) };
            }
        }
        if buses.event_inputs > 0 {
            unsafe {
                component.activateBus(
                    MediaTypes_::kEvent as MediaType,
                    BusDirections_::kInput as BusDirection,
                    0,
                    1,
                )
            };
        }
        if buses.event_outputs > 0 {
            unsafe {
                component.activateBus(
                    MediaTypes_::kEvent as MediaType,
                    BusDirections_::kOutput as BusDirection,
                    0,
                    1,
                )
            };
        }
        let (mut ins, mut outs) = (buses.in_arr.clone(), buses.out_arr.clone());
        unsafe {
            processor.setBusArrangements(
                ins.as_mut_ptr(),
                ins.len() as i32,
                outs.as_mut_ptr(),
                outs.len() as i32,
            )
        };
        let params = Arc::new(Vst3Params::read(
            controller.as_ref().map(|c| c.as_com_ref()),
        ));
        let editor = controller
            .as_ref()
            .and_then(|c| Vst3Editor::find(c.clone(), handler_state.clone()));
        Ok(Vst3Instance {
            component,
            processor,
            controller,
            separate_controller: separate,
            connection,
            _host: host,
            handler_state,
            _handler: handler,
            params,
            started: Arc::new(AtomicBool::new(false)),
            activated: None,
            pending: Vec::new(),
            buses,
            descriptor,
            latency: 0,
            editor,
            module,
        })
    }

    pub fn is_activated(&self) -> bool {
        self.activated.is_some()
    }

    pub fn is_processing(&self) -> bool {
        self.started.load(Ordering::Acquire)
    }

    fn stop_and_deactivate(&mut self) {
        // setProcessing(false) belongs to the processing thread, and the processor is back: no
        // block can run, so the main thread holds that role now (as the CLAP host does).
        if self.started.swap(false, Ordering::AcqRel) {
            unsafe { self.processor.setProcessing(0) };
        }
        if self.activated.take().is_some() {
            unsafe { self.component.setActive(0) };
        }
    }

    fn plain(&self, id: ParamId, normalised: f64) -> f64 {
        match &self.controller {
            Some(c) => unsafe { c.normalizedParamToPlain(id.0, normalised) },
            None => normalised,
        }
    }

    fn normalised(&self, id: ParamId, plain: f64) -> f64 {
        match &self.controller {
            Some(c) => unsafe { c.plainParamToNormalized(id.0, plain) },
            None => plain,
        }
    }

    pub(crate) fn name(&self) -> &str {
        &self.descriptor.name
    }

    pub(crate) fn separate(&self) -> bool {
        self.separate_controller
    }
}

impl Drop for Vst3Instance {
    fn drop(&mut self) {
        if let Some(e) = self.editor.as_mut() {
            e.close();
        }
        self.editor = None;
        self.stop_and_deactivate();
        if let Some((a, b)) = self.connection.take() {
            unsafe {
                a.disconnect(b.as_ptr());
                b.disconnect(a.as_ptr());
            }
        }
        if let Some(c) = &self.controller {
            unsafe { c.setComponentHandler(std::ptr::null_mut()) };
            if self.separate_controller {
                unsafe { c.terminate() };
            }
        }
        self.controller = None;
        unsafe { self.component.terminate() };
    }
}

impl PluginInstance for Vst3Instance {
    fn descriptor(&self) -> &PluginDescriptor {
        &self.descriptor
    }

    fn audio_ports(&self) -> AudioPortLayout {
        self.buses.layout.clone()
    }

    fn note_ports(&self) -> NotePorts {
        NotePorts {
            inputs: self.buses.event_inputs.max(0) as u32,
            outputs: self.buses.event_outputs.max(0) as u32,
        }
    }

    fn params(&self) -> Vec<ParamInfo> {
        self.params.infos.clone()
    }

    fn param_value(&self, id: ParamId) -> Option<f64> {
        let c = self.controller.as_ref()?;
        self.params.index_of(id.0)?;
        Some(self.plain(id, unsafe { c.getParamNormalized(id.0) }))
    }

    fn format_param(&self, id: ParamId, value: f64) -> String {
        let mut s: String128 = [0; 128];
        let ok = self.controller.as_ref().is_some_and(|c| unsafe { c.getParamStringByValue(id.0, self.normalised(id, value), &mut s) } == kResultOk);
        if ok { wtext(&s) } else { format!("{value:.3}") }
    }

    fn parse_param(&self, id: ParamId, text: &str) -> Option<f64> {
        let c = self.controller.as_ref()?;
        let mut w: Vec<TChar> = text.encode_utf16().map(|u| u as TChar).collect();
        w.push(0);
        let mut n = 0.0;
        (unsafe { c.getParamValueByString(id.0, w.as_mut_ptr(), &mut n) } == kResultOk)
            .then(|| self.plain(id, n))
    }

    /// The controller is told at once; the processor at the top of the next block (VST3 has no
    /// flush, and parameter changes reach a processor only inside `process`).
    fn set_param(&mut self, id: ParamId, value: f64) {
        let Some(i) = self.params.index_of(id.0) else {
            return;
        };
        let n = self.normalised(id, value);
        if let Some(c) = &self.controller {
            unsafe { c.setParamNormalized(id.0, n) };
        }
        self.params.set_pending(i, n);
    }

    fn latency_frames(&self) -> u32 {
        self.latency
    }

    fn tail_frames(&self) -> Option<u32> {
        match unsafe { self.processor.getTailSamples() } {
            u32::MAX => None,
            n => Some(n),
        }
    }

    fn activate(&mut self, spec: &ProcessSpec) -> PluginResult<Box<dyn PluginProcessor>> {
        if self.activated.is_some() {
            return Err(PluginError::Refused("already active".into()));
        }
        let mut setup = ProcessSetup {
            processMode: ProcessModes_::kRealtime as i32,
            symbolicSampleSize: SymbolicSampleSizes_::kSample32 as i32,
            maxSamplesPerBlock: spec.max_frames as i32,
            sampleRate: spec.sample_rate,
        };
        if spec.max_frames == 0
            || unsafe { self.processor.setupProcessing(&mut setup) } != kResultOk
        {
            return Err(PluginError::Refused(format!(
                "{} refused {} Hz / {} frames",
                self.descriptor.name, spec.sample_rate, spec.max_frames
            )));
        }
        if unsafe { self.component.setActive(1) } != kResultOk {
            return Err(PluginError::Refused(format!(
                "{} refused to activate",
                self.descriptor.name
            )));
        }
        self.activated = Some(*spec);
        self.latency = unsafe { self.processor.getLatencySamples() };
        Ok(Box::new(Vst3Processor::new(Vst3ProcessorSetup {
            processor: self.processor.clone(),
            controller: self.controller.clone(),
            params: self.params.clone(),
            started: self.started.clone(),
            ports: self.buses.layout.clone(),
            event_inputs: self.buses.event_inputs > 0,
            spec: *spec,
            module: self.module.clone(),
        })))
    }

    fn deactivate(&mut self, processor: Box<dyn PluginProcessor>) {
        drop(processor);
        self.stop_and_deactivate();
    }

    fn save_state(&mut self) -> PluginResult<PluginState> {
        self.save()
    }

    fn load_state(&mut self, state: &PluginState) -> PluginResult<()> {
        self.load(state)
    }

    fn editor(&mut self) -> Option<&mut dyn PluginEditor> {
        self.editor.as_mut().map(|e| e as &mut dyn PluginEditor)
    }

    /// Linux: the editors' run loop (their descriptors and timers), shared by every instance.
    #[cfg(all(unix, not(target_os = "macos")))]
    fn on_main_thread(&mut self) {
        super::run_loop::pump();
    }

    fn drain_notifications(&mut self, sink: &mut dyn FnMut(Notification)) {
        let flags = self.handler_state.restart_flags.swap(0, Ordering::AcqRel);
        use RestartFlags_::*;
        if flags & (kReloadComponent | kIoChanged | kRoutingInfoChanged) != 0 {
            sink(Notification::RestartRequested);
        }
        if flags & kLatencyChanged != 0 {
            if self.activated.is_some() {
                self.latency = unsafe { self.processor.getLatencySamples() };
            }
            sink(Notification::LatencyChanged);
        }
        if flags & (kParamValuesChanged | kParamTitlesChanged) != 0 {
            sink(Notification::ParamsChanged);
        }
        let size = self.handler_state.resize.swap(0, Ordering::AcqRel);
        if size != 0 {
            sink(Notification::EditorResized {
                width: (size >> 32) as u32,
                height: size as u32,
            });
        }
        for n in self.pending.drain(..) {
            sink(n);
        }
        // Edits in the plugin's editor: announced, and forwarded to the processor, which VST3
        // leaves to the host.
        let edits: Vec<Edit> = self
            .handler_state
            .edits
            .lock()
            .map(|mut e| std::mem::take(&mut *e))
            .unwrap_or_default();
        for e in edits {
            match e {
                Edit::Begin(id) => sink(Notification::ParamGesture {
                    id: ParamId(id),
                    begin: true,
                }),
                Edit::End(id) => sink(Notification::ParamGesture {
                    id: ParamId(id),
                    begin: false,
                }),
                Edit::Perform(id, n) => {
                    if let Some(i) = self.params.index_of(id) {
                        self.params.set_pending(i, n);
                    }
                    sink(Notification::ParamValue {
                        id: ParamId(id),
                        value: self.plain(ParamId(id), n),
                    });
                }
            }
        }
        let mut changed = Vec::new();
        self.params
            .drain_changed(|i, n| changed.push((self.params.infos[i].id, n)));
        for (id, n) in changed {
            // The processor's own changes go to the controller too: the host carries them.
            if let Some(c) = &self.controller {
                unsafe { c.setParamNormalized(id.0, n) };
            }
            sink(Notification::ParamValue {
                id,
                value: self.plain(id, n),
            });
        }
    }
}
