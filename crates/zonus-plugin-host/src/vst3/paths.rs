//! Where VST3 files are.

use std::path::{Path, PathBuf};

/// The folders the VST3 spec names for this operating system.
pub fn default_search_paths() -> Vec<PathBuf> {
    let home =
        std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    let mut paths = Vec::new();
    if cfg!(target_os = "macos") {
        paths.push(PathBuf::from("/Library/Audio/Plug-Ins/VST3"));
        if let Some(h) = &home {
            paths.push(h.join("Library/Audio/Plug-Ins/VST3"));
        }
    } else if cfg!(windows) {
        let common = std::env::var_os("CommonProgramFiles").map(PathBuf::from);
        paths.push(
            common
                .unwrap_or_else(|| PathBuf::from(r"C:\Program Files\Common Files"))
                .join("VST3"),
        );
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            paths.push(PathBuf::from(local).join(r"Programs\Common\VST3"));
        }
    } else {
        if let Some(h) = &home {
            paths.push(h.join(".vst3"));
        }
        paths.push(PathBuf::from("/usr/lib/vst3"));
        paths.push(PathBuf::from("/usr/local/lib/vst3"));
    }
    paths
}

fn is_vst3(p: &Path) -> bool {
    p.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("vst3"))
}

/// Every `.vst3` under `dirs`, bundles and files alike, a bundle not descended into. Sorted.
pub fn find_vst3_files(dirs: &[PathBuf], recursive: bool) -> Vec<PathBuf> {
    fn walk(dir: &Path, recursive: bool, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let p = e.path();
            if is_vst3(&p) {
                out.push(p);
            } else if recursive && p.is_dir() {
                walk(&p, recursive, out);
            }
        }
    }
    let mut found = Vec::new();
    for d in dirs {
        if is_vst3(d) && d.exists() {
            found.push(d.clone());
        } else {
            walk(d, recursive, &mut found);
        }
    }
    found.sort();
    found.dedup();
    found
}
