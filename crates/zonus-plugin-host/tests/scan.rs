//! The out-of-process scanner: plugins are loaded in a child process, one file per child, so a
//! plugin that crashes or hangs is recorded as a failure and the scan goes on.

use crate::common::*;
use std::path::Path;
use std::time::Duration;
use zonus_plugin_api::Format;
use zonus_plugin_host::scan::*;

fn scanner() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_zonus-plugin-scan"))
}

fn options() -> ScanOptions {
    ScanOptions {
        timeout: Duration::from_secs(10),
        ..ScanOptions::default()
    }
}

#[test]
fn crashing_and_hanging_plugins_are_recorded_and_the_scan_goes_on() {
    let d = temp_dir("scan-failures");
    let good = installed_copy(&d, "Good");
    let crash = installed_copy(&d, "Crash");
    let hang = installed_copy(&d, "Hang");
    let junk = d.join("Junk.clap");
    std::fs::write(&junk, "not a library").unwrap();
    let cache_file = d.join("cache.json");

    let report =
        scan_out_of_process(scanner(), &cache_file, std::slice::from_ref(&d), &options()).unwrap();
    println!("{report:?}");
    assert_eq!(report.scanned, 4, "every file went to a child");
    assert_eq!(report.from_cache, 0);

    let cache = ScanCache::read(&cache_file).unwrap();
    for e in &cache.entries {
        println!(
            "{} -> {} plugins, failure {:?}",
            e.path.display(),
            e.plugins.len(),
            e.failure
        );
    }
    let entry = |p: &Path| cache.entries.iter().find(|e| e.path == p).unwrap();
    assert_eq!(entry(&good).plugins.len(), 3);
    assert!(entry(&good).failure.is_none());
    assert!(
        entry(&crash)
            .failure
            .as_deref()
            .is_some_and(|f| f.starts_with("crashed")),
        "{:?}",
        entry(&crash).failure
    );
    assert!(
        entry(&hang)
            .failure
            .as_deref()
            .is_some_and(|f| f.starts_with("timed out")),
        "{:?}",
        entry(&hang).failure
    );
    assert!(
        entry(&junk)
            .failure
            .as_deref()
            .is_some_and(|f| f.contains("could not be loaded")),
        "{:?}",
        entry(&junk).failure
    );
    let plugins: Vec<_> = cache
        .plugins()
        .into_iter()
        .filter(|p| p.format != Format::Au)
        .collect();
    assert_eq!(
        plugins.len(),
        3,
        "the good file's (the system's Audio Units are listed beside them)"
    );
    assert!(
        plugins
            .iter()
            .all(|p| p.format == Format::Clap && p.path == good)
    );
    assert_eq!(report.failed.len(), 3);
}

#[test]
fn an_unchanged_file_is_not_scanned_again_and_a_changed_or_removed_one_is_noticed() {
    let d = temp_dir("scan-cache");
    let a = installed_copy(&d, "A");
    let b = installed_copy(&d, "B");
    let crash = installed_copy(&d, "Crash");
    let cache_file = d.join("cache.json");
    let first =
        scan_out_of_process(scanner(), &cache_file, std::slice::from_ref(&d), &options()).unwrap();
    assert_eq!((first.scanned, first.from_cache), (3, 0));

    let second =
        scan_out_of_process(scanner(), &cache_file, std::slice::from_ref(&d), &options()).unwrap();
    println!("{second:?}");
    assert_eq!(
        (second.scanned, second.from_cache),
        (0, 3),
        "nothing changed, nothing loaded; the crash is not retried"
    );

    // A rebuilt file is scanned again; a removed one leaves the cache.
    std::thread::sleep(Duration::from_millis(20));
    // Written, not copied: a copy keeps the source's modification time on macOS.
    std::fs::write(&a, std::fs::read(test_plugin()).unwrap()).unwrap();
    std::fs::remove_file(&b).unwrap();
    let third =
        scan_out_of_process(scanner(), &cache_file, std::slice::from_ref(&d), &options()).unwrap();
    println!("{third:?}");
    assert_eq!((third.scanned, third.from_cache, third.removed), (1, 1, 1));
    let cache = ScanCache::read(&cache_file).unwrap();
    let files: Vec<_> = cache.entries.iter().filter(|e| e.format != "au").collect();
    assert_eq!(
        files.len(),
        2,
        "the files (the system's Audio Units are listed beside them)"
    );
    assert!(cache.entries.iter().all(|e| e.path != b));

    // Asked to, the failures are tried again.
    let retry = ScanOptions {
        retry_failures: true,
        ..options()
    };
    let fourth =
        scan_out_of_process(scanner(), &cache_file, std::slice::from_ref(&d), &retry).unwrap();
    assert_eq!(
        (fourth.scanned, fourth.from_cache),
        (1, 1),
        "only the crash, which still crashes"
    );
    assert_eq!(fourth.failed.len(), 1);
    assert_eq!(fourth.failed[0].0, crash);
}

