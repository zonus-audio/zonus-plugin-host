//! A plug-in's own UI through suil, embedded natively: the host's view goes in as
//! `ui:parent` and the UI places itself there (a Cocoa UI on macOS, X11 on Linux, a window on
//! Windows; suil's toolkit wrappers are not built). Controls go to the UI as port events from the
//! main thread; the UI's writes come back as the person's edits, its touches as gestures.

use super::live::Shared;
use super::processor::LiveCell;
use super::urid::{as_data, map, map_feature, unmap_feature};
use super::world::{World, file_path, text};
use std::cell::{Cell, RefCell};
use std::ffi::{CString, c_int, c_void};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use zonus_lv2_sys::*;
use zonus_plugin_api::*;

/// The UI type embedded on this platform, and the parent it takes.
fn native() -> &'static [u8] {
    if cfg!(target_os = "macos") {
        LV2_UI__CocoaUI
    } else if cfg!(windows) {
        LV2_UI__WindowsUI
    } else {
        LV2_UI__X11UI
    }
}

fn parent_handle(p: ParentWindow) -> Option<*mut c_void> {
    match p {
        ParentWindow::AppKit(v) if cfg!(target_os = "macos") => Some(v as *mut c_void),
        ParentWindow::Win32(h) if cfg!(windows) => Some(h as *mut c_void),
        ParentWindow::X11(w) if !cfg!(any(target_os = "macos", windows)) => {
            Some(w as usize as *mut c_void)
        }
        _ => None,
    }
}

const FALLBACK: (u32, u32) = (640, 480);

/// The UI a plug-in has for this platform.
pub(crate) struct UiChoice {
    uri: CString,
    bundle: CString,
    binary: CString,
}

/// The first UI of the native type (suil says it needs no wrapper).
pub(crate) fn find_ui(world: &World, plugin: *const LilvPlugin) -> Option<UiChoice> {
    let uis = unsafe { lilv_plugin_get_uis(plugin) };
    if uis.is_null() {
        return None;
    }
    let host = world.node(native());
    let mut found = None;
    let mut it = unsafe { lilv_uis_begin(uis) };
    while !unsafe { lilv_uis_is_end(uis, it) } {
        let ui = unsafe { lilv_uis_get(uis, it) };
        let mut kind: *const LilvNode = std::ptr::null();
        let quality =
            unsafe { lilv_ui_is_supported(ui, Some(suil_ui_supported), host.ptr(), &mut kind) };
        if quality == 1 {
            let path =
                |n| file_path(n).and_then(|p| CString::new(p.to_string_lossy().into_owned()).ok());
            let mut bundle = file_path(unsafe { lilv_ui_get_bundle_uri(ui) })
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            if !bundle.ends_with('/') {
                bundle.push('/');
            }
            if let (Ok(uri), Ok(bundle), Some(binary)) = (
                CString::new(text(unsafe { lilv_ui_get_uri(ui) })),
                CString::new(bundle),
                path(unsafe { lilv_ui_get_binary_uri(ui) }),
            ) {
                found = Some(UiChoice {
                    uri,
                    bundle,
                    binary,
                });
                break;
            }
        }
        it = unsafe { lilv_uis_next(uis, it) };
    }
    unsafe { lilv_uis_free(uis) };
    found
}

/// What the UI's callbacks reach (suil's controller).
struct Context {
    shared: Arc<Shared>,
    notifications: Rc<RefCell<Vec<Notification>>>,
    is_param: Vec<bool>,
    requested: Cell<Option<(u32, u32)>>,
    event_transfer: u32,
    atom_transfer: u32,
}

unsafe extern "C" fn write(
    controller: *mut c_void,
    port: u32,
    size: u32,
    protocol: u32,
    buf: *const c_void,
) {
    let c = unsafe { &*(controller as *const Context) };
    if protocol == c.event_transfer || protocol == c.atom_transfer {
        // An atom for an atom input (a `patch:Set`, a note): queued for the next block.
        let atom = unsafe { std::slice::from_raw_parts(buf.cast::<u8>(), size as usize) };
        if atom.len() >= 8 {
            c.shared.ui_in.write2(&port.to_ne_bytes(), atom);
        }
        return;
    }
    if protocol != 0 || size != 4 || !c.is_param.get(port as usize).copied().unwrap_or(false) {
        return;
    }
    let v = unsafe { *(buf as *const f32) };
    c.shared.set(port as usize, v);
    c.notifications.borrow_mut().push(Notification::ParamValue {
        id: ParamId(port),
        value: f64::from(v),
    });
}

unsafe extern "C" fn touch(controller: *mut c_void, port: u32, grabbed: bool) {
    let c = unsafe { &*(controller as *const Context) };
    if c.is_param.get(port as usize).copied().unwrap_or(false) {
        c.notifications
            .borrow_mut()
            .push(Notification::ParamGesture {
                id: ParamId(port),
                begin: grabbed,
            });
    }
}

