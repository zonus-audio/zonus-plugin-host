//! The COM objects the host implements for a plugin: the host application (which also makes
//! messages and attribute lists), messages, attribute lists, memory streams, the component
//! handler and the plug frame.

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_void};
use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use vst3::{Class, ComPtr, ComWrapper, Interface};

fn tuid_of<I: Interface>() -> TUID {
    I::IID.map(|b| b as std::ffi::c_char)
}

fn same(a: *const TUID, b: &TUID) -> bool {
    !a.is_null() && unsafe { &*a } == b
}

// --- IHostApplication ---------------------------------------------------------------------------

pub struct HostApplication;

impl Class for HostApplication {
    type Interfaces = (IHostApplication,);
}

impl IHostApplicationTrait for HostApplication {
    unsafe fn getName(&self, name: *mut String128) -> tresult {
        let dst = unsafe { &mut *name };
        for (d, s) in dst
            .iter_mut()
            .zip("Zonus".encode_utf16().chain(std::iter::once(0)))
        {
            *d = s as TChar;
        }
        kResultOk
    }

    /// The host makes the messages a component and its controller send each other.
    unsafe fn createInstance(
        &self,
        cid: *mut TUID,
        iid: *mut TUID,
        obj: *mut *mut c_void,
    ) -> tresult {
        let made: Option<ComPtr<FUnknown>> = if same(cid, &tuid_of::<IMessage>()) {
            ComWrapper::new(Message::default()).to_com_ptr::<FUnknown>()
        } else if same(cid, &tuid_of::<IAttributeList>()) {
            ComWrapper::new(AttributeList::default()).to_com_ptr::<FUnknown>()
        } else {
            None
        };
        match made {
            Some(p) => unsafe { ((*(*p.as_ptr()).vtbl).queryInterface)(p.as_ptr(), iid, obj) },
            None => {
                unsafe { *obj = std::ptr::null_mut() };
                kResultFalse
            }
        }
    }
}

// --- IMessage, IAttributeList -------------------------------------------------------------------

pub struct Message {
    id: Mutex<CString>,
    attributes: ComPtr<IAttributeList>,
}

impl Default for Message {
    fn default() -> Self {
        let attributes = ComWrapper::new(AttributeList::default())
            .to_com_ptr::<IAttributeList>()
            .expect("an attribute list");
        Self {
            id: Mutex::new(CString::default()),
            attributes,
        }
    }
}

unsafe impl Send for Message {}
unsafe impl Sync for Message {}

impl Class for Message {
    type Interfaces = (IMessage,);
}

impl IMessageTrait for Message {
    unsafe fn getMessageID(&self) -> FIDString {
        // Valid until the next setMessageID: the CString lives in the message.
        self.id.lock().map_or(std::ptr::null(), |id| id.as_ptr())
    }

    unsafe fn setMessageID(&self, id: FIDString) {
        if let Ok(mut slot) = self.id.lock() {
            *slot = if id.is_null() {
                CString::default()
            } else {
                unsafe { CStr::from_ptr(id) }.to_owned()
            };
        }
    }

    unsafe fn getAttributes(&self) -> *mut IAttributeList {
        // Not add-ref'd: the message owns it, the caller borrows it (as the SDK's HostMessage).
        self.attributes.as_ptr()
    }
}

enum Value {
    Int(i64),
    Float(f64),
    Text(Vec<TChar>),
    Binary(Vec<u8>),
}

#[derive(Default)]
pub struct AttributeList {
    values: Mutex<HashMap<String, Value>>,
}

impl Class for AttributeList {
    type Interfaces = (IAttributeList,);
}

fn key(id: IAttrID) -> Option<String> {
    (!id.is_null()).then(|| unsafe { CStr::from_ptr(id) }.to_string_lossy().into_owned())
}

impl IAttributeListTrait for AttributeList {
    unsafe fn setInt(&self, id: IAttrID, value: int64) -> tresult {
        self.set(id, Value::Int(value))
    }

    unsafe fn getInt(&self, id: IAttrID, value: *mut int64) -> tresult {
        self.get(id, |v| match v {
            Value::Int(i) => {
                let _: () = unsafe { *value = *i };
                Some(())
            }
            _ => None,
        })
    }

    unsafe fn setFloat(&self, id: IAttrID, value: f64) -> tresult {
        self.set(id, Value::Float(value))
    }

    unsafe fn getFloat(&self, id: IAttrID, value: *mut f64) -> tresult {
        self.get(id, |v| match v {
            Value::Float(f) => {
                let _: () = unsafe { *value = *f };
                Some(())
            }
            _ => None,
        })
    }

