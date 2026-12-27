//! The plugin half: ports, `run`, state, the worker.

use crate::probe::{self, Counter};
use crate::{FILE_KEY, LEVEL_KEY, NOTES_KEY, URI, feature, map, map_c};
use std::ffi::{c_char, c_void};
use zonus_lv2_sys::atom::{ObjectWriter, SequenceWriter, object_properties, sequence_events};
use zonus_lv2_sys::*;

pub struct Descriptor(pub LV2_Descriptor);
unsafe impl Sync for Descriptor {}

pub static DESCRIPTOR: Descriptor = Descriptor(LV2_Descriptor {
    URI: URI.as_ptr(),
    instantiate: Some(instantiate),
    connect_port: Some(connect_port),
    activate: Some(activate),
    run: Some(run),
    deactivate: Some(deactivate),
    cleanup: Some(cleanup),
    extension_data: Some(extension_data),
});

pub const LATENCY: f32 = 32.0;

/// The thread `run` last ran on, so `work` can say it ran elsewhere. (The host's thread names
/// are not visible here: this library has its own copy of `std`.)
static RUN_THREAD: std::sync::Mutex<Option<std::thread::ThreadId>> = std::sync::Mutex::new(None);

struct Urids {
    midi: LV2_URID,
    sequence: LV2_URID,
    int: LV2_URID,
    float: LV2_URID,
    long: LV2_URID,
    double: LV2_URID,
    object: LV2_URID,
    blank: LV2_URID,
    position: LV2_URID,
    bpm: LV2_URID,
    bar: LV2_URID,
    bar_beat: LV2_URID,
    speed: LV2_URID,
    frame: LV2_URID,
    notes: LV2_URID,
    max_block: LV2_URID,
    urid: LV2_URID,
    patch_set: LV2_URID,
    patch_get: LV2_URID,
    property: LV2_URID,
    value: LV2_URID,
    file: LV2_URID,
    path: LV2_URID,
    level: LV2_URID,
}

const PORTS: usize = 13;

struct Plugin {
    ports: [*mut c_void; PORTS],
    urids: Urids,
    schedule: *const LV2_Worker_Schedule,
    notes: i32,
    /// The `patch:writable` parameter `#level`, set by `patch:Set`.
    level: f32,
    last_time: String,
}

fn port_f(p: &Plugin, i: usize) -> f32 {
    let ptr = p.ports[i] as *const f32;
    if ptr.is_null() { 0.0 } else { unsafe { *ptr } }
}

unsafe extern "C" fn instantiate(
    _: *const LV2_Descriptor,
    rate: f64,
    bundle: *const c_char,
    features: *const *const LV2_Feature,
) -> LV2_Handle {
    let m = unsafe { feature(features, LV2_URID__map) } as *const LV2_URID_Map;
    if m.is_null() {
        probe::journal("instantiate refused: no urid:map");
        return std::ptr::null_mut();
    }
    let urids = unsafe {
        Urids {
            midi: map(m, LV2_MIDI__MidiEvent),
            sequence: map(m, LV2_ATOM__Sequence),
            int: map(m, LV2_ATOM__Int),
            float: map(m, LV2_ATOM__Float),
            long: map(m, LV2_ATOM__Long),
            double: map(m, LV2_ATOM__Double),
            object: map(m, LV2_ATOM__Object),
            blank: map(m, LV2_ATOM__Blank),
            position: map(m, LV2_TIME__Position),
            bpm: map(m, LV2_TIME__beatsPerMinute),
            bar: map(m, LV2_TIME__bar),
            bar_beat: map(m, LV2_TIME__barBeat),
            speed: map(m, LV2_TIME__speed),
            frame: map(m, LV2_TIME__frame),
            notes: map_c(m, NOTES_KEY),
            max_block: map(m, LV2_BUF_SIZE__maxBlockLength),
            urid: map(m, LV2_ATOM__URID),
            patch_set: map(m, LV2_PATCH__Set),
            patch_get: map(m, LV2_PATCH__Get),
            property: map(m, LV2_PATCH__property),
            value: map(m, LV2_PATCH__value),
            level: map_c(m, LEVEL_KEY),
            file: map_c(m, FILE_KEY),
            path: map(m, LV2_ATOM__Path),
        }
    };
    let mut max_block = 0i64;
    let opts = unsafe { feature(features, LV2_OPTIONS__options) } as *const LV2_Options_Option;
    if !opts.is_null() {
        let mut o = opts;
        unsafe {
            while (*o).key != 0 {
                if (*o).key == urids.max_block && (*o).type_ == urids.int {
                    max_block = i64::from(*((*o).value as *const i32));
                }
                o = o.add(1);
            }
        }
    }
    let schedule = unsafe { feature(features, LV2_WORKER__schedule) } as *const LV2_Worker_Schedule;
    probe::journal(format!(
        "instantiate rate={rate} bundle_ends_with_slash={} max_block={max_block} worker={}",
        crate::cstr(bundle).ends_with('/'),
        !schedule.is_null()
    ));
    probe::bump(Counter::Instantiated);
    probe::bump(Counter::Alive);
    Box::into_raw(Box::new(Plugin {
        ports: [std::ptr::null_mut(); PORTS],
        urids,
        schedule,
        notes: 0,
        level: 1.0,
        last_time: String::new(),
    }))
    .cast()
}