unsafe extern "C" fn host_resize(handle: LV2UI_Feature_Handle, w: c_int, h: c_int) -> c_int {
    let c = unsafe { &*(handle as *const Context) };
    let (w, h) = (w.max(0) as u32, h.max(0) as u32);
    c.requested.set(Some((w, h)));
    c.notifications
        .borrow_mut()
        .push(Notification::EditorResized {
            width: w,
            height: h,
        });
    0
}

/// The UI's features; boxed so the pointers stay put while the UI lives.
struct Features {
    resize: LV2UI_Resize,
    data_access: LV2_Extension_Data_Feature,
    scale: f32,
    rate: f32,
    options: [LV2_Options_Option; 3],
    list: Vec<LV2_Feature>,
    ptrs: Vec<*const LV2_Feature>,
}

pub(crate) struct Lv2Editor {
    choice: UiChoice,
    plugin_uri: CString,
    ctx: Box<Context>,
    host: *mut SuilHost,
    instance: *mut SuilInstance,
    features: Option<Box<Features>>,
    live: Arc<LiveCell>,
    controls: Vec<usize>,
    sent: Vec<Option<f32>>,
    size: Option<(u32, u32)>,
    opened_at: Option<(ParentWindow, f64)>,
    /// Where the plug-in's output atoms are read into, once allocated.
    atoms: Vec<u8>,
}

impl Lv2Editor {
    pub fn new(
        choice: UiChoice,
        plugin_uri: &str,
        shared: Arc<Shared>,
        notifications: Rc<RefCell<Vec<Notification>>>,
        ports: &[super::ports::Port],
        live: Arc<LiveCell>,
    ) -> Lv2Editor {
        let host = unsafe { suil_host_new(Some(write), None, None, None) };
        unsafe { suil_host_set_touch_func(host, Some(touch)) };
        Lv2Editor {
            choice,
            plugin_uri: CString::new(plugin_uri).unwrap_or_default(),
            ctx: Box::new(Context {
                shared,
                notifications,
                is_param: ports.iter().map(|p| p.is_param()).collect(),
                requested: Cell::new(None),
                event_transfer: map(LV2_ATOM__eventTransfer),
                atom_transfer: map(LV2_ATOM__atomTransfer),
            }),
            host,
            instance: std::ptr::null_mut(),
            features: None,
            live,
            controls: ports
                .iter()
                .filter(|p| {
                    matches!(
                        p.kind,
                        super::ports::Kind::ControlIn | super::ports::Kind::ControlOut
                    )
                })
                .map(|p| p.index as usize)
                .collect(),
            sent: vec![None; ports.len()],
            size: None,
            opened_at: None,
            atoms: vec![0; super::ring::MAX_MESSAGE],
        }
    }

    pub fn is_open(&self) -> bool {
        !self.instance.is_null()
    }

    /// Closes the UI, returning where it was open, for opening it again on another instance.
    pub fn detach(&mut self) -> Option<(ParentWindow, f64)> {
        let at = self.is_open().then_some(self.opened_at).flatten();
        self.close();
        at
    }

    /// The instance the UI reaches through `instance-access` from now on.
    pub fn set_live(&mut self, live: Arc<LiveCell>) {
        self.live = live;
    }

    /// From the main thread: the UI's idle work, and the controls it has not seen yet.
    pub fn idle(&mut self) {
        if self.instance.is_null() {
            return;
        }
        for &i in &self.controls {
            let v = self.ctx.shared.value(i);
            if self.sent[i] != Some(v) {
                self.sent[i] = Some(v);
                unsafe {
                    suil_instance_port_event(
                        self.instance,
                        i as u32,
                        4,
                        0,
                        (&v as *const f32).cast(),
                    )
                };
            }
        }
        // The plug-in's output atoms, as `atom:eventTransfer` (`[port][size][type][body]`: the
        // atom itself follows the port).
        while let Some(msg) = self.ctx.shared.ui_out.read(&mut self.atoms) {
            if msg.len() >= 12 {
                let port = u32::from_ne_bytes(msg[0..4].try_into().unwrap());
                let atom = &msg[4..];
                unsafe {
                    suil_instance_port_event(
                        self.instance,
                        port,
                        atom.len() as u32,
                        self.ctx.event_transfer,
                        atom.as_ptr().cast(),
                    )
                };
            }
        }
        let idle = unsafe {
            suil_instance_extension_data(self.instance, LV2_UI__idleInterface.as_ptr().cast())
        } as *const LV2UI_Idle_Interface;
        if !idle.is_null()
            && let Some(f) = unsafe { (*idle).idle }
            && unsafe { f(suil_instance_get_handle(self.instance)) } != 0
        {
            // The UI closed itself.
            self.close();
        }
    }
}

