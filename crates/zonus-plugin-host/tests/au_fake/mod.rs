//! An Audio Unit written here and registered in this process only (`AudioComponentRegister`;
//! nothing is installed): a music device (`aumu`, `Zfak`, `Zonu`) with a stereo output and one
//! parameter, which plays nothing and sends every note it is given back out through the MIDI
//! output callback an octave up, at the note's frame. No installed unit on this Mac has a MIDI
//! output a host can drive (the Zonus devices' Arpeggiator is an `aufx`, which takes no notes).

#![allow(non_upper_case_globals, clippy::missing_safety_doc)]

use objc2_audio_toolbox::*;
use objc2_core_audio_types::*;
use objc2_core_foundation::CFString;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Once;

type OSStatus = i32;

pub const TYPE: u32 = u32::from_be_bytes(*b"aumu");
pub const SUBTYPE: u32 = u32::from_be_bytes(*b"Zfak");
pub const MANUFACTURER: u32 = u32::from_be_bytes(*b"Zonu");
/// The `<type>,<sub>,<manu>` the host lists it under.
pub const ID: &str = "aumu,Zfak,Zonu";

const PROPERTY_MIDI_OUTPUT_CALLBACK_INFO: u32 = 47;
const PROPERTY_MIDI_OUTPUT_CALLBACK: u32 = 48;
const INVALID_PROPERTY: i32 = -10879;
const INVALID_PARAMETER: i32 = -10878;

type MidiOut =
    unsafe extern "C-unwind" fn(*mut c_void, *const AudioTimeStamp, u32, *const u8) -> i32;

#[repr(C)]
struct Fake {
    iface: AudioComponentPlugInInterface,
    gain: f32,
    midi_out: Option<(MidiOut, *mut c_void)>,
    /// Notes given before this render: (frame, status, key, velocity).
    notes: Vec<(u32, u8, u8, u8)>,
    packets: Vec<u32>,
}

unsafe fn me<'a>(p: NonNull<c_void>) -> &'a mut Fake {
    unsafe { p.cast::<Fake>().as_mut() }
}

unsafe extern "C-unwind" fn open(_: NonNull<c_void>, _: AudioComponentInstance) -> OSStatus {
    0
}

unsafe extern "C-unwind" fn close(p: NonNull<c_void>) -> OSStatus {
    drop(unsafe { Box::from_raw(p.cast::<Fake>().as_ptr()) });
    0
}

unsafe extern "C-unwind" fn ok(_: NonNull<c_void>) -> OSStatus {
    0
}

unsafe extern "C-unwind" fn property_info(
    _: NonNull<c_void>,
    id: u32,
    scope: u32,
    _el: u32,
    size: *mut u32,
    writable: *mut u8,
) -> OSStatus {
    let n = match id {
        kAudioUnitProperty_ElementCount => 4,
        kAudioUnitProperty_StreamFormat => size_of::<AudioStreamBasicDescription>() as u32,
        kAudioUnitProperty_ParameterList if scope == kAudioUnitScope_Global => 4,
        kAudioUnitProperty_ParameterInfo => size_of::<AudioUnitParameterInfo>() as u32,
        kAudioUnitProperty_Latency | kAudioUnitProperty_TailTime => 8,
        PROPERTY_MIDI_OUTPUT_CALLBACK_INFO => 8,
        PROPERTY_MIDI_OUTPUT_CALLBACK => 16,
        _ => return INVALID_PROPERTY,
    };
    unsafe {
        if let Some(s) = size.as_mut() {
            *s = n;
        }
        if let Some(w) = writable.as_mut() {
            *w = 0;
        }
    }
    0
}