unsafe extern "C" fn connect_port(h: LV2_Handle, port: u32, data: *mut c_void) {
    let p = unsafe { &mut *(h as *mut Plugin) };
    if let Some(slot) = p.ports.get_mut(port as usize) {
        *slot = data;
    }
}

unsafe extern "C" fn activate(h: LV2_Handle) {
    let p = unsafe { &*(h as *const Plugin) };
    probe::journal("activate");
    probe::journal(format!("cutoff={}", port_f(p, 12)));
}

unsafe extern "C" fn deactivate(_: LV2_Handle) {
    probe::journal("deactivate");
}

unsafe extern "C" fn cleanup(h: LV2_Handle) {
    drop(unsafe { Box::from_raw(h as *mut Plugin) });
    probe::drop_one(Counter::Alive);
    probe::journal("cleanup");
}

fn read_number(u: &Urids, kind: u32, v: &[u8]) -> Option<f64> {
    let a = |n: usize| v.get(..n);
    Some(if kind == u.float {
        f64::from(f32::from_ne_bytes(a(4)?.try_into().ok()?))
    } else if kind == u.double {
        f64::from_ne_bytes(a(8)?.try_into().ok()?)
    } else if kind == u.int {
        f64::from(i32::from_ne_bytes(a(4)?.try_into().ok()?))
    } else if kind == u.long {
        i64::from_ne_bytes(a(8)?.try_into().ok()?) as f64
    } else {
        return None;
    })
}

