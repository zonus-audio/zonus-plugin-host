//! The host's parameter-change queues and event lists, for the audio thread: allocated at
//! activation, filled and cleared in every block without allocating. Used by one thread at a time
//! (the audio thread, or the main thread while no block runs).

use std::cell::{Cell, UnsafeCell};
use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use vst3::{Class, ComWrapper};

/// Points per parameter per block; more are dropped (and counted).
pub const POINTS: usize = 64;

pub struct ParamQueue {
    id: Cell<ParamID>,
    points: UnsafeCell<[(i32, f64); POINTS]>,
    len: Cell<usize>,
    pub dropped: Cell<usize>,
}

unsafe impl Send for ParamQueue {}
unsafe impl Sync for ParamQueue {}

impl Class for ParamQueue {
    type Interfaces = (IParamValueQueue,);
}

impl ParamQueue {
    fn new() -> Self {
        Self {
            id: Cell::new(0),
            points: UnsafeCell::new([(0, 0.0); POINTS]),
            len: Cell::new(0),
            dropped: Cell::new(0),
        }
    }

    pub fn id(&self) -> ParamID {
        self.id.get()
    }

    pub fn points(&self) -> &[(i32, f64)] {
        let all: &[(i32, f64); POINTS] = unsafe { &*self.points.get() };
        &all[..self.len.get()]
    }

    /// Adds a point, keeping the list sorted by offset; a point at an offset already there
    /// replaces it (the SDK's rule).
    pub fn add(&self, offset: i32, value: f64) -> i32 {
        let pts = unsafe { &mut *self.points.get() };
        let n = self.len.get();
        if let Some(i) = pts[..n].iter().position(|p| p.0 == offset) {
            pts[i].1 = value;
            return i as i32;
        }
        if n == POINTS {
            self.dropped.set(self.dropped.get() + 1);
            return -1;
        }
        let at = pts[..n].iter().position(|p| p.0 > offset).unwrap_or(n);
        pts.copy_within(at..n, at + 1);
        pts[at] = (offset, value);
        self.len.set(n + 1);
        at as i32
    }
}

impl IParamValueQueueTrait for ParamQueue {
    unsafe fn getParameterId(&self) -> ParamID {
        self.id.get()
    }

    unsafe fn getPointCount(&self) -> int32 {
        self.len.get() as i32
    }

    unsafe fn getPoint(&self, index: int32, offset: *mut int32, value: *mut ParamValue) -> tresult {
        match self.points().get(index as usize) {
            Some(&(o, v)) => {
                unsafe {
                    *offset = o;
                    *value = v;
                }
                kResultTrue
            }
            None => kResultFalse,
        }
    }

    unsafe fn addPoint(&self, offset: int32, value: ParamValue, index: *mut int32) -> tresult {
        let i = self.add(offset, value);
        if !index.is_null() {
            unsafe { *index = i };
        }
        if i < 0 { kResultFalse } else { kResultTrue }
    }
}

pub struct ParamChanges {
    queues: Vec<ComWrapper<ParamQueue>>,
    used: Cell<usize>,
}

unsafe impl Send for ParamChanges {}
unsafe impl Sync for ParamChanges {}

impl Class for ParamChanges {
    type Interfaces = (IParameterChanges,);
}

impl ParamChanges {
    pub fn with_capacity(n: usize) -> Self {
        Self {
            queues: (0..n.max(1))
                .map(|_| ComWrapper::new(ParamQueue::new()))
                .collect(),
            used: Cell::new(0),
        }
    }

    pub fn clear(&self) {
        for q in &self.queues[..self.used.get()] {
            q.len.set(0);
        }
        self.used.set(0);
    }

    /// The queue of `id`, made when it is the first point for it; `None` when every queue is used.
    pub fn queue(&self, id: ParamID) -> Option<(usize, &ParamQueue)> {
        let n = self.used.get();
        if let Some(i) = self.queues[..n].iter().position(|q| q.id.get() == id) {
            return Some((i, &self.queues[i]));
        }
        let q = self.queues.get(n)?;
        q.id.set(id);
        q.len.set(0);
        self.used.set(n + 1);
        Some((n, q))
    }

    pub fn used(&self) -> &[ComWrapper<ParamQueue>] {
        &self.queues[..self.used.get()]
    }
}

impl IParameterChangesTrait for ParamChanges {
    unsafe fn getParameterCount(&self) -> int32 {
        self.used.get() as i32
    }

    unsafe fn getParameterData(&self, index: int32) -> *mut IParamValueQueue {
        self.used()
            .get(index as usize)
            .and_then(|q| q.as_com_ref::<IParamValueQueue>())
            .map_or(std::ptr::null_mut(), |r| r.as_ptr())
    }

    unsafe fn addParameterData(
        &self,
        id: *const ParamID,
        index: *mut int32,
    ) -> *mut IParamValueQueue {
        let Some(id) = (unsafe { id.as_ref() }) else {
            return std::ptr::null_mut();
        };
        match self.queue(*id) {
            Some((i, _)) => {
                if !index.is_null() {
                    unsafe { *index = i as i32 };
                }
                unsafe { self.getParameterData(i as i32) }
            }
            None => std::ptr::null_mut(),
        }
    }
}

pub struct EventList {
    events: UnsafeCell<Vec<Event>>,
    capacity: usize,
    pub dropped: Cell<usize>,
}

unsafe impl Send for EventList {}
unsafe impl Sync for EventList {}

impl Class for EventList {
    type Interfaces = (IEventList,);
}

impl EventList {
    pub fn with_capacity(n: usize) -> Self {
        Self {
            events: UnsafeCell::new(Vec::with_capacity(n)),
            capacity: n,
            dropped: Cell::new(0),
        }
    }

    pub fn clear(&self) {
        unsafe { (*self.events.get()).clear() };
    }

    pub fn push(&self, e: Event) {
        let v = unsafe { &mut *self.events.get() };
        if v.len() == self.capacity {
            self.dropped.set(self.dropped.get() + 1);
        } else {
            v.push(e);
        }
    }

    pub fn events(&self) -> &[Event] {
        unsafe { &*self.events.get() }
    }
}

impl IEventListTrait for EventList {
    unsafe fn getEventCount(&self) -> int32 {
        self.events().len() as i32
    }

    unsafe fn getEvent(&self, index: int32, e: *mut Event) -> tresult {
        match self.events().get(index as usize) {
            Some(ev) => {
                unsafe { *e = *ev };
                kResultOk
            }
            None => kInvalidArgument,
        }
    }

    unsafe fn addEvent(&self, e: *mut Event) -> tresult {
        match unsafe { e.as_ref() } {
            Some(ev) => {
                self.push(*ev);
                kResultOk
            }
            None => kInvalidArgument,
        }
    }
}
