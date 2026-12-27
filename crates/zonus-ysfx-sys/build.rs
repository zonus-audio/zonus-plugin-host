//! Builds the vendored ysfx library (JSFX: the EEL2 compiler, WDL, LICE for `@gfx`, SWELL on
//! macOS) with `cc`, as its own CMake does it (`cmake.ysfx.txt`, `cmake.wdl.txt`).
//!
//! macOS is built in full. Windows and Linux builds wait for their machines (P7, by decision):
//! there the library is not compiled and `cargo check` still type-checks; linking would fail.

use std::path::{Path, PathBuf};

fn files(dir: &Path, names: &[&str]) -> Vec<PathBuf> {
    names.iter().map(|n| dir.join(n)).collect()
}

fn main() {
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("ysfx");
    println!("cargo:rerun-if-changed=ysfx");
    let target = std::env::var("TARGET").unwrap();
    let host = std::env::var("HOST").unwrap();
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap();
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    if target != host || os != "macos" {
        println!(
            "cargo:warning=ysfx is built natively on macOS only for now (target {target}); not compiled"
        );
        return;
    }
    let wdl = root.join("thirdparty/WDL/source");
    let w = wdl.join("WDL");
    let includes = [
        root.join("include"),
        root.join("sources"),
        wdl.clone(),
        root.join("thirdparty/dr_libs"),
        root.join("thirdparty/stb"),
    ];
    let defines = [
        ("WDL_FFT_REALSIZE", "8"),
        ("WDL_LINEPARSE_ATOF", "ysfx_wdl_atof"),
        ("NSEEL_ATOF", "ysfx_wdl_atof"),
    ];
    let common = |b: &mut cc::Build| {
        b.includes(&includes)
            .warnings(false)
            .flag_if_supported("-fsigned-char");
        for (k, v) in defines {
            b.define(k, v);
        }
    };

    let mut c = cc::Build::new();
    common(&mut c);
    c.files(files(
        &w.join("eel2"),
        &[
            "nseel-caltab.c",
            "nseel-cfunc.c",
            "nseel-compiler.c",
            "nseel-eval.c",
            "nseel-lextab.c",
            "nseel-ram.c",
            "nseel-yylex.c",
        ],
    ));
    c.file(w.join("fft.c"));
    if arch == "x86_64" {
        c.file(root.join("sources/eel2-gas/sources/asm-nseel-x64-sse.S"));
    }
    c.compile("ysfx_eel2");

    let mut cpp = cc::Build::new();
    common(&mut cpp);
    cpp.cpp(true).std("c++17");
    let s = root.join("sources");
    cpp.files(files(
        &s,
        &[
            "ysfx.cpp",
            "ysfx_config.cpp",
            "ysfx_midi.cpp",
            "ysfx_reader.cpp",
            "ysfx_parse.cpp",
            "ysfx_parse_menu.cpp",
            "ysfx_preset.cpp",
            "ysfx_audio_wav.cpp",
            "ysfx_audio_flac.cpp",
            "ysfx_utils.cpp",
            "ysfx_utils_fts.cpp",
            "ysfx_api_eel.cpp",
            "ysfx_gmem.cpp",
            "ysfx_api_reaper.cpp",
            "ysfx_api_file.cpp",
            "ysfx_api_gfx.cpp",
            "ysfx_eel_utils.cpp",
            "ysfx_preprocess.cpp",
        ],
    ));
    cpp.files(files(
        &w.join("lice"),
        &[
            "lice.cpp",
            "lice_arc.cpp",
            "lice_colorspace.cpp",
            "lice_image.cpp",
            "lice_line.cpp",
            "lice_palette.cpp",
            "lice_texgen.cpp",
            "lice_text.cpp",
            "lice_textnew.cpp",
        ],
    ));
    cpp.files(files(
        &s.join("lice_stb"),
        &[
            "lice_stb_loaders.cpp",
            "lice_stb_bmp.cpp",
            "lice_stb_gif.cpp",
            "lice_stb_jpg.cpp",
            "lice_stb_png.cpp",
            "lice_stb_write.cpp",
        ],
    ));
    cpp.files(files(&w.join("swell"), &["swell-ini.cpp", "swell.cpp"]));
    cpp.compile("ysfx_cpp");

    // SWELL's Cocoa half, Objective-C++, manual reference counting as WDL writes it.
    let mut mm = cc::Build::new();
    common(&mut mm);
    mm.cpp(true)
        .std("c++17")
        .flag("-x")
        .flag("objective-c++")
        .flag("-fno-objc-arc");
    mm.files(files(
        &w.join("swell"),
        &[
            "swell-appstub.mm",
            "swell-dlg.mm",
            "swell-gdi.mm",
            "swell-kb.mm",
            "swell-menu.mm",
            "swell-misc.mm",
            "swell-miscdlg.mm",
            "swell-modstub.mm",
            "swell-wnd.mm",
        ],
    ));
    mm.compile("ysfx_swell");

    for f in ["Cocoa", "Carbon", "Foundation", "Metal"] {
        println!("cargo:rustc-link-lib=framework={f}");
    }
    println!("cargo:rustc-link-lib=c++");
}
