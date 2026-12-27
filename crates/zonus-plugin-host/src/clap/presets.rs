//! CLAP's preset-discovery factory: presets listed across a library without creating plugins (what
//! the old device ABI's `zonusBank*` functions did; the Zonus devices file their presets here).

use super::library::{ClapLibrary, text};
use std::ffi::{c_char, c_void};
use std::path::{Path, PathBuf};
use zonus_clap_sys::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PresetLocation {
    /// Inside the plugin itself; loaded by its load key.
    Plugin,
    File(PathBuf),
}

#[derive(Clone, Debug, PartialEq)]
pub struct DiscoveredPreset {
    pub provider: String,
    pub name: String,
    pub load_key: Option<String>,
    pub location: PresetLocation,
    /// `(abi, id)`: `("clap", "<plugin id>")` for a CLAP plugin.
    pub plugin_ids: Vec<(String, String)>,
    pub description: Option<String>,
    /// Tags, for the Zonus devices from their closed vocabulary.
    pub features: Vec<String>,
    pub creators: Vec<String>,
    /// `CLAP_PRESET_DISCOVERY_IS_*`.
    pub flags: u32,
}

#[derive(Default)]
struct Indexer {
    locations: Vec<(u32, Option<PathBuf>)>,
    extensions: Vec<String>,
}

unsafe extern "C" fn declare_filetype(
    ix: *const clap_preset_discovery_indexer,
    ft: *const clap_preset_discovery_filetype,
) -> bool {
    let me = unsafe { &mut *((*ix).indexer_data as *mut Indexer) };
    if let Some(ft) = unsafe { ft.as_ref() } {
        me.extensions.push(text(ft.file_extension));
    }
    true
}

unsafe extern "C" fn declare_location(
    ix: *const clap_preset_discovery_indexer,
    loc: *const clap_preset_discovery_location,
) -> bool {
    let me = unsafe { &mut *((*ix).indexer_data as *mut Indexer) };
    let Some(loc) = (unsafe { loc.as_ref() }) else {
        return false;
    };
    let path = (!loc.location.is_null()).then(|| PathBuf::from(text(loc.location)));
    me.locations.push((loc.kind, path));
    true
}

unsafe extern "C" fn declare_soundpack(
    _: *const clap_preset_discovery_indexer,
    _: *const clap_preset_discovery_soundpack,
) -> bool {
    true
}

unsafe extern "C" fn indexer_extension(
    _: *const clap_preset_discovery_indexer,
    _: *const c_char,
) -> *const c_void {
    std::ptr::null()
}

struct Receiver<'a> {
    provider: &'a str,
    location: PresetLocation,
    out: &'a mut Vec<DiscoveredPreset>,
    /// Presets of this file or location, so a per-preset call reaches the right one.
    first: usize,
}

impl Receiver<'_> {
    fn last(&mut self) -> Option<&mut DiscoveredPreset> {
        if self.out.len() > self.first {
            self.out.last_mut()
        } else {
            None
        }
    }
}

fn rx<'a>(r: *const clap_preset_discovery_metadata_receiver) -> &'a mut Receiver<'a> {
    unsafe { &mut *((*r).receiver_data as *mut Receiver) }
}

unsafe extern "C" fn on_error(
    _: *const clap_preset_discovery_metadata_receiver,
    _: i32,
    msg: *const c_char,
) {
    eprintln!("CLAP preset discovery: {}", text(msg));
}

unsafe extern "C" fn begin_preset(
    r: *const clap_preset_discovery_metadata_receiver,
    name: *const c_char,
    key: *const c_char,
) -> bool {
    let me = rx(r);
    me.out.push(DiscoveredPreset {
        provider: me.provider.to_string(),
        name: text(name),
        load_key: (!key.is_null()).then(|| text(key)),
        location: me.location.clone(),
        plugin_ids: Vec::new(),
        description: None,
        features: Vec::new(),
        creators: Vec::new(),
        flags: 0,
    });
    true
}

unsafe extern "C" fn add_plugin_id(
    r: *const clap_preset_discovery_metadata_receiver,
    id: *const clap_universal_plugin_id,
) {
    if let (Some(p), Some(id)) = (rx(r).last(), unsafe { id.as_ref() }) {
        p.plugin_ids.push((text(id.abi), text(id.id)));
    }
}

unsafe extern "C" fn set_soundpack_id(
    _: *const clap_preset_discovery_metadata_receiver,
    _: *const c_char,
) {
}

unsafe extern "C" fn set_flags(r: *const clap_preset_discovery_metadata_receiver, flags: u32) {
    if let Some(p) = rx(r).last() {
        p.flags = flags;
    }
}