unsafe extern "C-unwind" fn get_property(
    _: NonNull<c_void>,
    id: u32,
    scope: u32,
    _el: u32,
    data: *mut c_void,
    size: *mut u32,
) -> OSStatus {
    unsafe fn put<T>(data: *mut c_void, size: *mut u32, v: T) -> OSStatus {
        unsafe {
            if (*size as usize) < size_of::<T>() {
                return -50;
            }
            data.cast::<T>().write_unaligned(v);
            *size = size_of::<T>() as u32;
        }
        0
    }
    unsafe {
        match id {
            kAudioUnitProperty_ElementCount => {
                put(data, size, u32::from(scope == kAudioUnitScope_Output))
            }
            kAudioUnitProperty_StreamFormat => put(
                data,
                size,
                AudioStreamBasicDescription {
                    mSampleRate: 48000.0,
                    mFormatID: kAudioFormatLinearPCM,
                    mFormatFlags: kAudioFormatFlagIsFloat
                        | kAudioFormatFlagIsPacked
                        | kAudioFormatFlagIsNonInterleaved,
                    mBytesPerPacket: 4,
                    mFramesPerPacket: 1,
                    mBytesPerFrame: 4,
                    mChannelsPerFrame: 2,
                    mBitsPerChannel: 32,
                    mReserved: 0,
                },
            ),
            kAudioUnitProperty_ParameterList if scope == kAudioUnitScope_Global => {
                put(data, size, 0u32)
            }
            kAudioUnitProperty_ParameterInfo => {
                let mut name = [0 as std::ffi::c_char; 52];
                for (i, b) in b"Gain".iter().enumerate() {
                    name[i] = *b as std::ffi::c_char;
                }
                put(
                    data,
                    size,
                    AudioUnitParameterInfo {
                        name,
                        unitName: std::ptr::null(),
                        clumpID: 0,
                        cfNameString: std::ptr::null(),
                        unit: AudioUnitParameterUnit::Generic,
                        minValue: 0.0,
                        maxValue: 1.0,
                        defaultValue: 0.5,
                        flags: AudioUnitParameterOptions(
                            AudioUnitParameterOptions::Flag_IsReadable.0
                                | AudioUnitParameterOptions::Flag_IsWritable.0,
                        ),
                    },
                )
            }
            kAudioUnitProperty_Latency | kAudioUnitProperty_TailTime => put(data, size, 0.0f64),
            _ => INVALID_PROPERTY,
        }
    }
}

unsafe extern "C-unwind" fn set_property(
    p: NonNull<c_void>,
    id: u32,
    _scope: u32,
    _el: u32,
    data: *const c_void,
    size: u32,
) -> OSStatus {
    if id == PROPERTY_MIDI_OUTPUT_CALLBACK {
        if (size as usize) < 16 || data.is_null() {
            return -50;
        }
        let words = unsafe { data.cast::<[usize; 2]>().read_unaligned() };
        let f = me_set(p);
        f.midi_out = (words[0] != 0).then(|| {
            (
                unsafe { std::mem::transmute::<usize, MidiOut>(words[0]) },
                words[1] as *mut c_void,
            )
        });
    }
    0
}

fn me_set<'a>(p: NonNull<c_void>) -> &'a mut Fake {
    unsafe { me(p) }
}

unsafe extern "C-unwind" fn get_parameter(
    p: NonNull<c_void>,
    id: u32,
    _: u32,
    _: u32,
    out: *mut f32,
) -> OSStatus {
    if id != 0 {
        return INVALID_PARAMETER;
    }
    unsafe { *out = me(p).gain };
    0
}

unsafe extern "C-unwind" fn set_parameter(
    p: NonNull<c_void>,
    id: u32,
    _: u32,
    _: u32,
    v: f32,
    _: u32,
) -> OSStatus {
    if id != 0 {
        return INVALID_PARAMETER;
    }
    unsafe { me(p).gain = v };
    0
}

unsafe extern "C-unwind" fn listener(
    _: NonNull<c_void>,
    _: u32,
    _: *mut c_void,
    _: *mut c_void,
) -> OSStatus {
    0
}

unsafe extern "C-unwind" fn scope_reset(_: NonNull<c_void>, _: u32, _: u32) -> OSStatus {
    0
}

unsafe extern "C-unwind" fn schedule(_: NonNull<c_void>, _: *const c_void, _: u32) -> OSStatus {
    0
}

unsafe extern "C-unwind" fn midi_event(
    p: NonNull<c_void>,
    status: u32,
    d1: u32,
    d2: u32,
    offset: u32,
) -> OSStatus {
    let f = unsafe { me(p) };
    if f.notes.len() < f.notes.capacity() {
        f.notes.push((offset, status as u8, d1 as u8, d2 as u8));
    }
    0
}