#[test]
fn the_child_mode_prints_one_file_s_plugins() {
    let d = temp_dir("scan-one");
    let good = installed_copy(&d, "Good");
    let out = std::process::Command::new(scanner())
        .args(["--one", "clap"])
        .arg(&good)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    println!("{text}");
    assert!(out.status.success());
    let entry = ScanEntry::from_child_output(&good, &text).unwrap();
    assert_eq!(entry.plugins.len(), 3);
    assert_eq!(entry.plugins[1].id, "org.zonus.test.notes");
}

#[test]
fn a_missing_or_garbled_cache_reads_as_empty_and_writing_is_atomic() {
    let d = temp_dir("scan-garbled");
    let cache_file = d.join("cache.json");
    assert!(
        ScanCache::read(&cache_file).unwrap().entries.is_empty(),
        "no cache yet"
    );
    std::fs::write(&cache_file, "{ not json").unwrap();
    assert!(
        ScanCache::read(&cache_file).unwrap().entries.is_empty(),
        "a garbled cache is a rescan, not an error"
    );
    installed_copy(&d, "Good");
    scan_out_of_process(scanner(), &cache_file, std::slice::from_ref(&d), &options()).unwrap();
    let text = std::fs::read_to_string(&cache_file).unwrap();
    assert!(
        text.contains(&format!(
            "\"version\": {}",
            zonus_plugin_host::scan::CACHE_VERSION
        )),
        "{}",
        &text[..text.len().min(200)]
    );
    assert!(
        !d.join("cache.json.tmp").exists(),
        "the temporary file was renamed into place"
    );
}

