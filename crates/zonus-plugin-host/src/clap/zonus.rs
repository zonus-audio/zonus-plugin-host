//! The Zonus CLAP extensions (`zonus-device-sdk`, `docs/clap-extensions.md`) mapped onto
//! [`ZonusDevice`]. A plugin is a Zonus device when it offers `eu.zonus.device/1`; every
//! other extension is optional, and a missing one is a normal answer.

use super::instance::ext;
use super::library::{ClapLibrary, text};
use super::main_state::MainState;
use std::ffi::{CString, c_char};
use zonus_clap_ext::*;
use zonus_clap_sys::*;
use zonus_plugin_api::AudioPortLayout;
use zonus_plugin_api::zonus::*;

pub(crate) struct ZonusExt {
    plugin: *const clap_plugin,
    persistent_id: String,
    keys: Option<&'static clap_plugin_zonus_param_keys>,
    presets: Option<&'static clap_plugin_zonus_presets>,
    gain_reduction: Option<&'static clap_plugin_zonus_gain_reduction>,
    has_gain_reduction: bool,
    sidechain: Option<&'static clap_plugin_zonus_sidechain>,
    mini_view: Option<&'static clap_plugin_zonus_mini_view>,
    theme: Option<&'static clap_plugin_zonus_theme>,
    vocabulary: Option<&'static clap_zonus_tag_vocabulary_factory>,
    /// (input port index, name) of every non-main input.
    sidechain_ports: Vec<(u32, String)>,
    main: *mut MainState,
}

impl ClapLibrary {
    /// The library's tag vocabulary (`eu.zonus.tag-vocabulary/1`), read from its factory
    /// with no instance; empty when the library offers none (a normal answer, as for any other
    /// plugin file).
    pub fn tag_vocabulary(&self) -> Vec<TagGroup> {
        read_vocabulary(unsafe {
            (self.factory(id::TAG_VOCABULARY_FACTORY) as *const clap_zonus_tag_vocabulary_factory)
                .as_ref()
        })
    }
}

/// The groups a vocabulary factory lists, in its order; an entry the factory cannot give is
/// skipped.
fn read_vocabulary(v: Option<&clap_zonus_tag_vocabulary_factory>) -> Vec<TagGroup> {
    let Some(v) = v else {
        return Vec::new();
    };
    let (Some(count), Some(group), Some(tag_count), Some(tag)) =
        (v.group_count, v.group, v.tag_count, v.tag)
    else {
        return Vec::new();
    };
    let pair = |f: &dyn Fn(*mut *const c_char, *mut *const c_char) -> bool| {
        let (mut id, mut name) = (std::ptr::null(), std::ptr::null());
        f(&mut id, &mut name).then(|| (text(id), text(name)))
    };
    (0..unsafe { count(v) })
        .filter_map(|g| {
            let (id, name) = pair(&|i, n| unsafe { group(v, g, i, n) })?;
            let tags = (0..unsafe { tag_count(v, g) })
                .filter_map(|t| pair(&|i, n| unsafe { tag(v, g, t, i, n) }))
                .collect();
            Some(TagGroup { id, name, tags })
        })
        .collect()
}

fn get<T>(plugin: *const clap_plugin, id: &std::ffi::CStr) -> Option<&'static T> {
    unsafe { ext::<T>(plugin, id).as_ref() }
}

impl ZonusExt {
    pub fn find(
        plugin: *const clap_plugin,
        library: &ClapLibrary,
        ports: &AudioPortLayout,
        main: *mut MainState,
    ) -> Option<ZonusExt> {
        let device = get::<clap_plugin_zonus_device>(plugin, id::DEVICE)?;
        let persistent_id = text(unsafe { device.persistent_id?(plugin) });
        let gain_reduction = get::<clap_plugin_zonus_gain_reduction>(plugin, id::GAIN_REDUCTION);
        let has_gain_reduction = gain_reduction
            .and_then(|g| g.has)
            .is_some_and(|f| unsafe { f(plugin) });
        let vocabulary = unsafe {
            (library.factory(id::TAG_VOCABULARY_FACTORY)
                as *const clap_zonus_tag_vocabulary_factory)
                .as_ref()
        };
        Some(ZonusExt {
            plugin,
            persistent_id,
            keys: get(plugin, id::PARAM_KEYS),
            presets: get(plugin, id::PRESETS),
            gain_reduction,
            has_gain_reduction,
            sidechain: get(plugin, id::SIDECHAIN),
            mini_view: get(plugin, id::MINI_VIEW),
            theme: get(plugin, id::THEME),
            vocabulary,
            sidechain_ports: ports
                .inputs
                .iter()
                .enumerate()
                .filter(|(_, p)| !p.main)
                .map(|(i, p)| (i as u32, p.name.clone()))
                .collect(),
            main,
        })
    }

    /// The stable key of a parameter (`DeviceContract.inc`).
    pub fn key_of(&self, id: clap_id) -> Option<String> {
        let key = self.keys?.key?;
        let k = unsafe { key(self.plugin, id) };
        (!k.is_null()).then(|| text(k))
    }

