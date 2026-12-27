//! The main-thread half of an LV2 plug-in.
//!
//! LV2 has no activation spec of its own: the sample rate goes in at instantiation, the block
//! size through `options:options`. So the instance starts at the format's defaults, and
//! [`activate`](PluginInstance::activate) with a different spec instantiates again, carrying the
//! state over.

use super::editor::{Lv2Editor, find_ui};
use super::live::{Live, SUPPORTED, Shared};
use super::params::{PatchParam, read_patch_params};
use super::ports::{Control, Kind, Port, read_ports};
use super::presets;
use super::processor::{ATOM_BYTES, LiveCell, Lv2Processor};
use super::state;
use super::world::{World, nodes_text};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use zonus_lv2_sys::*;
use zonus_plugin_api::*;

/// Until the engine says otherwise.
const DEFAULT_RATE: f64 = 48000.0;
const DEFAULT_MAX_FRAMES: u32 = 4096;

/// Fields drop in order: the UI before the plug-in it may reach into, the plug-in before the
/// world that loaded it.
pub struct Lv2Instance {
    editor: Option<Lv2Editor>,
    live: Arc<LiveCell>,
    shared: Arc<Shared>,
    desc: PluginDescriptor,
    plugin: *const LilvPlugin,
    ports: Vec<Port>,
    patch: Vec<PatchParam>,
    active: bool,
    latency_changed: Arc<AtomicBool>,
    notifications: Rc<RefCell<Vec<Notification>>>,
    world: World,
}

fn sequence_size(ports: &[Port]) -> usize {
    ports
        .iter()
        .filter(|p| matches!(p.kind, Kind::AtomIn { .. } | Kind::AtomOut { .. }))
        .map(|p| p.min_size)
        .max()
        .unwrap_or(0)
        .max(ATOM_BYTES)
}

impl Lv2Instance {
    pub(crate) fn create(desc: &PluginDescriptor) -> PluginResult<Lv2Instance> {
        let world = World::with_bundle(&desc.path)?;
        let plugin = world.plugin(&desc.id).ok_or_else(|| {
            PluginError::NotFound(format!(
                "{}: no plug-in {} in {}",
                desc.name,
                desc.id,
                desc.path.display()
            ))
        })?;
        let required = unsafe { lilv_plugin_get_required_features(plugin) };
        let missing: Vec<String> = nodes_text(required)
            .into_iter()
            .filter(|uri| {
                !SUPPORTED
                    .iter()
                    .any(|s| zonus_lv2_sys::uri(s).to_bytes() == uri.as_bytes())
            })
            .collect();
        unsafe { lilv_nodes_free(required) };
        if !missing.is_empty() {
            return Err(PluginError::Refused(format!(
                "{} needs what this host lacks: {}",
                desc.name,
                missing.join(", ")
            )));
        }
        let ports = read_ports(&world, plugin);
        if let Some(p) = ports.iter().find(|p| p.kind == Kind::Other) {
            let optional = unsafe {
                let port = lilv_plugin_get_port_by_index(plugin, p.index);
                let opt = world.node(LV2_CORE__connectionOptional);
                lilv_port_has_property(plugin, port, opt.ptr())
            };
            if !optional {
                return Err(PluginError::Refused(format!(
                    "{}: port {} is of a type this host does not know",
                    desc.name, p.symbol
                )));
            }
        }
        let patch = read_patch_params(&world, plugin);
        let shared = Arc::new(Shared::new(&ports, &patch, DEFAULT_RATE));
        let live = Live::new(
            plugin,
            &ports,
            &shared,
            DEFAULT_RATE,
            1,
            DEFAULT_MAX_FRAMES,
            sequence_size(&ports),
        )?;
        state::load_default(&world, plugin, &live, &ports, &shared);
        let live = Arc::new(LiveCell(live));
        let notifications = Rc::new(RefCell::new(Vec::new()));
        let editor = find_ui(&world, plugin).map(|ui| {
            Lv2Editor::new(
                ui,
                &desc.id,
                Arc::clone(&shared),
                Rc::clone(&notifications),
                &ports,
                Arc::clone(&live),
            )
        });
        Ok(Lv2Instance {
            desc: desc.clone(),
            world,
            plugin,
            ports,
            patch,
            shared,
            live,
            active: false,
            latency_changed: Arc::new(AtomicBool::new(false)),
            notifications,
            editor,
        })
    }

