//! Builds the vendored LV2 host libraries with `cc`, as their own meson builds do it: zix, serd,
//! sord, sratom, lilv and suil (the host half only: no toolkit wrappers, a Cocoa or HWND UI is
//! embedded directly), each static, into one archive.
//!
//! Native macOS and Linux builds compile; Windows waits for its machine (P7, by decision): there
//! the libraries are not compiled and `cargo check` still type-checks; linking would fail.

use std::path::{Path, PathBuf};

fn c_files(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "c"))
        .collect();
    v.sort();
    v
}

fn main() {
    let v = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("vendor");
    println!("cargo:rerun-if-changed=vendor");
    let target = std::env::var("TARGET").unwrap();
    let host = std::env::var("HOST").unwrap();
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap();
    if target != host || !matches!(os.as_str(), "macos" | "linux") {
        println!(
            "cargo:warning=the LV2 libraries are built natively on macOS and Linux only for now (target {target}); not compiled"
        );
        return;
    }
    let libs = ["zix", "serd", "sord", "sratom", "lilv", "suil", "lv2"];
    let includes: Vec<PathBuf> = libs.iter().map(|l| v.join(l).join("include")).collect();
    let lv2_path = if os == "macos" {
        "~/.lv2:~/Library/Audio/Plug-Ins/LV2:/usr/local/lib/lv2:/usr/lib/lv2:/Library/Audio/Plug-Ins/LV2"
    } else {
        "~/.lv2:/usr/local/lib/lv2:/usr/lib/lv2"
    };
    let version = |l: &str| {
        let s = std::fs::read_to_string(v.join(l).join("VERSION")).unwrap();
        format!("\"{}\"", s.trim())
    };

    let mut b = cc::Build::new();
    b.includes(&includes).std("c99").warnings(false);
    for l in ["ZIX", "SERD", "SORD", "SRATOM", "LILV", "SUIL"] {
        b.define(&format!("{l}_STATIC"), None);
        b.define(&format!("{l}_INTERNAL"), None);
    }
    if os == "macos" {
        // macOS claims POSIX.1-2001 but has no posix_fadvise (zix's meson probes it; we say so).
        b.define("_DARWIN_C_SOURCE", None)
            .define("HAVE_POSIX_FADVISE", "0");
    } else {
        b.define("_POSIX_C_SOURCE", "200809L");
        b.define("_DEFAULT_SOURCE", None);
    }
    if os == "linux" {
        // zix's config turns copy_file_range on for every Linux, but glibc declares it only under
        // _GNU_SOURCE (as zix's own meson build defines there); GCC 14+ makes the implicit
        // declaration an error.
        b.define("_GNU_SOURCE", None);
    }
    b.define("LILV_VERSION", version("lilv").as_str());
    b.define("LILV_DEFAULT_LV2_PATH", format!("\"{lv2_path}\"").as_str());

    let zix = v.join("zix/src");
    b.files(c_files(&zix));
    let mac = os == "macos";
    b.files(
        c_files(&zix.join("posix"))
            .into_iter()
            .filter(|p| !(mac && p.ends_with("sem_posix.c"))),
    );
    if mac {
        b.file(zix.join("darwin/sem_darwin.c"));
    }
    for l in ["serd", "sord", "sratom", "lilv"] {
        let dir = v.join(l).join("src");
        b.include(&dir).files(c_files(&dir));
    }
    let suil = v.join("suil/src");
    b.files([suil.join("host.c"), suil.join("instance.c")]);
    b.file(v.join("../csrc/zonus_lv2_log.c"));
    println!("cargo:rerun-if-changed=csrc");
    b.compile("zonus_lv2");
    if os == "linux" {
        println!("cargo:rustc-link-lib=dylib=dl");
        println!("cargo:rustc-link-lib=dylib=m");
    }
}
