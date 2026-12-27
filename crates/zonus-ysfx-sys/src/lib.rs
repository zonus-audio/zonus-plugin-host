//! Raw bindings to ysfx (the JSFX engine; JoepVanlier's fork, the Apache-2.0 library only),
//! vendored in `ysfx/` and built by `build.rs`. Generated once with bindgen from `ysfx/include/
//! ysfx.h` and committed (`scripts/regenerate-ysfx-bindings.sh`).

#![allow(
    non_camel_case_types,
    non_upper_case_globals,
    non_snake_case,
    clippy::all
)]

mod bindings;
pub use bindings::*;