    fn port(&self, id: ParamId) -> Option<&Port> {
        self.ports.get(id.0 as usize).filter(|p| p.is_param())
    }

    /// The `patch:writable` property a param id names (they follow the ports).
    fn patch_index(&self, id: ParamId) -> Option<usize> {
        let k = (id.0 as usize).checked_sub(self.ports.len())?;
        (k < self.patch.len()).then_some(k)
    }

    fn control(&self, id: ParamId) -> Option<&Control> {
        self.port(id)
            .map(|p| &p.control)
            .or_else(|| self.patch_index(id).map(|k| &self.patch[k].control))
    }

    fn rate(&self) -> f64 {
        self.live.0.rate
    }

    /// `(URI, label)` of the plug-in's presets.
    pub fn presets(&self) -> Vec<(String, String)> {
        presets::list(&self.world, self.plugin)
    }

    /// Loads the preset `uri` (one of [`presets`](Self::presets)).
    pub fn load_preset(&mut self, uri: &str) -> PluginResult<()> {
        presets::load(
            &self.world,
            self.plugin,
            uri,
            &self.live.0,
            &self.ports,
            &self.shared,
        )?;
        self.shared.ask_patch.store(true, Ordering::Release);
        self.notifications
            .borrow_mut()
            .push(Notification::ParamsChanged);
        Ok(())
    }
}

impl PluginInstance for Lv2Instance {
    fn descriptor(&self) -> &PluginDescriptor {
        &self.desc
    }

    fn audio_ports(&self) -> AudioPortLayout {
        let count = |k: Kind| self.ports.iter().filter(|p| p.kind == k).count() as u32;
        let port = |name: &str, channels: u32, side: bool| AudioPort {
            name: name.into(),
            channels,
            main: !side,
            sidechain: side,
        };
        let group = |main: u32, side: u32, word: &str| {
            let mut v = Vec::new();
            if main > 0 {
                v.push(port(word, main, false));
            }
            if side > 0 {
                v.push(port("Sidechain", side, true));
            }
            v
        };
        AudioPortLayout {
            inputs: group(
                count(Kind::AudioIn { side: false }),
                count(Kind::AudioIn { side: true }),
                "Input",
            ),
            outputs: group(
                count(Kind::AudioOut { side: false }),
                count(Kind::AudioOut { side: true }),
                "Output",
            ),
        }
    }

    fn note_ports(&self) -> NotePorts {
        let has = |f: &dyn Fn(Kind) -> bool| u32::from(self.ports.iter().any(|p| f(p.kind)));
        NotePorts {
            inputs: has(&|k| matches!(k, Kind::AtomIn { midi: true, .. })),
            outputs: has(&|k| matches!(k, Kind::AtomOut { midi: true })),
        }
    }

    fn params(&self) -> Vec<ParamInfo> {
        let rate = self.rate();
        let base = self.ports.len() as u32;
        self.ports
            .iter()
            .filter(|p| p.is_param())
            .map(|p| p.param(rate))
            .chain(
                self.patch
                    .iter()
                    .enumerate()
                    .map(|(k, p)| p.param(ParamId(base + k as u32), rate)),
            )
            .collect()
    }

    fn param_value(&self, id: ParamId) -> Option<f64> {
        if let Some(p) = self.port(id) {
            return Some(f64::from(self.shared.value(p.index as usize)));
        }
        self.patch_index(id)
            .map(|k| f64::from(self.shared.patch_value(k)))
    }

    fn format_param(&self, id: ParamId, value: f64) -> String {
        self.control(id)
            .map_or_else(String::new, |c| c.format(value))
    }

