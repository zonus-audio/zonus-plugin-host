//! The edit controller, a class of its own: parameters, the controller's half of the state, the
//! editor, and edits sent to the host's component handler.

use crate::probe::{self, Counter};
use crate::processor::{Atomic, GAIN, HIDDEN, MODE, PEAK};
use crate::util::{copy_wstring, read_wstring};
use std::ffi::CStr;
use std::sync::Mutex;
use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use vst3::{Class, ComPtr, ComRef, ComWrapper, uid};

pub struct Controller {
    values: [Atomic; 4],
    touches: Atomic,
    handler: Mutex<Option<ComPtr<IComponentHandler>>>,
}

unsafe impl Send for Controller {}
unsafe impl Sync for Controller {}

/// The component handler of the controller made last, for the exported edit functions.
static LAST_HANDLER: Mutex<usize> = Mutex::new(0);

impl Class for Controller {
    type Interfaces = (IEditController, IConnectionPoint);
}

/// (id, title, units, step count, default normalised, flags, plain max)
const PARAMS: [(ParamID, &str, &str, i32, f64, i32, f64); 4] = [
    (
        GAIN,
        "Gain",
        "x",
        0,
        0.5,
        ParameterInfo_::ParameterFlags_::kCanAutomate,
        2.0,
    ),
    (
        MODE,
        "Sidechain",
        "",
        1,
        0.0,
        ParameterInfo_::ParameterFlags_::kCanAutomate,
        1.0,
    ),
    (
        HIDDEN,
        "Hidden",
        "",
        0,
        0.0,
        ParameterInfo_::ParameterFlags_::kIsHidden,
        1.0,
    ),
    (
        PEAK,
        "Peak",
        "",
        0,
        0.0,
        ParameterInfo_::ParameterFlags_::kIsReadOnly,
        4.0,
    ),
];

fn plain_max(id: ParamID) -> f64 {
    PARAMS.iter().find(|p| p.0 == id).map_or(1.0, |p| p.6)
}

impl Controller {
    pub const CID: TUID = uid(0x5A6F6E75, 0x73565354, 0x43747231, 0x00000002);

    pub fn new() -> Self {
        probe::bump(Counter::ControllersAlive);
        Self {
            values: [
                Atomic::new(0.5),
                Atomic::new(0.0),
                Atomic::new(0.0),
                Atomic::new(0.0),
            ],
            touches: Atomic::new(0.0),
            handler: Mutex::new(None),
        }
    }

    fn value(&self, id: ParamID) -> Option<&Atomic> {
        self.values.get(id as usize)
    }
}

impl Drop for Controller {
    fn drop(&mut self) {
        probe::drop_one(Counter::ControllersAlive);
    }
}

impl IPluginBaseTrait for Controller {
    unsafe fn initialize(&self, _context: *mut FUnknown) -> tresult {
        probe::journal("controller.initialize");
        kResultOk
    }

    unsafe fn terminate(&self) -> tresult {
        *self.handler.lock().unwrap() = None;
        probe::journal("controller.terminate");
        kResultOk
    }
}

impl IConnectionPointTrait for Controller {
    unsafe fn connect(&self, _other: *mut IConnectionPoint) -> tresult {
        probe::bump(Counter::Connections);
        kResultOk
    }

    unsafe fn disconnect(&self, _other: *mut IConnectionPoint) -> tresult {
        kResultOk
    }

    unsafe fn notify(&self, message: *mut IMessage) -> tresult {
        let Some(m) = (unsafe { ComRef::from_raw(message) }) else {
            return kInvalidArgument;
        };
        let id = unsafe { CStr::from_ptr(m.getMessageID()) }
            .to_string_lossy()
            .into_owned();
        let mut value = -1;
        if let Some(a) = unsafe { ComRef::from_raw(m.getAttributes()) } {
            unsafe { a.getInt(c"value".as_ptr(), &mut value) };
        }
        probe::bump(Counter::Messages);
        probe::journal(format!("controller.notify {id} {value}"));
        kResultOk
    }
}

impl IEditControllerTrait for Controller {
    unsafe fn setComponentState(&self, state: *mut IBStream) -> tresult {
        let Some(s) = (unsafe { ComRef::from_raw(state) }) else {
            return kInvalidArgument;
        };
        let mut buf = [0u8; 28];
        let mut n = 0;
        if unsafe { s.read(buf.as_mut_ptr().cast(), 28, &mut n) } != kResultOk
            || n != 28
            || &buf[..4] != b"ZV3C"
        {
            return kResultFalse;
        }
        for i in 0..3 {
            self.values[i].set(f64::from_le_bytes(
                buf[4 + i * 8..12 + i * 8].try_into().unwrap(),
            ));
        }
        probe::journal("controller.setComponentState");
        kResultOk
    }

    unsafe fn setState(&self, state: *mut IBStream) -> tresult {
        let Some(s) = (unsafe { ComRef::from_raw(state) }) else {
            return kInvalidArgument;
        };
        let mut buf = [0u8; 12];
        let mut n = 0;
        if unsafe { s.read(buf.as_mut_ptr().cast(), 12, &mut n) } != kResultOk
            || n != 12
            || &buf[..4] != b"ZV3E"
        {
            return kResultFalse;
        }
        self.touches
            .set(f64::from_le_bytes(buf[4..].try_into().unwrap()));
        kResultOk
    }