    fn presets_of(&self, kind: u32) -> Vec<Preset> {
        let Some(p) = self.presets else {
            return Vec::new();
        };
        let (Some(count), Some(name)) = (p.count, p.name) else {
            return Vec::new();
        };
        let pl = self.plugin;
        // count() first: the strings are valid until the next count() of the same kind.
        (0..unsafe { count(pl, kind) })
            .map(|i| {
                let description = p
                    .description
                    .map(|f| unsafe { f(pl, kind, i) })
                    .filter(|d| !d.is_null())
                    .map(text);
                let tags = match (p.tag_count, p.tag) {
                    (Some(n), Some(tag)) => (0..unsafe { n(pl, kind, i) })
                        .map(|t| text(unsafe { tag(pl, kind, i, t) }))
                        .collect(),
                    _ => Vec::new(),
                };
                let values = match (p.value_count, p.value) {
                    (Some(n), Some(value)) => (0..unsafe { n(pl, kind, i) })
                        .filter_map(|e| {
                            let (mut key, mut v): (*const c_char, f64) = (std::ptr::null(), 0.0);
                            unsafe { value(pl, kind, i, e, &mut key, &mut v) }
                                .then(|| (text(key), v))
                        })
                        .collect(),
                    _ => Vec::new(),
                };
                Preset {
                    name: text(unsafe { name(pl, kind, i) }),
                    description,
                    tags,
                    values,
                }
            })
            .collect()
    }

    fn with_name(
        &self,
        name: &str,
        f: Option<unsafe extern "C" fn(*const clap_plugin, *const c_char) -> bool>,
    ) -> bool {
        let Ok(name) = CString::new(name) else {
            return false;
        };
        f.is_some_and(|f| unsafe { f(self.plugin, name.as_ptr()) })
    }
}

impl ZonusDevice for ZonusExt {
    fn persistent_id(&self) -> &str {
        &self.persistent_id
    }

    fn factory_presets(&self) -> Vec<Preset> {
        self.presets_of(CLAP_ZONUS_PRESET_FACTORY)
    }

    fn user_presets(&self) -> Vec<Preset> {
        self.presets_of(CLAP_ZONUS_PRESET_USER)
    }

    fn save_user_preset(&mut self, name: &str) -> bool {
        self.with_name(name, self.presets.and_then(|p| p.save_user))
    }

    fn delete_user_preset(&mut self, name: &str) -> bool {
        self.with_name(name, self.presets.and_then(|p| p.delete_user))
    }

    fn tag_vocabulary(&self) -> Vec<TagGroup> {
        read_vocabulary(self.vocabulary)
    }

    fn gain_reduction_db(&self) -> Option<f32> {
        if !self.has_gain_reduction {
            return None;
        }
        let get_db = self.gain_reduction?.get_db?;
        Some(unsafe { get_db(self.plugin) })
    }

    fn sidechain_inputs(&self) -> Vec<SidechainInput> {
        self.sidechain_ports
            .iter()
            .map(|(index, name)| SidechainInput {
                name: name.clone(),
                in_use: self
                    .sidechain
                    .and_then(|s| s.in_use)
                    .is_some_and(|f| unsafe { f(self.plugin, *index) }),
            })
            .collect()
    }

    fn has_mini_view(&self) -> bool {
        self.mini_view
            .and_then(|m| m.has)
            .is_some_and(|f| unsafe { f(self.plugin) })
    }

    fn mini_view_is_live(&self) -> bool {
        self.mini_view
            .and_then(|m| m.is_live)
            .is_some_and(|f| unsafe { f(self.plugin) })
    }

    fn render_mini_view(
        &mut self,
        pixels: &mut [u8],
        width: u32,
        height: u32,
        stride: usize,
        background_argb: u32,
    ) -> bool {
        // Refused rather than trusted: the plugin writes height * stride bytes.
        if stride < width as usize * MINI_VIEW_BYTES_PER_PIXEL
            || pixels.len() < height as usize * stride
        {
            return false;
        }
        let Some(render) = self.mini_view.and_then(|m| m.render) else {
            return false;
        };
        unsafe {
            render(
                self.plugin,
                pixels.as_mut_ptr(),
                width,
                height,
                stride as u32,
                background_argb,
            )
        }
    }

    fn mini_view_handle_at(&self, width: u32, height: u32, x: i32, y: i32) -> Option<u32> {
        let f = self.mini_view?.handle_at?;
        u32::try_from(unsafe { f(self.plugin, width, height, x, y) }).ok()
    }

    fn mini_view_drag_to(
        &self,
        handle: u32,
        width: u32,
        height: u32,
        x: i32,
        y: i32,
    ) -> Vec<(String, f64)> {
        let Some(f) = self.mini_view.and_then(|m| m.drag_to) else {
            return Vec::new();
        };
        const MAX: usize = 16;
        let mut keys = [std::ptr::null::<c_char>(); MAX];
        let mut values = [0.0f64; MAX];
        let n = unsafe {
            f(
                self.plugin,
                handle as i32,
                width,
                height,
                x,
                y,
                keys.as_mut_ptr(),
                values.as_mut_ptr(),
                MAX as u32,
            )
        };
        (0..(n as usize).min(MAX))
            .map(|i| (text(keys[i]), values[i]))
            .collect()
    }

    fn set_key_forwarder(&mut self, forwarder: KeyForwarder) {
        if let Some(m) = unsafe { self.main.as_mut() } {
            m.set_forwarder(forwarder);
        }
    }

    fn theme_changed(&mut self) {
        if let Some(f) = self.theme.and_then(|t| t.changed) {
            unsafe { f(self.plugin) };
        }
    }
}
