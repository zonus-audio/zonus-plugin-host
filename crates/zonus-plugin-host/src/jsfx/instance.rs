//! One JSFX effect: a compiled ysfx instance, shared by the main thread (sliders, state, `@gfx`)
//! and the audio thread (processing). ysfx keeps slider values in atomics for exactly that; a state
//! load, which replaces the script's memory, takes a lock the processor only tries, passing the
//! block through rather than waiting (the engine's rule for a lock on the audio thread).

use std::ffi::{CStr, CString};
use std::path::Path;
use std::sync::{Arc, Mutex};
use zonus_plugin_api::view::{SoftwareView, ViewMouse};
use zonus_plugin_api::zonus::{ForwardedKey, keys};
use zonus_plugin_api::*;
use zonus_ysfx_sys as y;

/// One slider in a state's `sliders` part: its index (`u32`) and its value (`f64`), little-endian.
const SLIDER_BYTES: usize = 12;

/// A compiled effect and its configuration, freed together.
struct Fx {
    config: *mut y::ysfx_config_t,
    fx: *mut y::ysfx_t,
    lock: Mutex<()>,
}

// ysfx is built for exactly this split: sliders and @gfx on one thread, processing on another.
unsafe impl Send for Fx {}
unsafe impl Sync for Fx {}

impl Drop for Fx {
    fn drop(&mut self) {
        unsafe {
            y::ysfx_free(self.fx);
            y::ysfx_config_free(self.config);
        }
    }
}

fn text(p: *const std::ffi::c_char) -> String {
    if p.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

/// Held while an effect is made: EEL2 registers its functions in one global table as a script
/// loads (`NSEEL_addfunctionex2`), and neither it nor ysfx locks it, so two effects compiling at
/// once on two threads crashed there.
static COMPILING: Mutex<()> = Mutex::new(());

fn compile(path: &Path) -> PluginResult<Fx> {
    let c_path = CString::new(path.to_string_lossy().as_bytes())
        .map_err(|_| PluginError::NotFound(path.display().to_string()))?;
    let _one_at_a_time = COMPILING.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let config = y::ysfx_config_new();
        if config.is_null() {
            return Err(PluginError::LoadFailed("ysfx made no configuration".into()));
        }
        let fx = y::ysfx_new(config);
        if fx.is_null() {
            y::ysfx_config_free(config);
            return Err(PluginError::LoadFailed("ysfx made no effect".into()));
        }
        let made = Fx {
            config,
            fx,
            lock: Mutex::new(()),
        };
        // A half-built effect is handed to nobody: dropping `made` frees both.
        if !y::ysfx_load_file(fx, c_path.as_ptr(), 0) || !y::ysfx_compile(fx, 0) {
            return Err(PluginError::LoadFailed(format!(
                "{}: the JSFX effect could not be compiled",
                path.display()
            )));
        }
        Ok(made)
    }
}

/// One slider as a parameter. `ParamId` is the slider's index; the key is `slider<n>`, the number
/// and not the name: a `desc:` may be edited between sessions and automation must survive that.
struct Slider {
    info: ParamInfo,
    step: f64,
    choices: Vec<String>,
}

/// A slider's range and step, as the processor snaps block events to it.
#[derive(Clone, Copy)]
struct Snap {
    min: f64,
    max: f64,
    step: f64,
}

impl Snap {
    /// Clamped, and on the slider's step, so a sweep lands on values that exist.
    fn apply(self, value: f64) -> f64 {
        let v = value.clamp(self.min, self.max);
        if self.step > 0.0 {
            (self.min + ((v - self.min) / self.step).round() * self.step).clamp(self.min, self.max)
        } else {
            v
        }
    }
}

impl Slider {
    fn snap(&self) -> Snap {
        Snap {
            min: self.info.min,
            max: self.info.max,
            step: self.step,
        }
    }
}

