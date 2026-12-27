//! CLAP hosting, C-1: finding what is installed, against the test plugin built in this repository instead of whatever the machine has.

use crate::common::*;
use std::path::{Path, PathBuf};
use zonus_plugin_api::{Format, PluginError, PluginFormat};
use zonus_plugin_host::clap::*;

#[test]
fn a_file_s_format_is_told_by_its_name() {
    use zonus_plugin_host::formats::format_of;
    assert_eq!(format_of(Path::new("/x/Thing.clap")), Some(Format::Clap));
    assert_eq!(format_of(Path::new("/x/Thing.CLAP")), Some(Format::Clap));
    assert_eq!(
        format_of(Path::new("/x/Thing.vst3")),
        Some(Format::Vst3),
        "a .vst3 is left to its own format"
    );
    assert_eq!(format_of(Path::new("/x/Thing.txt")), None);
    assert_eq!(ClapFormat::new().format(), Format::Clap);
}

#[test]
fn the_default_search_paths_and_clap_path() {
    let before = default_search_paths();
    println!("{before:?}");
    assert!(
        before.len() >= 2,
        "the two per-OS locations, got {}",
        before.len()
    );
    // The spec REQUIRES a host to read CLAP_PATH. Only this test touches the variable.
    let extra = std::env::temp_dir().join("zonus-clap-path-test");
    let other = std::env::temp_dir().join("zonus-clap-path-test-2");
    let joined = std::env::join_paths([&extra, &other]).unwrap();
    unsafe { std::env::set_var("CLAP_PATH", &joined) };
    let with_env = default_search_paths();
    unsafe { std::env::remove_var("CLAP_PATH") };
    println!("{with_env:?}");
    assert!(
        with_env.contains(&extra) && with_env.contains(&other),
        "every CLAP_PATH entry is searched"
    );
}

#[test]
fn a_search_finds_files_and_bundles_and_does_not_descend_into_a_bundle() {
    let d = temp_dir("search");
    std::fs::create_dir_all(d.join("sub/Bundle.clap/Contents/MacOS")).unwrap();
    std::fs::write(d.join("sub/Bundle.clap/Contents/MacOS/Inner.clap"), b"").unwrap();
    std::fs::write(d.join("Plain.clap"), b"").unwrap();
    std::fs::write(d.join("other.vst3"), b"").unwrap();
    let flat = find_clap_files(std::slice::from_ref(&d), false);
    let deep = find_clap_files(std::slice::from_ref(&d), true);
    println!("flat {flat:?}\ndeep {deep:?}");
    assert_eq!(flat, vec![d.join("Plain.clap")]);
    assert_eq!(deep, vec![d.join("Plain.clap"), d.join("sub/Bundle.clap")]);
}

#[test]
fn one_file_lists_every_plugin_in_it_with_distinct_ids() {
    let d = temp_dir("list");
    let file = installed_copy(&d, "Zonus Tests");
    let found: Vec<_> = ClapFormat::new()
        .scan(std::slice::from_ref(&d))
        .into_iter()
        .map(|r| r.unwrap())
        .collect();
    for f in &found {
        println!(
            "{} | {} | {} | {} | {:?} | {}",
            f.id,
            f.name,
            f.vendor,
            f.version,
            f.features,
            category_for(&f.features)
        );
    }
    assert_eq!(found.len(), 3, "three plugins in one file");
    let mut ids: Vec<_> = found.iter().map(|f| f.id.clone()).collect();
    ids.dedup();
    assert_eq!(
        ids.len(),
        3,
        "every plugin got a distinct id; two that collided would load as each other"
    );
    assert!(
        found
            .iter()
            .all(|f| !f.name.is_empty() && f.path == file && f.format == Format::Clap)
    );
    assert_eq!(found[0].vendor, "Zonus tests");
    let doubler = found
        .iter()
        .find(|f| f.name == "Test Note Doubler")
        .unwrap();
    assert_eq!(
        doubler.description, "Doubles every note an octave up.",
        "the descriptor's description, where the device bundle names a device's category"
    );
    assert_eq!(
        category_for(&found[0].features),
        "utility",
        "the most specific feature, not 'audio-effect'"
    );
    assert_eq!(
        category_for(&["instrument".into(), "stereo".into()]),
        "Instrument"
    );
}