    unsafe fn getState(&self, state: *mut IBStream) -> tresult {
        let Some(s) = (unsafe { ComRef::from_raw(state) }) else {
            return kInvalidArgument;
        };
        let mut bytes = b"ZV3E".to_vec();
        bytes.extend_from_slice(&self.touches.get().to_le_bytes());
        let mut n = 0;
        if unsafe { s.write(bytes.as_mut_ptr().cast(), bytes.len() as i32, &mut n) } != kResultOk {
            return kResultFalse;
        }
        kResultOk
    }

    unsafe fn getParameterCount(&self) -> i32 {
        PARAMS.len() as i32
    }

    unsafe fn getParameterInfo(&self, index: i32, info: *mut ParameterInfo) -> tresult {
        let Some(&(id, title, units, steps, default, flags, _)) = PARAMS.get(index as usize) else {
            return kInvalidArgument;
        };
        let info = unsafe { &mut *info };
        info.id = id;
        copy_wstring(title, &mut info.title);
        copy_wstring(title, &mut info.shortTitle);
        copy_wstring(units, &mut info.units);
        info.stepCount = steps;
        info.defaultNormalizedValue = default;
        info.unitId = 0;
        info.flags = flags;
        kResultOk
    }

    unsafe fn getParamStringByValue(
        &self,
        id: ParamID,
        normalized: ParamValue,
        string: *mut String128,
    ) -> tresult {
        let text = match id {
            GAIN => format!("{:.2}x", normalized * 2.0),
            MODE => (if normalized >= 0.5 { "On" } else { "Off" }).to_string(),
            _ => return kResultFalse,
        };
        copy_wstring(&text, unsafe { &mut *string });
        kResultOk
    }

    unsafe fn getParamValueByString(
        &self,
        id: ParamID,
        string: *mut TChar,
        normalized: *mut ParamValue,
    ) -> tresult {
        let text = unsafe { read_wstring(string) };
        let v = match id {
            GAIN => text
                .trim()
                .trim_end_matches('x')
                .parse::<f64>()
                .ok()
                .map(|x| x / 2.0),
            MODE => match text.trim() {
                "On" => Some(1.0),
                "Off" => Some(0.0),
                _ => None,
            },
            _ => None,
        };
        match v {
            Some(v) => {
                unsafe { *normalized = v };
                kResultOk
            }
            None => kResultFalse,
        }
    }

    unsafe fn normalizedParamToPlain(&self, id: ParamID, normalized: ParamValue) -> ParamValue {
        let p = normalized * plain_max(id);
        if id == MODE { p.round() } else { p }
    }

    unsafe fn plainParamToNormalized(&self, id: ParamID, plain: ParamValue) -> ParamValue {
        (plain / plain_max(id)).clamp(0.0, 1.0)
    }

    unsafe fn getParamNormalized(&self, id: ParamID) -> ParamValue {
        self.value(id).map_or(0.0, Atomic::get)
    }

    unsafe fn setParamNormalized(&self, id: ParamID, value: ParamValue) -> tresult {
        match self.value(id) {
            Some(v) => {
                v.set(if id == MODE { value.round() } else { value });
                kResultOk
            }
            None => kInvalidArgument,
        }
    }

    unsafe fn setComponentHandler(&self, handler: *mut IComponentHandler) -> tresult {
        let h = unsafe { ComRef::from_raw(handler) }.map(|r| r.to_com_ptr());
        *LAST_HANDLER.lock().unwrap() = h.as_ref().map_or(0, |p| p.as_ptr() as usize);
        *self.handler.lock().unwrap() = h;
        kResultOk
    }

    unsafe fn createView(&self, name: FIDString) -> *mut IPlugView {
        if name.is_null() || unsafe { CStr::from_ptr(name) } != c"editor" {
            return std::ptr::null_mut();
        }
        ComWrapper::new(crate::view::View::new())
            .to_com_ptr::<IPlugView>()
            .map_or(std::ptr::null_mut(), |p| p.into_raw())
    }
}

fn with_handler(f: impl FnOnce(ComRef<IComponentHandler>) -> tresult) -> bool {
    let p = *LAST_HANDLER.lock().unwrap() as *mut IComponentHandler;
    unsafe { ComRef::from_raw(p) }.is_some_and(|h| f(h) == kResultOk)
}

/// A person turns the gain knob in the editor: begin, perform `normalized`, end.
#[unsafe(no_mangle)]
pub extern "C" fn zonus_vst3_test_touch(normalized: f64) -> bool {
    with_handler(|h| unsafe {
        h.beginEdit(GAIN);
        h.performEdit(GAIN, normalized);
        h.endEdit(GAIN)
    })
}

/// The plugin asks the host to restart it (`RestartFlags`).
#[unsafe(no_mangle)]
pub extern "C" fn zonus_vst3_test_restart(flags: i32) -> bool {
    with_handler(|h| unsafe { h.restartComponent(flags) })
}