fn sliders(fx: *mut y::ysfx_t) -> Vec<Slider> {
    let mut out = Vec::new();
    for i in 0..y::ysfx_max_sliders {
        if !unsafe { y::ysfx_slider_exists(fx, i) } {
            continue;
        }
        let mut r = y::ysfx_slider_range_t::default();
        if !unsafe { y::ysfx_slider_get_range(fx, i, &mut r) } {
            r = y::ysfx_slider_range_t {
                def: 0.0,
                min: 0.0,
                max: 1.0,
                inc: 0.0,
            };
        }
        if r.max <= r.min {
            // A degenerate range would divide by zero in every normalisation.
            r.max = r.min + 1.0;
        }
        let mut choices = Vec::new();
        if unsafe { y::ysfx_slider_is_enum(fx, i) } {
            for k in 0..512 {
                let n = text(unsafe { y::ysfx_slider_get_enum_name(fx, i, k) });
                if n.is_empty() {
                    break;
                }
                choices.push(n);
            }
        }
        let name = text(unsafe { y::ysfx_slider_get_name(fx, i) });
        out.push(Slider {
            info: ParamInfo {
                id: ParamId(i),
                key: format!("slider{}", i + 1),
                name: if name.is_empty() {
                    format!("Slider {}", i + 1)
                } else {
                    name
                },
                module: String::new(),
                min: r.min,
                max: r.max,
                default: r.def,
                flags: ParamFlags {
                    automatable: true,
                    // Whole numbers only, as CLAP means it (the engine rounds stepped automation
                    // to them); a fractional step is snapped here instead.
                    stepped: !choices.is_empty()
                        || (r.inc > 0.0 && r.inc.fract() == 0.0 && r.min.fract() == 0.0),
                    ..Default::default()
                },
            },
            step: r.inc,
            choices,
        });
    }
    out
}

pub(crate) fn describe(path: &Path, id: String) -> PluginResult<PluginDescriptor> {
    let fx = compile(path)?;
    let name = text(unsafe { y::ysfx_get_name(fx.fx) });
    Ok(PluginDescriptor {
        format: Format::Jsfx,
        id,
        name: if name.is_empty() {
            path.file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        } else {
            name
        },
        vendor: "JSFX".into(),
        version: String::new(),
        features: vec!["Effect".into()],
        description: String::new(),
        path: path.to_path_buf(),
    })
}

// The app's mouse buttons and modifier bits are ysfx's own, so they pass through unchanged.
const _: () = {
    assert!(ViewMouse::LEFT == y::ysfx_button_left);
    assert!(ViewMouse::MIDDLE == y::ysfx_button_middle);
    assert!(ViewMouse::RIGHT == y::ysfx_button_right);
    assert!(keys::MOD_SHIFT == y::ysfx_mod_shift);
    assert!(keys::MOD_CTRL == y::ysfx_mod_ctrl);
    assert!(keys::MOD_ALT == y::ysfx_mod_alt);
    assert!(keys::MOD_META == y::ysfx_mod_super);
};

/// An app key (`zonus::keys`) as ysfx takes it: a Latin-1 character, or one of its named keys.
/// `None` for one a script cannot be told about (ysfx knows Latin-1 only).
fn ysfx_key(k: ForwardedKey) -> Option<u32> {
    use keys::*;
    let named = |code: u32| Some(code);
    match k.key {
        SPACE => named(32),
        RETURN => named(13),
        ESCAPE => named(y::ysfx_key_escape),
        BACKSPACE => named(y::ysfx_key_backspace),
        TAB => named(9),
        DELETE => named(y::ysfx_key_delete),
        INSERT => named(y::ysfx_key_insert),
        LEFT => named(y::ysfx_key_left),
        RIGHT => named(y::ysfx_key_right),
        UP => named(y::ysfx_key_up),
        DOWN => named(y::ysfx_key_down),
        PAGE_UP => named(y::ysfx_key_page_up),
        PAGE_DOWN => named(y::ysfx_key_page_down),
        HOME => named(y::ysfx_key_home),
        END => named(y::ysfx_key_end),
        f if (F1..F1 + 12).contains(&f) => named(y::ysfx_key_f1 + (f - F1)),
        d if (NUMPAD_0..NUMPAD_0 + 10).contains(&d) => named('0' as u32 + (d - NUMPAD_0)),
        NUMPAD_ADD => named('+' as u32),
        NUMPAD_SUBTRACT => named('-' as u32),
        NUMPAD_MULTIPLY => named('*' as u32),
        NUMPAD_DIVIDE => named('/' as u32),
        NUMPAD_DECIMAL => named('.' as u32),
        NUMPAD_EQUALS => named('=' as u32),
        // A character key: what it typed when that is Latin-1, else the key (ysfx lower-cases).
        c if c < NAMED => {
            if (1..256).contains(&k.text) {
                Some(k.text)
            } else if c < 256 {
                Some(c)
            } else {
                None
            }
        }
        _ => None,
    }
}

