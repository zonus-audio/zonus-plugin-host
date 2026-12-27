//! One CLAP plugin, on the main thread.
//!
//! **The states are CLAP's.** *Activate* (allocate for a rate and a block-size range) is
//! `[main-thread]`; *start processing* is `[audio-thread]` and happens lazily on the first block
//! (see the processor). Between the two lies exactly one block, which is why "activated" and
//! "processing" are different questions here.

use super::editor::ClapEditor;
use super::host::HostContext;
use super::library::{ClapLibrary, descriptor_from};
use super::main_state::{HostTheme, MainState};
use super::params::{GESTURE_BEGIN, GESTURE_END, ParamTable};
use super::processor::{ClapProcessor, ProcessorSetup};
use super::zonus::ZonusExt;
use std::ffi::{CStr, CString};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;
use zonus_clap_sys::*;
use zonus_plugin_api::*;

/// The standard extensions this host uses, asked for once at creation.
pub(crate) struct Exts {
    pub params: *const clap_plugin_params,
    pub state: *const clap_plugin_state,
    pub state_context: *const clap_plugin_state_context,
    pub latency: *const clap_plugin_latency,
    pub tail: *const clap_plugin_tail,
    pub gui: *const clap_plugin_gui,
    pub timer: *const clap_plugin_timer_support,
    pub posix_fd: *const clap_plugin_posix_fd_support,
}

pub struct ClapInstance {
    // Field order is drop order after `Drop::drop`: the library goes last.
    pub(crate) plugin: *const clap_plugin,
    pub(crate) ctx: Arc<HostContext>,
    pub(crate) main: Box<MainState>,
    pub(crate) exts: Exts,
    pub(crate) params: Arc<ParamTable>,
    pub(crate) started: Arc<AtomicBool>,
    pub(crate) activated: Option<ProcessSpec>,
    pub(crate) pending: Vec<Notification>,
    pub(crate) flush_out: EventList,
    descriptor: PluginDescriptor,
    ports: AudioPortLayout,
    notes: NotePorts,
    dialects: u32,
    latency: u32,
    editor: Option<ClapEditor>,
    zonus: Option<ZonusExt>,
    pub(crate) library: Arc<ClapLibrary>,
}

pub(crate) unsafe fn ext<T>(plugin: *const clap_plugin, id: &CStr) -> *const T {
    let p = unsafe { &*plugin };
    p.get_extension
        .map_or(std::ptr::null(), |f| unsafe { f(plugin, id.as_ptr()) }) as *const T
}