unsafe extern "C" fn run(h: LV2_Handle, n: u32) {
    let p = unsafe { &mut *(h as *mut Plugin) };
    probe::bump(Counter::Runs);
    *RUN_THREAD.lock().unwrap() = Some(std::thread::current().id());
    let n = n as usize;
    let out_seq = p.ports[11] as *mut LV2_Atom_Sequence;
    let mut out = (!out_seq.is_null()).then(|| unsafe {
        let cap = (*out_seq).atom.size as usize + std::mem::size_of::<LV2_Atom>();
        SequenceWriter::new(out_seq.cast(), cap, p.urids.sequence)
    });
    let in_seq = p.ports[10] as *const LV2_Atom_Sequence;
    if !in_seq.is_null() {
        for (t, kind, body) in unsafe { sequence_events(in_seq) } {
            if kind == p.urids.midi && body.len() >= 3 {
                let status = body[0] & 0xf0;
                if status == 0x90 && body[2] > 0 {
                    p.notes += 1;
                    probe::bump(Counter::NotesIn);
                    if let Some(w) = out.as_mut() {
                        w.push(
                            t,
                            p.urids.midi,
                            &[body[0], body[1].saturating_add(12), body[2]],
                        );
                    }
                } else if status == 0xb0 && body[1] == 20 && !p.schedule.is_null() {
                    let s = unsafe { &*p.schedule };
                    let payload = u32::from(body[2]);
                    unsafe {
                        (s.schedule_work.unwrap())(s.handle, 4, (&payload as *const u32).cast())
                    };
                }
            } else if kind == p.urids.object || kind == p.urids.blank {
                let (otype, props) = object_properties(body);
                if otype == p.urids.patch_set {
                    let (mut property, mut value) = (0, None);
                    for (key, kind, v) in props {
                        if key == p.urids.property && kind == p.urids.urid && v.len() == 4 {
                            property = u32::from_ne_bytes(v.try_into().unwrap());
                        } else if key == p.urids.value {
                            value = read_number(&p.urids, kind, v);
                        }
                    }
                    if property == p.urids.level
                        && let Some(v) = value
                    {
                        p.level = v as f32;
                        probe::journal(format!("patch.set level={}", p.level));
                    }
                } else if otype == p.urids.patch_get {
                    let mut buf = [0u8; 64];
                    let mut o = ObjectWriter::new(&mut buf, p.urids.patch_set);
                    o.property(p.urids.property, p.urids.urid, &p.urids.level.to_ne_bytes());
                    o.property(p.urids.value, p.urids.float, &p.level.to_ne_bytes());
                    let body = o.finish();
                    if let Some(w) = out.as_mut() {
                        w.push(t, p.urids.object, body);
                    }
                } else if otype == p.urids.position {
                    let mut line = String::from("time");
                    for (key, kind, v) in props {
                        let name = if key == p.urids.bpm {
                            "bpm"
                        } else if key == p.urids.bar {
                            "bar"
                        } else if key == p.urids.bar_beat {
                            "barBeat"
                        } else if key == p.urids.speed {
                            "speed"
                        } else if key == p.urids.frame {
                            "frame"
                        } else {
                            continue;
                        };
                        if let Some(x) = read_number(&p.urids, kind, v) {
                            line.push_str(&format!(" {name}={x}"));
                        }
                    }
                    if line != p.last_time {
                        probe::journal(line.clone());
                        p.last_time = line;
                    }
                }
            }
        }
    }

    let (gain, mode, invert) = (port_f(p, 5), port_f(p, 6), port_f(p, 7) > 0.5);
    let sign = if invert { -1.0 } else { 1.0 };
    let get = |i: usize| -> &[f32] {
        let ptr = p.ports[i] as *const f32;
        if ptr.is_null() {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(ptr, n) }
        }
    };
    let (l, r, side) = (get(0), get(1), get(2));
    let (ol, or) = (p.ports[3] as *mut f32, p.ports[4] as *mut f32);
    let mut peak = 0.0f32;
    if !ol.is_null() && !or.is_null() && l.len() == n && r.len() == n {
        for i in 0..n {
            let s = side.get(i).copied().unwrap_or(0.0);
            let g = gain * sign * p.level;
            let (a, b) = ((l[i] + s) * g, (r[i] + s) * g);
            let (a, b) = match mode as i32 {
                1 => (b, a),
                2 => ((a + b) * 0.5, (a + b) * 0.5),
                _ => (a, b),
            };
            unsafe {
                *ol.add(i) = a;
                *or.add(i) = b;
            }
            peak = peak.max(a.abs()).max(b.abs());
        }
    }
    for (i, v) in [(8, peak), (9, LATENCY)] {
        let ptr = p.ports[i] as *mut f32;
        if !ptr.is_null() {
            unsafe { *ptr = v };
        }
    }
}

/// Gives a path back to the host that made it.
unsafe fn free_path(features: *const *const LV2_Feature, path: *mut c_char) {
    let f = unsafe { feature(features, LV2_STATE__freePath) } as *const LV2_State_Free_Path;
    if !f.is_null() {
        unsafe { ((*f).free_path.unwrap())((*f).handle, path) };
    }
}