pub struct JsfxInstance {
    fx: Arc<Fx>,
    descriptor: PluginDescriptor,
    sliders: Vec<Slider>,
    channels: (u32, u32),
    activated: bool,
    pending: Vec<Notification>,
    /// The `@gfx` framebuffer: (width, height, scale bits) and its pixels.
    gfx_frame: ((u32, u32, u64), Vec<u8>),
}

impl Drop for JsfxInstance {
    fn drop(&mut self) {
        // ysfx must not keep the framebuffer past the instance that owns it.
        let mut none = y::ysfx_gfx_config_t::default();
        unsafe { y::ysfx_gfx_setup(self.fx.fx, &mut none) };
    }
}

impl JsfxInstance {
    pub fn create(d: &PluginDescriptor) -> PluginResult<JsfxInstance> {
        let fx = compile(&d.path)?;
        let sliders = sliders(fx.fx);
        let (ins, outs) = unsafe {
            (
                y::ysfx_get_num_inputs(fx.fx),
                y::ysfx_get_num_outputs(fx.fx),
            )
        };
        Ok(JsfxInstance {
            sliders,
            channels: (ins.clamp(2, 64), outs.clamp(2, 64)),
            fx: Arc::new(fx),
            descriptor: d.clone(),
            activated: false,
            pending: Vec::new(),
            gfx_frame: ((0, 0, 0), Vec::new()),
        })
    }

    fn slider(&self, id: ParamId) -> Option<&Slider> {
        self.sliders.iter().find(|s| s.info.id == id)
    }

    /// Whether the script draws itself (`@gfx`); without, it is a list of sliders, and the host's
    /// generic view is the right one.
    pub fn has_gfx(&self) -> bool {
        unsafe { y::ysfx_has_section(self.fx.fx, y::ysfx_section_gfx) }
    }

    /// The size `@gfx` asks for, 0 when it names none.
    pub fn gfx_size(&self) -> (u32, u32) {
        let mut dim = [0u32; 2];
        unsafe { y::ysfx_get_gfx_dim(self.fx.fx, dim.as_mut_ptr()) };
        (dim[0], dim[1])
    }

    pub fn gfx_wants_retina(&self) -> bool {
        unsafe { y::ysfx_gfx_wants_retina(self.fx.fx) }
    }

    /// Runs one `@gfx` frame into `pixels` (B, G, R, A; `height * stride` bytes). Main thread.
    ///
    /// The script draws into a framebuffer the instance owns, set up again only when the size or
    /// the scale changes (a setup per frame would reset what the script keeps, the mouse among
    /// it); the frame is then copied out.
    pub fn gfx_render(
        &mut self,
        pixels: &mut [u8],
        width: u32,
        height: u32,
        stride: usize,
        scale: f64,
    ) -> bool {
        if pixels.len() < height as usize * stride
            || stride < width as usize * 4
            || width == 0
            || height == 0
        {
            return false;
        }
        if self.gfx_frame.0 != (width, height, scale.to_bits()) {
            self.gfx_frame = (
                (width, height, scale.to_bits()),
                vec![0u8; (width * height * 4) as usize],
            );
            let mut gc = y::ysfx_gfx_config_t {
                pixel_width: width,
                pixel_height: height,
                pixel_stride: width * 4,
                pixels: self.gfx_frame.1.as_mut_ptr(),
                scale_factor: scale,
                ..Default::default()
            };
            unsafe { y::ysfx_gfx_setup(self.fx.fx, &mut gc) };
        }
        let ran = unsafe { y::ysfx_gfx_run(self.fx.fx) };
        let row = width as usize * 4;
        for (r, line) in self.gfx_frame.1.chunks_exact(row).enumerate() {
            pixels[r * stride..r * stride + row].copy_from_slice(line);
        }
        ran
    }