fn read_ports(plugin: *const clap_plugin) -> AudioPortLayout {
    let mut layout = AudioPortLayout::default();
    let Some(ports) =
        (unsafe { ext::<clap_plugin_audio_ports>(plugin, cstr(CLAP_EXT_AUDIO_PORTS)).as_ref() })
    else {
        // No audio ports at all is legitimate (a note effect), and gets none rather than a silent
        // stereo pair invented on its behalf.
        return layout;
    };
    let (Some(count), Some(get)) = (ports.count, ports.get) else {
        return layout;
    };
    for input in [true, false] {
        for i in 0..unsafe { count(plugin, input) } {
            let mut info = clap_audio_port_info::default();
            if !unsafe { get(plugin, i, input, &mut info) } {
                continue;
            }
            let main = info.flags & CLAP_AUDIO_PORT_IS_MAIN != 0;
            let name: Vec<u8> = info
                .name
                .iter()
                .take_while(|c| **c != 0)
                .map(|c| *c as u8)
                .collect();
            let name = String::from_utf8_lossy(&name).into_owned();
            let port = AudioPort {
                name: if name.is_empty() {
                    (if input { "Input" } else { "Output" }).into()
                } else {
                    name
                },
                channels: info.channel_count,
                main,
                // CLAP has no sidechain flag: by convention a non-main input is one.
                sidechain: input && !main,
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

/// The note ports, and which dialects the first input speaks (a host that assumed one dialect
/// does nothing at all for a plugin that speaks only another).
fn read_notes(plugin: *const clap_plugin) -> (NotePorts, u32) {
    let Some(n) =
        (unsafe { ext::<clap_plugin_note_ports>(plugin, cstr(CLAP_EXT_NOTE_PORTS)).as_ref() })
    else {
        return (NotePorts::default(), 0);
    };
    let Some(count) = n.count else {
        return (NotePorts::default(), 0);
    };
    let ports = NotePorts {
        inputs: unsafe { count(plugin, true) },
        outputs: unsafe { count(plugin, false) },
    };
    let mut dialects = 0;
    if ports.inputs > 0
        && let Some(get) = n.get
    {
        let mut info = clap_note_port_info::default();
        if unsafe { get(plugin, 0, true, &mut info) } {
            dialects = info.supported_dialects;
        }
    }
    (ports, dialects)
}

impl ClapInstance {
    /// Creates and initialises plugin `id` of `library`, on the calling thread, which becomes its
    /// main thread.
    pub fn create(
        library: Arc<ClapLibrary>,
        id: &str,
        theme: Option<HostTheme>,
    ) -> PluginResult<ClapInstance> {
        let factory = library.plugin_factory();
        let create = factory
            .create_plugin
            .ok_or_else(|| PluginError::LoadFailed("the library offers no factory".into()))?;
        // The host context first, on the heap: `create_plugin` is handed its address.
        let ctx = HostContext::new(theme.is_some());
        let mut main = Box::new(MainState::new(theme));
        ctx.set_main(&mut *main);
        let c_id = CString::new(id).map_err(|_| PluginError::NotFound(id.into()))?;
        let plugin = unsafe { create(factory, ctx.raw(), c_id.as_ptr()) };
        if plugin.is_null() {
            return Err(PluginError::NotFound(format!(
                "the library holds no plugin with id {id}"
            )));
        }
        ctx.plugin.store(plugin as *mut _, Ordering::Release);
        // "The plugin is not allowed to use the host callbacks in the create method": anything it
        // wants to ask happens in init, which is also where it may fail.
        let p = unsafe { &*plugin };
        if !p.init.is_some_and(|f| unsafe { f(plugin) }) {
            if let Some(destroy) = p.destroy {
                unsafe { destroy(plugin) };
            }
            return Err(PluginError::Refused(format!("{id} refused to initialise")));
        }
        let descriptor = unsafe { p.desc.as_ref() }
            .and_then(|d| descriptor_from(d, library.path()))
            .unwrap_or_else(|| PluginDescriptor {
                format: Format::Clap,
                id: id.into(),
                name: id.into(),
                vendor: String::new(),
                version: String::new(),
                features: Vec::new(),
                description: String::new(),
                path: library.path().to_path_buf(),
            });
        let exts = unsafe {
            Exts {
                params: ext(plugin, cstr(CLAP_EXT_PARAMS)),
                state: ext(plugin, cstr(CLAP_EXT_STATE)),
                state_context: ext(plugin, cstr(CLAP_EXT_STATE_CONTEXT)),
                latency: ext(plugin, cstr(CLAP_EXT_LATENCY)),
                tail: ext(plugin, cstr(CLAP_EXT_TAIL)),
                gui: ext(plugin, cstr(CLAP_EXT_GUI)),
                timer: ext(plugin, cstr(CLAP_EXT_TIMER_SUPPORT)),
                posix_fd: ext(plugin, cstr(CLAP_EXT_POSIX_FD_SUPPORT)),
            }
        };
        let ports = read_ports(plugin);
        let zonus = ZonusExt::find(plugin, &library, &ports, &mut *main);
        let key = |pid: clap_id| zonus.as_ref().and_then(|z| z.key_of(pid));
        let params = Arc::new(unsafe { ParamTable::read(plugin, exts.params.as_ref(), &key) });
        let (notes, dialects) = read_notes(plugin);
        let editor = ClapEditor::find(plugin, exts.gui);
        let flush_out = EventList::with_capacity(params.infos.len() + 64);
        Ok(ClapInstance {
            plugin,
            ctx,
            main,
            exts,
            params,
            started: Arc::new(AtomicBool::new(false)),
            activated: None,
            pending: Vec::new(),
            flush_out,
            descriptor,
            ports,
            notes,
            dialects,
            latency: 0,
            editor,
            zonus,
            library,
        })
    }

    /// Activated, and meant to run (everything the main thread can do has been done).
    pub fn is_activated(&self) -> bool {
        self.activated.is_some()
    }

    /// Started on the audio thread: true from the first block after activation.
    pub fn is_processing(&self) -> bool {
        self.started.load(Ordering::Acquire)
    }

    /// How many errors and "host misbehaving" reports the plugin logged.
    pub fn log_errors(&self) -> u32 {
        self.ctx.log_errors.load(Ordering::Relaxed)
    }

    /// The file descriptors the plugin asked to be watched, with their `CLAP_POSIX_FD_*` flags.
    /// The app's event loop watches them and calls [`ClapInstance::on_posix_fd`].
    pub fn posix_fds(&self) -> Vec<(i32, u32)> {
        self.main.fds.clone()
    }

    pub fn on_posix_fd(&mut self, fd: i32, flags: u32) {
        if let Some(on_fd) = unsafe { self.exts.posix_fd.as_ref() }.and_then(|p| p.on_fd) {
            unsafe { on_fd(self.plugin, fd, flags) };
        }
    }

    /// When the next plugin timer is due: the app's loop wakes then and calls `on_main_thread`.
    pub fn next_timer_due(&self) -> Option<Instant> {
        self.main.next_timer_due()
    }

    fn query_latency(&mut self) {
        if let Some(get) = unsafe { self.exts.latency.as_ref() }.and_then(|l| l.get) {
            self.latency = unsafe { get(self.plugin) };
        }
    }

    fn stop_and_deactivate(&mut self) {
        if self.started.swap(false, Ordering::AcqRel) {
            // [audio-thread], claimed on the main thread: the processor is back (or gone), so no
            // block can be running or start.
            let p = unsafe { &*self.plugin };
            if let Some(stop) = p.stop_processing {
                self.ctx.as_audio_thread(|| unsafe { stop(self.plugin) });
            }
        }
        if self.activated.take().is_some()
            && let Some(deactivate) = unsafe { (*self.plugin).deactivate }
        {
            unsafe { deactivate(self.plugin) };
        }
    }

    pub(crate) fn param_keys(&self) -> impl Fn(clap_id) -> Option<String> + '_ {
        move |id| self.zonus.as_ref().and_then(|z| z.key_of(id))
    }

    pub(crate) fn plugin_name(&self) -> &str {
        &self.descriptor.name
    }
}

impl Drop for ClapInstance {
    fn drop(&mut self) {
        if let Some(e) = self.editor.as_mut() {
            e.close();
        }
        self.stop_and_deactivate();
        let p = unsafe { &*self.plugin };
        if let Some(destroy) = p.destroy {
            unsafe { destroy(self.plugin) };
        }
        // destroy() is the last call that can reach back into the host state.
        self.ctx.set_main(std::ptr::null_mut());
        self.ctx
            .plugin
            .store(std::ptr::null_mut(), Ordering::Release);
    }
}

impl PluginInstance for ClapInstance {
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
        self.params.infos.clone()
    }

    fn param_value(&self, id: ParamId) -> Option<f64> {
        self.read_param(id)
    }

    fn format_param(&self, id: ParamId, value: f64) -> String {
        self.text_of(id, value)
    }

    fn parse_param(&self, id: ParamId, text: &str) -> Option<f64> {
        self.value_of_text(id, text)
    }

    fn set_param(&mut self, id: ParamId, value: f64) {
        if let Some(i) = self.params.index_of(id.0) {
            self.params.set_pending(i, value);
            self.flush_if_not_processing();
        }
    }

    fn latency_frames(&self) -> u32 {
        self.latency
    }

    fn tail_frames(&self) -> Option<u32> {
        if self.activated.is_none() {
            return Some(0);
        }
        let get = unsafe { self.exts.tail.as_ref() }.and_then(|t| t.get);
        match get.map(|f| unsafe { f(self.plugin) }) {
            // u32::MAX is "infinite", per the spec.
            Some(u32::MAX) => None,
            Some(n) => Some(n),
            None => Some(0),
        }
    }

    fn activate(&mut self, spec: &ProcessSpec) -> PluginResult<Box<dyn PluginProcessor>> {
        if self.activated.is_some() {
            return Err(PluginError::Refused("already active".into()));
        }
        let activate = unsafe { (*self.plugin).activate }
            .ok_or_else(|| PluginError::Refused("no activate".into()))?;
        let min = spec.min_frames.clamp(1, spec.max_frames.max(1));
        if spec.sample_rate <= 0.0
            || spec.max_frames == 0
            || !unsafe { activate(self.plugin, spec.sample_rate, min, spec.max_frames) }
        {
            return Err(PluginError::Refused(format!(
                "{} refused to activate at {} Hz / {} frames",
                self.descriptor.name, spec.sample_rate, spec.max_frames
            )));
        }
        self.activated = Some(*spec);
        self.query_latency();
        Ok(Box::new(ClapProcessor::new(ProcessorSetup {
            ctx: self.ctx.clone(),
            plugin: self.plugin,
            params: self.params.clone(),
            started: self.started.clone(),
            library: self.library.clone(),
            ports: self.ports.clone(),
            dialects: if self.notes.inputs > 0 {
                self.dialects
            } else {
                0
            },
            max_frames: spec.max_frames as usize,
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

    fn zonus(&mut self) -> Option<&mut dyn zonus::ZonusDevice> {
        self.zonus
            .as_mut()
            .map(|z| z as &mut dyn zonus::ZonusDevice)
    }

    fn on_main_thread(&mut self) {
        let p = unsafe { &*self.plugin };
        if self.ctx.callback_requested.swap(false, Ordering::AcqRel)
            && let Some(f) = p.on_main_thread
        {
            unsafe { f(self.plugin) };
        }
        if let Some(on_timer) = unsafe { self.exts.timer.as_ref() }.and_then(|t| t.on_timer) {
            for id in self.main.due_timers(Instant::now()) {
                unsafe { on_timer(self.plugin, id) };
            }
        }
        // The descriptors it asked to be watched (Linux editors run their event loops on them).
        #[cfg(all(unix, not(target_os = "macos")))]
        for (fd, got) in crate::fd_poll::ready(&self.main.fds) {
            self.on_posix_fd(fd, got);
        }
        if self.ctx.flush_requested.swap(false, Ordering::AcqRel) {
            self.flush_if_not_processing();
        }
    }

    fn drain_notifications(&mut self, sink: &mut dyn FnMut(Notification)) {
        let c = &self.ctx;
        if c.restart_requested.swap(false, Ordering::AcqRel) {
            sink(Notification::RestartRequested);
        }
        if c.latency_changed.swap(false, Ordering::AcqRel) {
            if self.activated.is_some() {
                self.query_latency();
            }
            sink(Notification::LatencyChanged);
        }
        let rescan = self.ctx.params_rescan.swap(0, Ordering::AcqRel);
        if rescan != 0 {
            self.rescan_params(rescan);
            sink(Notification::ParamsChanged);
        }
        if self.ctx.state_dirty.swap(false, Ordering::AcqRel) {
            sink(Notification::StateDirty);
        }
        let size = self.ctx.resize_request.swap(0, Ordering::AcqRel);
        if size != 0 {
            sink(Notification::EditorResized {
                width: (size >> 32) as u32,
                height: size as u32,
            });
        }
        for n in self.pending.drain(..) {
            sink(n);
        }
        let params = &self.params;
        params.drain_changed(|i, gesture, value| {
            let id = params.infos[i].id;
            if gesture & GESTURE_BEGIN != 0 {
                sink(Notification::ParamGesture { id, begin: true });
            }
            if let Some(value) = value {
                sink(Notification::ParamValue { id, value });
            }
            if gesture & GESTURE_END != 0 {
                sink(Notification::ParamGesture { id, begin: false });
            }
        });
    }
}
