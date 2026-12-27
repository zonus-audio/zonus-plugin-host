//! Core Foundation and Audio Unit helpers: strings, property lists, four-character codes, the
//! property calls.

use objc2_audio_toolbox::*;
use objc2_core_foundation::*;
use std::ffi::c_void;
use std::ptr::NonNull;

pub type Unit = AudioUnit;

/// A `CFString` the caller owns (a "Copy"/"Create" result) as a Rust string, released.
pub unsafe fn take_string(s: *const CFString) -> String {
    match NonNull::new(s as *mut CFString) {
        Some(p) => unsafe { CFRetained::from_raw(p) }.to_string(),
        None => String::new(),
    }
}

/// A borrowed `CFString`.
pub unsafe fn read_string(s: *const CFString) -> String {
    unsafe { s.as_ref() }
        .map(|s| s.to_string())
        .unwrap_or_default()
}

/// A four-character code as its characters, one per byte (Latin-1).
pub fn fourcc(v: u32) -> String {
    v.to_be_bytes().iter().map(|b| *b as char).collect()
}

pub fn from_fourcc(code: &[char]) -> Option<u32> {
    let bytes: Vec<u8> = code
        .iter()
        .map(|c| u8::try_from(*c).ok())
        .collect::<Option<_>>()?;
    Some(u32::from_be_bytes(bytes.try_into().ok()?))
}

pub unsafe fn get<T: Copy>(
    unit: Unit,
    id: AudioUnitPropertyID,
    scope: AudioUnitScope,
    element: u32,
) -> Option<T> {
    let mut v = std::mem::MaybeUninit::<T>::zeroed();
    let mut size = size_of::<T>() as u32;
    let st = unsafe {
        AudioUnitGetProperty(
            unit,
            id,
            scope,
            element,
            NonNull::new_unchecked(v.as_mut_ptr().cast()),
            NonNull::from(&mut size),
        )
    };
    (st == 0).then(|| unsafe { v.assume_init() })
}

pub unsafe fn set<T>(
    unit: Unit,
    id: AudioUnitPropertyID,
    scope: AudioUnitScope,
    element: u32,
    value: &T,
) -> i32 {
    unsafe {
        AudioUnitSetProperty(
            unit,
            id,
            scope,
            element,
            (value as *const T).cast::<c_void>(),
            size_of::<T>() as u32,
        )
    }
}

/// A property of variable size, as bytes.
pub unsafe fn get_bytes(
    unit: Unit,
    id: AudioUnitPropertyID,
    scope: AudioUnitScope,
    element: u32,
) -> Option<Vec<u8>> {
    let mut size = 0u32;
    if unsafe {
        AudioUnitGetPropertyInfo(unit, id, scope, element, &mut size, std::ptr::null_mut())
    } != 0
        || size == 0
    {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    let st = unsafe {
        AudioUnitGetProperty(
            unit,
            id,
            scope,
            element,
            NonNull::new_unchecked(buf.as_mut_ptr().cast()),
            NonNull::from(&mut size),
        )
    };
    (st == 0).then(|| {
        buf.truncate(size as usize);
        buf
    })
}

/// A property list as the bytes of a binary plist.
pub fn plist_bytes(list: &CFPropertyList) -> Option<Vec<u8>> {
    let data = unsafe {
        CFPropertyListCreateData(
            None,
            Some(list),
            CFPropertyListFormat::BinaryFormat_v1_0,
            0,
            std::ptr::null_mut(),
        )
    }?;
    Some(data.to_vec())
}

pub fn plist_from(bytes: &[u8]) -> Option<CFRetained<CFPropertyList>> {
    let data = CFData::from_bytes(bytes);
    unsafe {
        CFPropertyListCreateWithData(
            None,
            Some(&data),
            CFPropertyListMutabilityOptions::Immutable.0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    }
}

pub fn is_dictionary(list: &CFPropertyList) -> bool {
    CFGetTypeID(Some(list)) == CFDictionary::type_id()
}