    pub fn gfx_mouse(&mut self, m: ViewMouse) {
        unsafe {
            y::ysfx_gfx_update_mouse(
                self.fx.fx,
                m.modifiers,
                m.x,
                m.y,
                m.buttons,
                m.wheel,
                m.hwheel,
            )
        };
    }

    /// A key down or up, into the script's `gfx_getchar`. Main thread. ysfx drops keys sent before
    /// the first frame (its `@gfx` state does not exist yet).
    pub fn gfx_key(&mut self, key: ForwardedKey, pressed: bool) {
        if let Some(code) = ysfx_key(key) {
            unsafe { y::ysfx_gfx_add_key(self.fx.fx, key.modifiers & 0xf, code, pressed) };
        }
    }
}

impl SoftwareView for JsfxInstance {
    fn size(&self) -> (u32, u32) {
        self.gfx_size()
    }

    fn wants_retina(&self) -> bool {
        self.gfx_wants_retina()
    }

    fn render(
        &mut self,
        pixels: &mut [u8],
        width: u32,
        height: u32,
        stride: usize,
        scale: f64,
    ) -> bool {
        self.gfx_render(pixels, width, height, stride, scale)
    }

    fn mouse(&mut self, m: ViewMouse) {
        self.gfx_mouse(m);
    }

    fn key(&mut self, key: ForwardedKey, pressed: bool) {
        self.gfx_key(key, pressed);
    }
}

impl PluginInstance for JsfxInstance {
    fn descriptor(&self) -> &PluginDescriptor {
        &self.descriptor
    }

    fn audio_ports(&self) -> AudioPortLayout {
        let port = |name: &str, channels| AudioPort {
            name: name.into(),
            channels,
            main: true,
            sidechain: false,
        };
        AudioPortLayout {
            inputs: vec![port("Input", self.channels.0)],
            outputs: vec![port("Output", self.channels.1)],
        }
    }

    fn note_ports(&self) -> NotePorts {
        NotePorts {
            inputs: 1,
            outputs: 1,
        }
    }

    fn params(&self) -> Vec<ParamInfo> {
        self.sliders.iter().map(|s| s.info.clone()).collect()
    }

    fn param_value(&self, id: ParamId) -> Option<f64> {
        self.slider(id)
            .map(|_| unsafe { y::ysfx_slider_get_value(self.fx.fx, id.0) })
    }

    fn format_param(&self, id: ParamId, value: f64) -> String {
        match self.slider(id) {
            Some(s) if !s.choices.is_empty() => {
                let i = (value.round().max(0.0) as usize).min(s.choices.len() - 1);
                s.choices[i].clone()
            }
            _ => format!("{value:.4}"),
        }
    }

    fn parse_param(&self, id: ParamId, text: &str) -> Option<f64> {
        let s = self.slider(id)?;
        if let Some(i) = s.choices.iter().position(|c| c == text.trim()) {
            return Some(i as f64);
        }
        text.trim().parse().ok()
    }

    /// Snapped to the slider's step, as the C++ app did, so a sweep lands on values that exist.
    fn set_param(&mut self, id: ParamId, value: f64) {
        let Some(s) = self.slider(id) else { return };
        let v = s.snap().apply(value);
        // `notify`: the script's `@slider` runs before the next block, as the original ysfx the
        // C++ app links always did; the fork's `false` would also clear a pending one.
        unsafe { y::ysfx_slider_set_value(self.fx.fx, id.0, v, true) };
    }

    fn latency_frames(&self) -> u32 {
        (unsafe { y::ysfx_get_pdc_delay(self.fx.fx) })
            .round()
            .max(0.0) as u32
    }

    fn tail_frames(&self) -> Option<u32> {
        Some(0)
    }

    fn activate(&mut self, spec: &ProcessSpec) -> PluginResult<Box<dyn PluginProcessor>> {
        if self.activated {
            return Err(PluginError::Refused("already active".into()));
        }
        unsafe {
            y::ysfx_set_sample_rate(self.fx.fx, spec.sample_rate);
            y::ysfx_set_block_size(self.fx.fx, spec.max_frames.max(1));
            // @init: where a script allocates and builds its tables.
            y::ysfx_init(self.fx.fx);
        }
        self.activated = true;
        let mut snaps = vec![None; y::ysfx_max_sliders as usize];
        for s in &self.sliders {
            snaps[s.info.id.0 as usize] = Some(s.snap());
        }
        Ok(Box::new(JsfxProcessor {
            fx: self.fx.clone(),
            snaps,
            channels: self.channels,
            max: spec.max_frames as usize,
            silence: vec![0.0; spec.max_frames as usize],
            spare: vec![0.0; spec.max_frames as usize],
        }))
    }