impl PluginEditor for Lv2Editor {
    fn preferred_size(&self) -> (u32, u32) {
        if let Some(s) = self.size {
            return s;
        }
        if let Some((w, h)) = self.ctx.requested.get()
            && w > 10
            && h > 10
        {
            return (w, h);
        }
        #[cfg(target_os = "macos")]
        if !self.instance.is_null() {
            let widget = unsafe { suil_instance_get_widget(self.instance) };
            if let Some(v) = unsafe { (widget as *const objc2::runtime::AnyObject).as_ref() } {
                return unsafe { crate::cocoa::view_size(v) };
            }
        }
        FALLBACK
    }

    fn can_resize(&self) -> bool {
        true
    }

    fn open(&mut self, parent: ParentWindow, scale: f64) -> PluginResult<()> {
        if self.is_open() {
            return Ok(());
        }
        let at = (parent, scale);
        let parent = parent_handle(parent)
            .filter(|p| !p.is_null())
            .ok_or_else(|| {
                PluginError::Refused("this LV2 UI does not embed in that window".into())
            })?;
        let live = &self.live.0;
        let float = map(LV2_ATOM__Float);
        let ctx: *const Context = &*self.ctx;
        let mut f = Box::new(Features {
            resize: LV2UI_Resize {
                handle: ctx.cast_mut().cast(),
                ui_resize: Some(host_resize),
            },
            data_access: LV2_Extension_Data_Feature {
                data_access: live.descriptor().extension_data,
            },
            scale: scale as f32,
            rate: live.rate as f32,
            options: [LV2_Options_Option::default(); 3],
            list: Vec::new(),
            ptrs: Vec::new(),
        });
        let opt = |key: &'static [u8], value: *const f32| LV2_Options_Option {
            context: LV2_OPTIONS_INSTANCE,
            subject: 0,
            key: map(key),
            size: 4,
            type_: float,
            value: value.cast(),
        };
        f.options[0] = opt(LV2_UI__scaleFactor, &f.scale);
        f.options[1] = opt(LV2_PARAMETERS__sampleRate, &f.rate);
        let feature = |uri: &'static [u8], data: *mut c_void| LV2_Feature {
            URI: uri.as_ptr().cast(),
            data,
        };
        f.list = vec![
            feature(LV2_UI__parent, parent),
            feature(LV2_UI__resize, as_data(&f.resize)),
            feature(LV2_URID__map, as_data(map_feature())),
            feature(LV2_URID__unmap, as_data(unmap_feature())),
            feature(LV2_INSTANCE_ACCESS_URI, live.handle()),
            feature(LV2_DATA_ACCESS_URI, as_data(&f.data_access)),
            feature(LV2_OPTIONS__options, as_data(f.options.as_ptr())),
        ];
        f.ptrs = f.list.iter().map(|x| x as *const LV2_Feature).collect();
        f.ptrs.push(std::ptr::null());
        let kind = native();
        let instance = unsafe {
            suil_instance_new(
                self.host,
                ctx.cast_mut().cast(),
                kind.as_ptr().cast(),
                self.plugin_uri.as_ptr(),
                self.choice.uri.as_ptr(),
                kind.as_ptr().cast(),
                self.choice.bundle.as_ptr(),
                self.choice.binary.as_ptr(),
                f.ptrs.as_ptr(),
            )
        };
        if instance.is_null() {
            return Err(PluginError::Refused("the LV2 UI did not open".into()));
        }
        self.instance = instance;
        self.features = Some(f);
        self.opened_at = Some(at);
        self.ctx.shared.ui_open.store(true, Ordering::Release);
        self.sent.fill(None);
        Ok(())
    }

    fn set_size(&mut self, width: u32, height: u32) -> (u32, u32) {
        if !self.instance.is_null() {
            let r = unsafe {
                suil_instance_extension_data(self.instance, LV2_UI__resize.as_ptr().cast())
            } as *const LV2UI_Resize;
            if !r.is_null()
                && let Some(f) = unsafe { (*r).ui_resize }
            {
                unsafe {
                    f(
                        suil_instance_get_handle(self.instance),
                        width as c_int,
                        height as c_int,
                    )
                };
            }
        }
        self.size = Some((width, height));
        (width, height)
    }

    fn close(&mut self) {
        self.ctx.shared.ui_open.store(false, Ordering::Release);
        if !self.instance.is_null() {
            unsafe { suil_instance_free(self.instance) };
            self.instance = std::ptr::null_mut();
        }
        self.features = None;
        self.size = None;
        self.ctx.requested.set(None);
    }
}

impl Drop for Lv2Editor {
    fn drop(&mut self) {
        self.close();
        unsafe { suil_host_free(self.host) };
    }
}