    unsafe fn setString(&self, id: IAttrID, string: *const TChar) -> tresult {
        if string.is_null() {
            return kInvalidArgument;
        }
        let mut text = Vec::new();
        let mut i = 0;
        while unsafe { *string.add(i) } != 0 {
            text.push(unsafe { *string.add(i) });
            i += 1;
        }
        self.set(id, Value::Text(text))
    }

    unsafe fn getString(&self, id: IAttrID, string: *mut TChar, size_in_bytes: uint32) -> tresult {
        let room = size_in_bytes as usize / size_of::<TChar>();
        self.get(id, |v| match v {
            Value::Text(t) if room > 0 => {
                let n = t.len().min(room - 1);
                unsafe {
                    std::ptr::copy_nonoverlapping(t.as_ptr(), string, n);
                    *string.add(n) = 0;
                }
                Some(())
            }
            _ => None,
        })
    }

    unsafe fn setBinary(&self, id: IAttrID, data: *const c_void, size: uint32) -> tresult {
        let bytes = if data.is_null() {
            Vec::new()
        } else {
            unsafe { std::slice::from_raw_parts(data.cast::<u8>(), size as usize) }.to_vec()
        };
        self.set(id, Value::Binary(bytes))
    }

    unsafe fn getBinary(
        &self,
        id: IAttrID,
        data: *mut *const c_void,
        size: *mut uint32,
    ) -> tresult {
        // The pointer stays valid while the list lives and the attribute is not replaced.
        self.get(id, |v| match v {
            Value::Binary(b) => {
                unsafe {
                    *data = b.as_ptr().cast();
                    *size = b.len() as u32;
                }
                Some(())
            }
            _ => None,
        })
    }
}

impl AttributeList {
    fn set(&self, id: IAttrID, v: Value) -> tresult {
        match (key(id), self.values.lock()) {
            (Some(k), Ok(mut map)) => {
                map.insert(k, v);
                kResultOk
            }
            _ => kInvalidArgument,
        }
    }

    fn get(&self, id: IAttrID, f: impl FnOnce(&Value) -> Option<()>) -> tresult {
        let Some(k) = key(id) else {
            return kInvalidArgument;
        };
        let Ok(map) = self.values.lock() else {
            return kResultFalse;
        };
        match map.get(&k).and_then(f) {
            Some(()) => kResultOk,
            None => kResultFalse,
        }
    }
}

// --- IBStream -----------------------------------------------------------------------------------

/// A memory stream: what a plugin writes its state into and reads it back from.
#[derive(Default)]
pub struct MemoryStream {
    data: Mutex<(Vec<u8>, usize)>,
}

impl Class for MemoryStream {
    type Interfaces = (IBStream,);
}

impl MemoryStream {
    pub fn with(bytes: &[u8]) -> Self {
        Self {
            data: Mutex::new((bytes.to_vec(), 0)),
        }
    }

    pub fn bytes(&self) -> Vec<u8> {
        self.data.lock().map(|d| d.0.clone()).unwrap_or_default()
    }

    pub fn rewind(&self) {
        if let Ok(mut d) = self.data.lock() {
            d.1 = 0;
        }
    }
}

impl IBStreamTrait for MemoryStream {
    unsafe fn read(&self, buffer: *mut c_void, n: int32, read: *mut int32) -> tresult {
        let Ok(mut d) = self.data.lock() else {
            return kResultFalse;
        };
        let (bytes, at) = &mut *d;
        let count = (n.max(0) as usize).min(bytes.len().saturating_sub(*at));
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr().add(*at), buffer.cast::<u8>(), count)
        };
        *at += count;
        if !read.is_null() {
            unsafe { *read = count as i32 };
        }
        kResultOk
    }

    unsafe fn write(&self, buffer: *mut c_void, n: int32, written: *mut int32) -> tresult {
        let Ok(mut d) = self.data.lock() else {
            return kResultFalse;
        };
        let (bytes, at) = &mut *d;
        let src = unsafe { std::slice::from_raw_parts(buffer.cast::<u8>(), n.max(0) as usize) };
        let end = *at + src.len();
        if bytes.len() < end {
            bytes.resize(end, 0);
        }
        bytes[*at..end].copy_from_slice(src);
        *at = end;
        if !written.is_null() {
            unsafe { *written = src.len() as i32 };
        }
        kResultOk
    }

    unsafe fn seek(&self, pos: int64, mode: int32, result: *mut int64) -> tresult {
        let Ok(mut d) = self.data.lock() else {
            return kResultFalse;
        };
        use IBStream_::IStreamSeekMode_::*;
        let base = match mode as i64 {
            m if m == kIBSeekSet as i64 => 0,
            m if m == kIBSeekCur as i64 => d.1 as i64,
            m if m == kIBSeekEnd as i64 => d.0.len() as i64,
            _ => return kInvalidArgument,
        };
        let to = base + pos;
        if to < 0 {
            return kInvalidArgument;
        }
        d.1 = to as usize;
        if !result.is_null() {
            unsafe { *result = to };
        }
        kResultOk
    }

    unsafe fn tell(&self, pos: *mut int64) -> tresult {
        let Ok(d) = self.data.lock() else {
            return kResultFalse;
        };
        if !pos.is_null() {
            unsafe { *pos = d.1 as i64 };
        }
        kResultOk
    }
}