    fn deactivate(&mut self, processor: Box<dyn PluginProcessor>) {
        drop(processor);
        self.activated = false;
    }

    fn save_state(&mut self) -> PluginResult<PluginState> {
        let _held = self.fx.lock.lock().unwrap_or_else(|e| e.into_inner());
        let state = unsafe { y::ysfx_save_state(self.fx.fx) };
        let Some(s) = (unsafe { state.as_ref() }) else {
            return Err(PluginError::BadState("ysfx gave no state".into()));
        };
        let mut sliders = Vec::with_capacity(s.slider_count as usize * SLIDER_BYTES);
        for k in 0..s.slider_count as usize {
            let sl = unsafe { &*s.sliders.add(k) };
            sliders.extend_from_slice(&sl.index.to_le_bytes());
            sliders.extend_from_slice(&sl.value.to_le_bytes());
        }
        let data = if s.data.is_null() {
            Vec::new()
        } else {
            unsafe { std::slice::from_raw_parts(s.data, s.data_size) }.to_vec()
        };
        unsafe { y::ysfx_state_free(state) };
        Ok(PluginState::new()
            .with(PluginState::SLIDERS, sliders)
            .with(PluginState::DATA, data))
    }

    /// Both parts are always written, so both are asked for, empty as they may be. What is in `data`
    /// only the script can tell; `sliders` is checked before the effect is touched.
    fn load_state(&mut self, state: &PluginState) -> PluginResult<()> {
        let sliders = state.require(PluginState::SLIDERS)?;
        let mut data = state.require(PluginState::DATA)?.to_vec();
        let (entries, rest) = sliders.as_chunks::<SLIDER_BYTES>();
        let mut sliders: Vec<y::ysfx_state_slider_t> = entries
            .iter()
            .map(|e| {
                let (index, value) = e.split_at(4);
                y::ysfx_state_slider_t {
                    index: u32::from_le_bytes(index.try_into().expect("4 bytes")),
                    value: f64::from_le_bytes(value.try_into().expect("8 bytes")),
                }
            })
            .collect();
        if !rest.is_empty()
            || sliders.len() > y::ysfx_max_sliders as usize
            || sliders.iter().any(|s| s.index >= y::ysfx_max_sliders)
        {
            return Err(PluginError::BadState(format!(
                "not a JSFX effect's sliders ({} bytes)",
                entries.len() * SLIDER_BYTES + rest.len()
            )));
        }
        let mut state = y::ysfx_state_t {
            slider_count: sliders.len() as u32,
            sliders: sliders.as_mut_ptr(),
            data_size: data.len(),
            data: data.as_mut_ptr(),
        };
        let ok = {
            let _held = self.fx.lock.lock().unwrap_or_else(|e| e.into_inner());
            unsafe { y::ysfx_load_state(self.fx.fx, &mut state) }
        };
        if !ok {
            return Err(PluginError::BadState("ysfx refused the state".into()));
        }
        for s in &self.sliders {
            let value = unsafe { y::ysfx_slider_get_value(self.fx.fx, s.info.id.0) };
            self.pending.push(Notification::ParamValue {
                id: s.info.id,
                value,
            });
        }
        Ok(())
    }

    /// `@gfx` is not a native view: see [`JsfxInstance::gfx_render`].
    fn editor(&mut self) -> Option<&mut dyn PluginEditor> {
        None
    }

    fn software_view(&mut self) -> Option<&mut dyn SoftwareView> {
        if self.has_gfx() { Some(self) } else { None }
    }

    fn drain_notifications(&mut self, sink: &mut dyn FnMut(Notification)) {
        for n in self.pending.drain(..) {
            sink(n);
        }
    }
}

struct JsfxProcessor {
    fx: Arc<Fx>,
    /// By slider index; `None` for a slider the script does not have.
    snaps: Vec<Option<Snap>>,
    channels: (u32, u32),
    max: usize,
    silence: Vec<f32>,
    spare: Vec<f32>,
}