    fn parse_param(&self, id: ParamId, text: &str) -> Option<f64> {
        self.control(id)?.parse(text)
    }

    fn set_param(&mut self, id: ParamId, value: f64) {
        if let Some(p) = self.port(id) {
            self.shared.set(p.index as usize, value as f32);
        } else if let Some(k) = self.patch_index(id) {
            self.shared.set_patch(k, value as f32);
        }
    }

    fn latency_frames(&self) -> u32 {
        self.shared.latency.load(Ordering::Acquire)
    }

    fn tail_frames(&self) -> Option<u32> {
        // LV2 has no tail.
        Some(0)
    }

    fn activate(&mut self, spec: &ProcessSpec) -> PluginResult<Box<dyn PluginProcessor>> {
        let live = &self.live.0;
        if live.rate != spec.sample_rate || live.max_frames != spec.max_frames {
            let next = Live::new(
                self.plugin,
                &self.ports,
                &self.shared,
                spec.sample_rate,
                spec.min_frames.max(1),
                spec.max_frames,
                sequence_size(&self.ports),
            )?;
            state::carry(self.plugin, live, &next, &self.ports, &self.shared);
            if self.ports.iter().any(|p| p.control.sample_rate) && live.rate != spec.sample_rate {
                // Bounds in fractions of the rate moved with it.
                self.notifications
                    .borrow_mut()
                    .push(Notification::ParamsChanged);
            }
            // The UI holds the old instance (`instance-access`): it closes before that goes,
            // and opens again on the new one where it was.
            let reopen = self.editor.as_mut().and_then(Lv2Editor::detach);
            self.live = Arc::new(LiveCell(next));
            if let Some(e) = self.editor.as_mut() {
                e.set_live(Arc::clone(&self.live));
                if let Some((parent, scale)) = reopen {
                    e.open(parent, scale)?;
                }
            }
        }
        self.live.0.activate();
        self.active = true;
        Ok(Box::new(Lv2Processor::new(
            Arc::clone(&self.live),
            Arc::clone(&self.shared),
            &self.ports,
            &self.patch,
            Arc::clone(&self.latency_changed),
        )))
    }

    fn deactivate(&mut self, processor: Box<dyn PluginProcessor>) {
        drop(processor);
        if self.active {
            self.live.0.deactivate();
            self.active = false;
        }
    }

    fn save_state(&mut self) -> PluginResult<PluginState> {
        let turtle = state::save(
            &self.world,
            self.plugin,
            &self.desc.path,
            &self.live.0,
            &self.ports,
            &self.shared,
        )?;
        Ok(PluginState::new().with(PluginState::DATA, turtle))
    }

    fn load_state(&mut self, state: &PluginState) -> PluginResult<()> {
        state::load(
            &self.world,
            self.plugin,
            &self.desc.path,
            state.require(PluginState::DATA)?,
            &self.live.0,
            &self.ports,
            &self.shared,
        )?;
        // The plug-in keeps its properties in its own state: it is asked for them.
        self.shared.ask_patch.store(true, Ordering::Release);
        self.notifications
            .borrow_mut()
            .push(Notification::ParamsChanged);
        Ok(())
    }

    fn editor(&mut self) -> Option<&mut dyn PluginEditor> {
        self.editor.as_mut().map(|e| e as &mut dyn PluginEditor)
    }

    fn on_main_thread(&mut self) {
        if let Some(e) = self.editor.as_mut() {
            e.idle();
        }
    }

    fn drain_notifications(&mut self, sink: &mut dyn FnMut(Notification)) {
        if self.latency_changed.swap(false, Ordering::AcqRel) {
            sink(Notification::LatencyChanged);
        }
        let base = self.ports.len() as u32;
        for (k, value) in self.shared.take_heard() {
            sink(Notification::ParamValue {
                id: ParamId(base + k as u32),
                value: f64::from(value),
            });
        }
        for n in self.notifications.borrow_mut().drain(..) {
            sink(n);
        }
    }
}