// --- IComponentHandler, IPlugFrame --------------------------------------------------------------

/// An edit the controller reported, for the main thread to announce and forward.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Edit {
    Begin(ParamID),
    Perform(ParamID, f64),
    End(ParamID),
}

/// What the controller and the editor tell the host; read on the main thread.
#[derive(Default)]
pub struct HandlerState {
    pub edits: Mutex<Vec<Edit>>,
    pub restart_flags: AtomicI32,
    /// `width << 32 | height` of the last resize request, 0 for none.
    pub resize: AtomicU64,
}

pub struct ComponentHandler(pub std::sync::Arc<HandlerState>);

impl Class for ComponentHandler {
    type Interfaces = (IComponentHandler,);
}

impl ComponentHandler {
    fn edit(&self, e: Edit) -> tresult {
        if let Ok(mut edits) = self.0.edits.lock() {
            edits.push(e);
        }
        kResultOk
    }
}

impl IComponentHandlerTrait for ComponentHandler {
    unsafe fn beginEdit(&self, id: ParamID) -> tresult {
        self.edit(Edit::Begin(id))
    }

    unsafe fn performEdit(&self, id: ParamID, value: ParamValue) -> tresult {
        self.edit(Edit::Perform(id, value))
    }

    unsafe fn endEdit(&self, id: ParamID) -> tresult {
        self.edit(Edit::End(id))
    }

    unsafe fn restartComponent(&self, flags: int32) -> tresult {
        self.0.restart_flags.fetch_or(flags, Ordering::AcqRel);
        kResultOk
    }
}

pub struct PlugFrame(pub std::sync::Arc<HandlerState>);

#[cfg(not(all(unix, not(target_os = "macos"))))]
impl Class for PlugFrame {
    type Interfaces = (IPlugFrame,);
}

/// On Linux the frame is the editor's run loop too (`run_loop`).
#[cfg(all(unix, not(target_os = "macos")))]
impl Class for PlugFrame {
    type Interfaces = (IPlugFrame, Linux::IRunLoop);
}

#[cfg(all(unix, not(target_os = "macos")))]
impl Linux::IRunLoopTrait for PlugFrame {
    unsafe fn registerEventHandler(
        &self,
        handler: *mut Linux::IEventHandler,
        fd: Linux::FileDescriptor,
    ) -> tresult {
        super::run_loop::register_event_handler(handler, fd)
    }
    unsafe fn unregisterEventHandler(&self, handler: *mut Linux::IEventHandler) -> tresult {
        super::run_loop::unregister_event_handler(handler)
    }
    unsafe fn registerTimer(
        &self,
        handler: *mut Linux::ITimerHandler,
        ms: Linux::TimerInterval,
    ) -> tresult {
        super::run_loop::register_timer(handler, ms)
    }
    unsafe fn unregisterTimer(&self, handler: *mut Linux::ITimerHandler) -> tresult {
        super::run_loop::unregister_timer(handler)
    }
}

impl IPlugFrameTrait for PlugFrame {
    /// Recorded and announced as `EditorResized`; the app resizes its view and then the editor
    /// (`set_size`, which calls `onSize`), as the spec asks.
    unsafe fn resizeView(&self, _view: *mut IPlugView, size: *mut ViewRect) -> tresult {
        let Some(r) = (unsafe { size.as_ref() }) else {
            return kInvalidArgument;
        };
        let (w, h) = (
            (r.right - r.left).max(0) as u64,
            (r.bottom - r.top).max(0) as u64,
        );
        self.0.resize.store((w << 32) | h, Ordering::Release);
        kResultOk
    }
}