/// `MIDIPacketList` as CoreMIDI packs it (4-byte packing): the count, then packets of a 64-bit
/// time stamp, a 16-bit length and the bytes, each packet's start rounded up to 4 bytes.
fn packet_list(buf: &mut Vec<u32>, notes: &[(u32, u8, u8, u8)]) {
    buf.clear();
    buf.push(notes.len() as u32);
    for (frame, status, key, vel) in notes {
        let t = u64::from(*frame);
        buf.push(t as u32);
        buf.push((t >> 32) as u32);
        let bytes = [3u8, 0, *status, key.saturating_add(12)];
        buf.push(u32::from_ne_bytes(bytes));
        buf.push(u32::from(*vel));
    }
}

unsafe extern "C-unwind" fn render(
    p: NonNull<c_void>,
    _flags: *mut u32,
    ts: *const AudioTimeStamp,
    _bus: u32,
    frames: u32,
    data: *mut AudioBufferList,
) -> OSStatus {
    let f = unsafe { me(p) };
    if let Some(list) = unsafe { data.as_mut() } {
        let n = list.mNumberBuffers as usize;
        let bufs = unsafe { std::slice::from_raw_parts_mut(list.mBuffers.as_mut_ptr(), n) };
        for b in bufs {
            if !b.mData.is_null() {
                unsafe { std::ptr::write_bytes(b.mData.cast::<f32>(), 0, frames as usize) };
            }
        }
    }
    if let Some((out, user)) = f.midi_out
        && !f.notes.is_empty()
    {
        let notes = std::mem::take(&mut f.notes);
        packet_list(&mut f.packets, &notes);
        unsafe { out(user, ts, 0, f.packets.as_ptr().cast()) };
        f.notes = notes;
    }
    f.notes.clear();
    0
}

unsafe extern "C-unwind" fn lookup(selector: i16) -> AudioComponentMethod {
    let m: *const () = match selector as u32 {
        kAudioUnitInitializeSelect | kAudioUnitUninitializeSelect => ok as *const (),
        kAudioUnitGetPropertyInfoSelect => property_info as *const (),
        kAudioUnitGetPropertySelect => get_property as *const (),
        kAudioUnitSetPropertySelect => set_property as *const (),
        kAudioUnitGetParameterSelect => get_parameter as *const (),
        kAudioUnitSetParameterSelect => set_parameter as *const (),
        kAudioUnitAddPropertyListenerSelect
        | kAudioUnitRemovePropertyListenerSelect
        | kAudioUnitRemovePropertyListenerWithUserDataSelect
        | kAudioUnitAddRenderNotifySelect
        | kAudioUnitRemoveRenderNotifySelect => listener as *const (),
        kAudioUnitResetSelect => scope_reset as *const (),
        kAudioUnitScheduleParametersSelect => schedule as *const (),
        kAudioUnitRenderSelect => render as *const (),
        kMusicDeviceMIDIEventSelect => midi_event as *const (),
        _ => return None,
    };
    // The framework calls each method through its own typed prototype, as AUPlugInDispatch's
    // C does with the same cast.
    Some(unsafe {
        std::mem::transmute::<
            *const (),
            unsafe extern "C-unwind" fn(NonNull<c_void>, ...) -> OSStatus,
        >(m)
    })
}

unsafe extern "C-unwind" fn factory(
    _: NonNull<AudioComponentDescription>,
) -> *mut AudioComponentPlugInInterface {
    Box::into_raw(Box::new(Fake {
        iface: AudioComponentPlugInInterface {
            Open: open,
            Close: close,
            Lookup: lookup,
            reserved: std::ptr::null_mut(),
        },
        gain: 0.5,
        midi_out: None,
        notes: Vec::with_capacity(256),
        packets: Vec::with_capacity(4096),
    }))
    .cast()
}

/// Registers the unit in this process, once.
pub fn register() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let mut d = AudioComponentDescription {
            componentType: TYPE,
            componentSubType: SUBTYPE,
            componentManufacturer: MANUFACTURER,
            componentFlags: 0,
            componentFlagsMask: 0,
        };
        let name = CFString::from_str("Zonus: Fake MIDI Out");
        let c = unsafe {
            AudioComponentRegister(NonNull::from(&mut d), &name, 0x0001_0000, Some(factory))
        };
        assert!(!c.is_null(), "the fake unit registers");
    });
}
