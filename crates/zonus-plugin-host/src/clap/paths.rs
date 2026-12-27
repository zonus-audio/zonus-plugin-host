//! Where CLAP files are, and how a plugin is categorised.

use std::path::{Path, PathBuf};

/// The folders a host must search: the two per operating system, then every folder in
/// `CLAP_PATH`.
///
/// **`CLAP_PATH` is not optional.** The spec says a host must query it, and it is how a person
/// keeps plugins somewhere other than the two blessed folders (a shared volume, a per-project
/// directory). A host that ignores it "cannot see" plugins that are plainly installed.
pub fn default_search_paths() -> Vec<PathBuf> {
    let home =
        std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    let mut paths = Vec::new();
    if cfg!(target_os = "macos") {
        paths.push(PathBuf::from("/Library/Audio/Plug-Ins/CLAP"));
        if let Some(h) = &home {
            paths.push(h.join("Library/Audio/Plug-Ins/CLAP"));
        }
    } else if cfg!(windows) {
        let common = std::env::var_os("CommonProgramFiles").map(PathBuf::from);
        paths.push(
            common
                .unwrap_or_else(|| PathBuf::from(r"C:\Program Files\Common Files"))
                .join("CLAP"),
        );
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            paths.push(PathBuf::from(local).join(r"Programs\Common\CLAP"));
        }
    } else {
        paths.push(PathBuf::from("/usr/lib/clap"));
        if let Some(h) = &home {
            paths.push(h.join(".clap"));
        }
    }
    if let Some(env) = std::env::var_os("CLAP_PATH") {
        paths.extend(std::env::split_paths(&env).filter(|p| !p.as_os_str().is_empty()));
    }
    paths
}

fn is_clap(p: &Path) -> bool {
    p.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("clap"))
}

/// Every `.clap` under `dirs`, files **and** directories (a `.clap` is a bundle on macOS and a
/// plain library elsewhere; a search for only one of the two finds nothing on one platform). A
/// bundle is not descended into. Sorted, without duplicates.
pub fn find_clap_files(dirs: &[PathBuf], recursive: bool) -> Vec<PathBuf> {
    fn walk(dir: &Path, recursive: bool, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let p = e.path();
            if is_clap(&p) {
                out.push(p);
            } else if recursive && p.is_dir() {
                walk(&p, recursive, out);
            }
        }
    }
    let mut found = Vec::new();
    for d in dirs {
        if is_clap(d) && d.exists() {
            found.push(d.clone());
        } else {
            walk(d, recursive, &mut found);
        }
    }
    found.sort();
    found.dedup();
    found
}

/// The category a plugin picker shows. The most specific feature wins ("reverb" rather than
/// "audio-effect"), because the type word is already carried by "is an instrument", and a column
/// of forty plugins all called "audio-effect" sorts nothing.
pub fn category_for(features: &[String]) -> String {
    const TYPE_WORDS: [&str; 5] = [
        "instrument",
        "audio-effect",
        "note-effect",
        "note-detector",
        "analyzer",
    ];
    const LAYOUT_WORDS: [&str; 4] = ["mono", "stereo", "surround", "ambisonic"];
    features
        .iter()
        .find(|f| {
            !f.is_empty()
                && !TYPE_WORDS.contains(&f.as_str())
                && !LAYOUT_WORDS.contains(&f.as_str())
        })
        .cloned()
        .unwrap_or_else(|| {
            if is_instrument(features) {
                "Instrument".into()
            } else {
                "Effect".into()
            }
        })
}

pub fn is_instrument(features: &[String]) -> bool {
    features.iter().any(|f| f == "instrument")
}
