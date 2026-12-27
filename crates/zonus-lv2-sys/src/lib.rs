//! Raw bindings to the LV2 host libraries (lilv for discovery, instances and state; suil for plug-in
//! editors) and to the LV2 extension headers, vendored in `vendor/` and built by `build.rs`.
//! Generated once with bindgen from `wrapper.h` and committed (`scripts/regenerate-lv2-bindings.sh`).

#![allow(
    non_camel_case_types,
    non_upper_case_globals,
    non_snake_case,
    clippy::all
)]

mod bindings;
pub use bindings::*;

/// A URI constant as the `&CStr` the C API takes.
pub fn uri(bytes: &'static [u8]) -> &'static std::ffi::CStr {
    std::ffi::CStr::from_bytes_with_nul(bytes).expect("NUL-terminated URI")
}

pub mod atom;

#[repr(C)]
struct SerdReader {
    _private: [u8; 0],
}

/// `SERD_TURTLE` of `serd.h`.
const SERD_TURTLE: std::ffi::c_int = 1;

// serd, which lilv reads and writes Turtle with (`vendor/serd/include/serd/serd.h`). A null sink
// is one not called.
unsafe extern "C" {
    fn serd_reader_new(
        syntax: std::ffi::c_int,
        handle: *mut std::ffi::c_void,
        free_handle: *const std::ffi::c_void,
        base_sink: *const std::ffi::c_void,
        prefix_sink: *const std::ffi::c_void,
        statement_sink: *const std::ffi::c_void,
        end_sink: *const std::ffi::c_void,
    ) -> *mut SerdReader;
    fn serd_reader_set_error_sink(
        reader: *mut SerdReader,
        sink: unsafe extern "C" fn(
            *mut std::ffi::c_void,
            *const std::ffi::c_void,
        ) -> std::ffi::c_int,
        handle: *mut std::ffi::c_void,
    );
    fn serd_reader_read_string(
        reader: *mut SerdReader,
        utf8: *const std::ffi::c_char,
    ) -> std::ffi::c_int;
    fn serd_reader_free(reader: *mut SerdReader);
}

unsafe extern "C" fn quiet(
    _: *mut std::ffi::c_void,
    _: *const std::ffi::c_void,
) -> std::ffi::c_int {
    0
}

/// Whether `text` is Turtle from its start to its end. lilv does not say: it reads a state up to
/// the first error and keeps what it got.
pub fn is_turtle(text: &std::ffi::CStr) -> bool {
    let none = std::ptr::null();
    unsafe {
        let reader = serd_reader_new(
            SERD_TURTLE,
            std::ptr::null_mut(),
            none,
            none,
            none,
            none,
            none,
        );
        if reader.is_null() {
            return false;
        }
        serd_reader_set_error_sink(reader, quiet, std::ptr::null_mut());
        let status = serd_reader_read_string(reader, text.as_ptr());
        serd_reader_free(reader);
        status == 0
    }
}

/// Called with each line a plug-in logs (`type` is the mapped log level URI).
pub type ZonusLv2LogSink = unsafe extern "C" fn(
    context: *mut std::ffi::c_void,
    kind: LV2_URID,
    message: *const std::ffi::c_char,
);

unsafe extern "C" {
    /// Fills `out` (the `log:log` feature's data) to format each line and call `sink`; `storage`
    /// (two pointers' worth) must outlive `out`. Defined in `csrc/zonus_lv2_log.c`.
    pub fn zonus_lv2_log_init(
        out: *mut LV2_Log_Log,
        storage: *mut [*mut std::ffi::c_void; 2],
        sink: ZonusLv2LogSink,
        context: *mut std::ffi::c_void,
    );
}