unsafe extern "C" fn save(
    h: LV2_Handle,
    store: LV2_State_Store_Function,
    handle: LV2_State_Handle,
    _flags: u32,
    features: *const *const LV2_Feature,
) -> LV2_State_Status {
    let p = unsafe { &*(h as *const Plugin) };
    probe::journal(format!("state.save notes={}", p.notes));
    let paths = unsafe { feature(features, LV2_STATE__mapPath) } as *const LV2_State_Map_Path;
    if let (Some(file), false) = (probe::file(), paths.is_null()) {
        unsafe {
            let kept = ((*paths).abstract_path.unwrap())((*paths).handle, file.as_ptr());
            (store.unwrap())(
                handle,
                p.urids.file,
                kept.cast(),
                std::ffi::CStr::from_ptr(kept).to_bytes_with_nul().len(),
                p.urids.path,
                LV2_STATE_IS_POD,
            );
            free_path(features, kept);
        }
    }
    unsafe {
        (store.unwrap())(
            handle,
            p.urids.level,
            (&p.level as *const f32).cast(),
            4,
            p.urids.float,
            LV2_STATE_IS_POD | LV2_STATE_IS_PORTABLE,
        );
        (store.unwrap())(
            handle,
            p.urids.notes,
            (&p.notes as *const i32).cast(),
            4,
            p.urids.int,
            LV2_STATE_IS_POD | LV2_STATE_IS_PORTABLE,
        )
    }
}

unsafe extern "C" fn restore(
    h: LV2_Handle,
    retrieve: LV2_State_Retrieve_Function,
    handle: LV2_State_Handle,
    _flags: u32,
    features: *const *const LV2_Feature,
) -> LV2_State_Status {
    let p = unsafe { &mut *(h as *mut Plugin) };
    let (mut size, mut kind, mut flags) = (0usize, 0u32, 0u32);
    let v = unsafe { (retrieve.unwrap())(handle, p.urids.notes, &mut size, &mut kind, &mut flags) };
    if !v.is_null() && size == 4 && kind == p.urids.int {
        p.notes = unsafe { *(v as *const i32) };
    }
    let v = unsafe { (retrieve.unwrap())(handle, p.urids.level, &mut size, &mut kind, &mut flags) };
    if !v.is_null() && size == 4 && kind == p.urids.float {
        p.level = unsafe { *(v as *const f32) };
    }
    probe::journal(format!("state.restore notes={}", p.notes));
    let v = unsafe { (retrieve.unwrap())(handle, p.urids.file, &mut size, &mut kind, &mut flags) };
    let paths = unsafe { feature(features, LV2_STATE__mapPath) } as *const LV2_State_Map_Path;
    if !v.is_null() && kind == p.urids.path && !paths.is_null() {
        unsafe {
            let file = ((*paths).absolute_path.unwrap())((*paths).handle, v.cast());
            probe::journal(format!("state.file {}", crate::cstr(file)));
            free_path(features, file);
        }
    }
    LV2_STATE_SUCCESS
}

unsafe extern "C" fn work(
    _: LV2_Handle,
    respond: LV2_Worker_Respond_Function,
    handle: LV2_Worker_Respond_Handle,
    size: u32,
    data: *const c_void,
) -> LV2_Worker_Status {
    probe::bump(Counter::WorkerRuns);
    if size != 4 {
        return LV2_WORKER_ERR_UNKNOWN;
    }
    let answer = unsafe { *(data as *const u32) } * 2;
    let beside_run = *RUN_THREAD.lock().unwrap() != Some(std::thread::current().id());
    probe::journal(format!("worker.work beside_run={beside_run}"));
    unsafe { (respond.unwrap())(handle, 4, (&answer as *const u32).cast()) }
}

unsafe extern "C" fn work_response(
    _: LV2_Handle,
    size: u32,
    body: *const c_void,
) -> LV2_Worker_Status {
    if size == 4 {
        probe::journal(format!("worker.response {}", unsafe {
            *(body as *const u32)
        }));
    }
    LV2_WORKER_SUCCESS
}

static STATE: LV2_State_Interface = LV2_State_Interface {
    save: Some(save),
    restore: Some(restore),
};

static WORKER: LV2_Worker_Interface = LV2_Worker_Interface {
    work: Some(work),
    work_response: Some(work_response),
    end_run: None,
};

unsafe extern "C" fn extension_data(uri: *const c_char) -> *const c_void {
    let uri = unsafe { std::ffi::CStr::from_ptr(uri) };
    if uri == zonus_lv2_sys::uri(LV2_STATE__interface) {
        (&STATE as *const LV2_State_Interface).cast()
    } else if uri == zonus_lv2_sys::uri(LV2_WORKER__interface) {
        (&WORKER as *const LV2_Worker_Interface).cast()
    } else {
        std::ptr::null()
    }
}
