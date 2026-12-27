//! CLAP's preset-discovery factory: the device's factory presets, listed without an instance
//! (what the old ABI's `zonusBank*` functions did).

use crate::factory::DEVICE_ID;
use crate::zonus::FACTORY;
use std::ffi::{CStr, c_char, c_void};
use zonus_clap_sys::*;

const PROVIDER_ID: &CStr = c"org.zonus.test.presets";

struct Desc(clap_preset_discovery_provider_descriptor);
unsafe impl Sync for Desc {}

static DESCRIPTOR: Desc = Desc(clap_preset_discovery_provider_descriptor {
    clap_version: CLAP_VERSION,
    id: PROVIDER_ID.as_ptr(),
    name: c"Test presets".as_ptr(),
    vendor: c"Zonus tests".as_ptr(),
});

#[repr(C)]
struct Provider {
    raw: clap_preset_discovery_provider,
    indexer: *const clap_preset_discovery_indexer,
}

unsafe extern "C" fn count(_: *const clap_preset_discovery_factory) -> u32 {
    1
}

unsafe extern "C" fn descriptor(
    _: *const clap_preset_discovery_factory,
    i: u32,
) -> *const clap_preset_discovery_provider_descriptor {
    if i == 0 {
        &DESCRIPTOR.0
    } else {
        std::ptr::null()
    }
}

unsafe extern "C" fn create(
    _: *const clap_preset_discovery_factory,
    indexer: *const clap_preset_discovery_indexer,
    id: *const c_char,
) -> *const clap_preset_discovery_provider {
    if id.is_null() || unsafe { CStr::from_ptr(id) } != PROVIDER_ID {
        return std::ptr::null();
    }
    let p = Box::into_raw(Box::new(Provider {
        raw: clap_preset_discovery_provider {
            desc: &DESCRIPTOR.0,
            provider_data: std::ptr::null_mut(),
            init: Some(init),
            destroy: Some(destroy),
            get_metadata: Some(get_metadata),
            get_extension: Some(get_extension),
        },
        indexer,
    }));
    p.cast()
}

unsafe extern "C" fn init(p: *const clap_preset_discovery_provider) -> bool {
    let me = unsafe { &*(p as *const Provider) };
    let ix = unsafe { &*me.indexer };
    let location = clap_preset_discovery_location {
        flags: CLAP_PRESET_DISCOVERY_IS_FACTORY_CONTENT,
        name: c"Test device".as_ptr(),
        kind: CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN,
        location: std::ptr::null(),
    };
    ix.declare_location
        .is_some_and(|f| unsafe { f(me.indexer, &location) })
}

unsafe extern "C" fn destroy(p: *const clap_preset_discovery_provider) {
    drop(unsafe { Box::from_raw(p as *mut Provider) });
}

unsafe extern "C" fn get_metadata(
    _: *const clap_preset_discovery_provider,
    kind: u32,
    location: *const c_char,
    rx: *const clap_preset_discovery_metadata_receiver,
) -> bool {
    if kind != CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN || !location.is_null() {
        return false;
    }
    let r = unsafe { &*rx };
    let plugin = clap_universal_plugin_id {
        abi: c"clap".as_ptr(),
        id: DEVICE_ID.as_ptr(),
    };
    for (name, description, tags, _) in FACTORY {
        if !r
            .begin_preset
            .is_some_and(|f| unsafe { f(rx, name.as_ptr(), name.as_ptr()) })
        {
            return false;
        }
        unsafe {
            if let Some(f) = r.add_plugin_id {
                f(rx, &plugin);
            }
            if let Some(f) = r.set_flags {
                f(rx, CLAP_PRESET_DISCOVERY_IS_FACTORY_CONTENT);
            }
            if let (Some(f), Some(d)) = (r.set_description, description) {
                f(rx, d.as_ptr());
            }
            for t in tags {
                if let Some(f) = r.add_feature {
                    f(rx, t.as_ptr());
                }
            }
        }
    }
    true
}

unsafe extern "C" fn get_extension(
    _: *const clap_preset_discovery_provider,
    _: *const c_char,
) -> *const c_void {
    std::ptr::null()
}

pub static PRESET_DISCOVERY: clap_preset_discovery_factory = clap_preset_discovery_factory {
    count: Some(count),
    get_descriptor: Some(descriptor),
    create: Some(create),
};