#[test]
fn an_id_names_one_plugin_out_of_its_file() {
    let d = temp_dir("one");
    let file = installed_copy(&d, "Zonus Tests");
    let all = ClapFormat::scan_file(&file).unwrap();
    // The SECOND plugin, so "the first one in the file" cannot pass by accident.
    let mut desc = all[1].clone();
    let instance = ClapFormat::new().instantiate(&desc).unwrap();
    assert_eq!(instance.descriptor().id, "org.zonus.test.notes");
    assert_eq!(instance.descriptor().name, "Test Note Doubler");
    // No id, or one the file does not have, is no plugin: never a guess.
    for none in ["", "org.zonus.test.nosuch"] {
        desc.id = none.into();
        assert!(matches!(
            ClapFormat::new().instantiate(&desc),
            Err(PluginError::NotFound(_))
        ));
    }
}

#[test]
fn a_library_is_shared_and_initialised_once_while_alive() {
    let d = temp_dir("refcount");
    let file = installed_copy(&d, "Counted");
    let probe = Probe::open(&file);
    let inits = probe.counter("entry_init");
    let lib = ClapLibrary::open(&file).unwrap();
    let again = ClapLibrary::open(&file).unwrap();
    println!("entry_init {} -> {}", inits, probe.counter("entry_init"));
    assert!(
        std::sync::Arc::ptr_eq(&lib, &again),
        "opening twice JOINS the first"
    );
    assert_eq!(
        probe.counter("entry_init"),
        inits + 1,
        "init ran once for two opens"
    );
    assert!(
        probe
            .journal()
            .iter()
            .any(|l| l == &format!("entry_init {}", file.display())),
        "init gets the .clap path"
    );
    let deinits = probe.counter("entry_deinit");
    drop(lib);
    assert_eq!(
        probe.counter("entry_deinit"),
        deinits,
        "still open through the second owner"
    );
    drop(again);
    assert_eq!(
        probe.counter("entry_deinit"),
        deinits + 1,
        "deinit when the last owner goes"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn a_macos_bundle_is_a_directory_with_the_binary_inside() {
    let d = temp_dir("bundle");
    let bundle = d.join("Zonus Bundle.clap");
    let macos = bundle.join("Contents/MacOS");
    std::fs::create_dir_all(&macos).unwrap();
    // Named after the bundle is usual, not required: this one is not.
    std::fs::copy(test_plugin(), macos.join("binary")).unwrap();
    assert_eq!(
        ClapLibrary::binary_inside(&bundle),
        Some(macos.join("binary"))
    );
    let lib = ClapLibrary::open(&bundle).unwrap();
    assert_eq!(lib.descriptors().len(), 3);
    assert_eq!(
        find_clap_files(std::slice::from_ref(&d), true),
        vec![bundle.clone()]
    );

    let empty = d.join("Empty.clap");
    std::fs::create_dir_all(empty.join("Contents/MacOS")).unwrap();
    let why = ClapLibrary::open(&empty).err().unwrap();
    println!("{why}");
    assert!(
        why.contains("holds no loadable binary inside Contents/MacOS"),
        "{why}"
    );
}

#[test]
fn what_is_not_a_clap_is_refused_saying_why() {
    let d = temp_dir("refuse");
    let not_a_lib = d.join("not-a.clap");
    std::fs::write(&not_a_lib, "this is not a shared library").unwrap();
    let why = ClapLibrary::open(&not_a_lib).err().unwrap();
    println!("{why}");
    assert!(why.starts_with("could not be loaded"), "{why}");

    let missing: PathBuf = d.join("nowhere.clap");
    let why = ClapLibrary::open(&missing).err().unwrap();
    println!("{why}");
    assert!(why.starts_with("does not exist"), "{why}");

    let results = ClapFormat::new().scan(&[d]);
    assert_eq!(results.len(), 1);
    assert!(
        results[0].is_err(),
        "a stray .clap is reported, not skipped silently"
    );
}