#[test]
fn every_format_of_the_one_list_is_scanned_out_of_process() {
    use zonus_plugin_host::formats;
    let d = temp_dir("scan-formats");
    let clap = installed_copy(&d, "Good");
    let vst3 = installed_vst3(&d, "Zonus VST3 Test");
    let lv2 = installed_lv2(&d, "zonus-test");
    // A JSFX: no extension, found by its desc: line.
    let jsfx = d.join("effects/zonus_gain");
    std::fs::create_dir_all(jsfx.parent().unwrap()).unwrap();
    std::fs::write(
        &jsfx,
        "desc:Zonus scan gain\nslider1:1<0,2,0.01>Gain\n@sample\nspl0*=slider1;\n",
    )
    .unwrap();
    let cache_file = d.join("cache.json");
    let report =
        scan_out_of_process(scanner(), &cache_file, std::slice::from_ref(&d), &options()).unwrap();
    println!("{report:?}");
    let expect = if cfg!(target_os = "macos") {
        (4, 0)
    } else if cfg!(windows) {
        (4, 2)
    } else {
        (4, 1)
    };
    assert_eq!(
        (report.scanned, report.failed.len()),
        expect,
        "CLAP, VST3, LV2 and JSFX files (JSFX is built on macOS only, LV2 not on Windows)"
    );
    let plugins = ScanCache::read(&cache_file).unwrap().plugins();
    if cfg!(target_os = "macos") {
        assert!(plugins.iter().any(|p| p.format == Format::Jsfx
            && p.name == "Zonus scan gain"
            && p.path == jsfx
            && p.id == "effects/zonus_gain"));
    }
    assert!(
        plugins.iter().any(
            |p| p.format == Format::Clap && p.description == "Doubles every note an octave up."
        ),
        "a CLAP's description comes through the child and the cache"
    );
    let of = |f: Format| plugins.iter().filter(|p| p.format == f).count();
    assert_eq!((of(Format::Clap), of(Format::Vst3)), (3, 1));
    if cfg!(target_os = "macos") {
        assert!(
            of(Format::Au) >= 20,
            "the system's Audio Units, from the registry: {}",
            of(Format::Au)
        );
    }
    assert!(plugins.iter().any(|p| p.path == vst3) && plugins.iter().any(|p| p.path == clap));
    if !cfg!(windows) {
        assert!(
            plugins
                .iter()
                .any(|p| p.format == Format::Lv2 && p.id == "urn:zonus:test:lv2" && p.path == lv2),
            "the LV2 bundle, by its plug-in's URI"
        );
    }
    // The list the app and the scanner share names both, and each format scans its own files.
    let listed: Vec<Format> = formats::all_formats(None)
        .iter()
        .map(|f| f.format())
        .collect();
    assert_eq!(listed, formats::FORMATS.to_vec());
    assert_eq!(
        listed,
        vec![
            Format::Clap,
            Format::Vst3,
            Format::Au,
            Format::Jsfx,
            Format::Lv2
        ]
    );
}

#[test]
fn an_older_cache_is_dropped_so_everything_is_scanned_again() {
    // Cache files as earlier versions wrote them: version 1 without `description`, version 2 with a
    // JSFX named by its whole path. Their unchanged files would never be read again, so what they
    // say would stay for good. An older cache reads as empty instead: the next scan reads every file.
    let d = temp_dir("scan-old-cache");
    let file = d.join("cache.json");
    std::fs::write(
        &file,
        r#"{"version":1,"entries":[{"path":"/x/A.clap","format":"clap","modified":7,
            "plugins":[{"id":"a","name":"A","vendor":"V","version":"1","features":["audio-effect"]}],
            "failure":null}]}"#,
    )
    .unwrap();
    assert_eq!(zonus_plugin_host::scan::CACHE_VERSION, 3);
    assert!(ScanCache::read(&file).unwrap().plugins().is_empty());
    std::fs::write(
        &file,
        r#"{"version":2,"entries":[{"path":"/x/gain","format":"jsfx","modified":7,
            "plugins":[{"id":"/x/gain","name":"A","vendor":"JSFX","version":"","features":[],
            "description":""}],"failure":null}]}"#,
    )
    .unwrap();
    assert!(ScanCache::read(&file).unwrap().plugins().is_empty());
}

#[cfg(target_os = "macos")]
#[test]
fn a_cached_jsfx_is_named_by_the_folders_of_the_scan_at_hand() {
    let d = temp_dir("scan-jsfx-folder");
    let inner = d.join("utility");
    std::fs::create_dir_all(&inner).unwrap();
    std::fs::write(inner.join("gain"), "desc:Gain\n@sample\nspl0*=0.5;\n").unwrap();
    let cache_file = d.join("cache.json");
    let id_after = |place: &Path| {
        let places = [place.to_path_buf()];
        let r = scan_out_of_process(scanner(), &cache_file, &places, &options()).unwrap();
        let plugins = ScanCache::read(&cache_file).unwrap().plugins();
        let found = plugins.into_iter().find(|p| p.format == Format::Jsfx);
        (r.from_cache, found.unwrap().id)
    };
    assert_eq!(id_after(&inner), (0, "gain".into()));
    assert_eq!(
        id_after(&d),
        (1, "utility/gain".into()),
        "answered from the cache, named by the folder now searched"
    );
}