impl PluginProcessor for JsfxProcessor {
    fn process(&mut self, io: &mut ProcessIo<'_>) -> ProcessStatus {
        let frames = io.frames.min(self.max);
        let Ok(_held) = self.fx.lock.try_lock() else {
            // A state is being loaded: the signal passes untouched for this block.
            for (o, out) in io.outputs.iter_mut().enumerate() {
                for (c, ch) in out.channels.iter_mut().enumerate() {
                    match io.inputs.get(o).and_then(|i| i.channels.get(c)) {
                        Some(s) => ch[..frames].copy_from_slice(&s[..frames]),
                        None => ch[..frames].fill(0.0),
                    }
                }
            }
            return ProcessStatus::Continue;
        };
        let fx = self.fx.fx;
        let t = io.transport;
        let info = y::ysfx_time_info_t {
            tempo: t.tempo_bpm,
            playback_state: if t.playing { 1 } else { 0 },
            time_position: t.position_seconds,
            beat_position: t.position_beats,
            time_signature: [
                u32::from(t.time_signature.0.max(1)),
                u32::from(t.time_signature.1.max(1)),
            ],
        };
        unsafe { y::ysfx_set_time_info(fx, &info) };
        for e in io.events_in.as_slice() {
            let bytes = match e.kind {
                EventKind::NoteOn {
                    channel,
                    key,
                    velocity,
                    ..
                } => [
                    0x90 | (channel & 15),
                    key & 127,
                    ((velocity.clamp(0.0, 1.0) * 127.0).round() as u8).max(1),
                ],
                EventKind::NoteOff {
                    channel,
                    key,
                    velocity,
                    ..
                } => [
                    0x80 | (channel & 15),
                    key & 127,
                    (velocity.clamp(0.0, 1.0) * 127.0).round() as u8,
                ],
                EventKind::Midi { bytes, .. } => bytes,
                EventKind::ParamValue { id, value } => {
                    if let Some(Some(snap)) = self.snaps.get(id.0 as usize) {
                        unsafe { y::ysfx_slider_set_value(fx, id.0, snap.apply(value), true) };
                    }
                    continue;
                }
                _ => continue,
            };
            let ev = y::ysfx_midi_event_t {
                bus: 0,
                offset: e.time,
                size: 3,
                data: bytes.as_ptr(),
            };
            unsafe { y::ysfx_send_midi(fx, &ev) };
        }
        let silence = self.silence.as_ptr();
        let mut ins: [*const f32; 64] = [silence; 64];
        for (c, slot) in ins.iter_mut().take(self.channels.0 as usize).enumerate() {
            if let Some(s) = io.inputs.first().and_then(|i| i.channels.get(c)) {
                *slot = s.as_ptr();
            }
        }
        // Output channels the engine did not provide are written to a buffer of their own and dropped.
        let spare = self.spare.as_mut_ptr();
        let mut outs = [spare; 64];
        for (c, slot) in outs.iter_mut().take(self.channels.1 as usize).enumerate() {
            if let Some(ch) = io.outputs.first_mut().and_then(|o| o.channels.get_mut(c)) {
                *slot = ch.as_mut_ptr();
            }
        }
        unsafe {
            y::ysfx_process_float(
                fx,
                ins.as_ptr(),
                outs.as_ptr(),
                self.channels.0,
                self.channels.1,
                frames as u32,
            )
        };
        let mut out = y::ysfx_midi_event_t {
            bus: 0,
            offset: 0,
            size: 0,
            data: std::ptr::null(),
        };
        while unsafe { y::ysfx_receive_midi(fx, &mut out) } {
            if out.size > 0 && out.size <= 3 && !out.data.is_null() {
                let d = unsafe { std::slice::from_raw_parts(out.data, out.size as usize) };
                let bytes = [
                    d[0],
                    d.get(1).copied().unwrap_or(0),
                    d.get(2).copied().unwrap_or(0),
                ];
                io.events_out.push(Event {
                    time: out.offset.min(frames as u32 - 1),
                    kind: EventKind::Midi { port: 0, bytes },
                });
            }
        }
        ProcessStatus::Continue
    }

    fn reset(&mut self) {}
}