unsafe extern "C" fn add_creator(
    r: *const clap_preset_discovery_metadata_receiver,
    c: *const c_char,
) {
    if let Some(p) = rx(r).last() {
        p.creators.push(text(c));
    }
}

unsafe extern "C" fn set_description(
    r: *const clap_preset_discovery_metadata_receiver,
    d: *const c_char,
) {
    if let Some(p) = rx(r).last() {
        p.description = Some(text(d));
    }
}

unsafe extern "C" fn set_timestamps(
    _: *const clap_preset_discovery_metadata_receiver,
    _: clap_timestamp,
    _: clap_timestamp,
) {
}

unsafe extern "C" fn add_feature(
    r: *const clap_preset_discovery_metadata_receiver,
    f: *const c_char,
) {
    if let Some(p) = rx(r).last() {
        p.features.push(text(f));
    }
}

unsafe extern "C" fn add_extra_info(
    _: *const clap_preset_discovery_metadata_receiver,
    _: *const c_char,
    _: *const c_char,
) {
}

fn files_under(path: &Path, extensions: &[String], out: &mut Vec<PathBuf>) {
    if path.is_dir() {
        if let Ok(entries) = std::fs::read_dir(path) {
            let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
            paths.sort();
            for p in paths {
                files_under(&p, extensions, out);
            }
        }
    } else if extensions.is_empty()
        || path.extension().is_some_and(|e| {
            extensions
                .iter()
                .any(|x| x.eq_ignore_ascii_case(&e.to_string_lossy()))
        })
    {
        out.push(path.to_path_buf());
    }
}

/// Every preset every provider of `library` declares.
pub fn discover(library: &ClapLibrary) -> Vec<DiscoveredPreset> {
    let factory = library.factory(cstr(CLAP_PRESET_DISCOVERY_FACTORY_ID))
        as *const clap_preset_discovery_factory;
    let Some(f) = (unsafe { factory.as_ref() }) else {
        return Vec::new();
    };
    let (Some(count), Some(get_descriptor), Some(create)) = (f.count, f.get_descriptor, f.create)
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for i in 0..unsafe { count(f) } {
        let Some(desc) = (unsafe { get_descriptor(f, i).as_ref() }) else {
            continue;
        };
        let provider_id = text(desc.id);
        let mut indexer = Indexer::default();
        let ix = clap_preset_discovery_indexer {
            clap_version: CLAP_VERSION,
            name: c"Zonus".as_ptr(),
            vendor: c"Zonus".as_ptr(),
            url: c"".as_ptr(),
            version: c"0.10".as_ptr(),
            indexer_data: (&mut indexer as *mut Indexer).cast(),
            declare_filetype: Some(declare_filetype),
            declare_location: Some(declare_location),
            declare_soundpack: Some(declare_soundpack),
            get_extension: Some(indexer_extension),
        };
        let provider = unsafe { create(f, &ix, desc.id) };
        let Some(p) = (unsafe { provider.as_ref() }) else {
            continue;
        };
        if p.init.is_some_and(|init| unsafe { init(provider) })
            && let Some(get_metadata) = p.get_metadata
        {
            for (kind, path) in indexer.locations.clone() {
                let targets: Vec<(PresetLocation, Option<PathBuf>)> = match (kind, path) {
                    (CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN, _) => {
                        vec![(PresetLocation::Plugin, None)]
                    }
                    (_, Some(path)) => {
                        let mut files = Vec::new();
                        files_under(&path, &indexer.extensions, &mut files);
                        files
                            .into_iter()
                            .map(|f| (PresetLocation::File(f.clone()), Some(f)))
                            .collect()
                    }
                    _ => Vec::new(),
                };
                for (location, file) in targets {
                    let c_path = file
                        .and_then(|f| std::ffi::CString::new(f.to_string_lossy().as_bytes()).ok());
                    let first = out.len();
                    let mut receiver = Receiver {
                        provider: &provider_id,
                        location,
                        out: &mut out,
                        first,
                    };
                    let r = clap_preset_discovery_metadata_receiver {
                        receiver_data: (&mut receiver as *mut Receiver).cast(),
                        on_error: Some(on_error),
                        begin_preset: Some(begin_preset),
                        add_plugin_id: Some(add_plugin_id),
                        set_soundpack_id: Some(set_soundpack_id),
                        set_flags: Some(set_flags),
                        add_creator: Some(add_creator),
                        set_description: Some(set_description),
                        set_timestamps: Some(set_timestamps),
                        add_feature: Some(add_feature),
                        add_extra_info: Some(add_extra_info),
                    };
                    let loc = c_path.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
                    unsafe { get_metadata(provider, kind, loc, &r) };
                }
            }
        }
        if let Some(destroy) = p.destroy {
            unsafe { destroy(provider) };
        }
    }
    out
}
