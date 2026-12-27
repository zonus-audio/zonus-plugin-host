//! Shared by the host tests: the test plugins, built once, and their probes.

#![allow(dead_code)]

use std::ffi::{CString, c_char};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use zonus_plugin_api::{PluginError, PluginInstance, PluginState};

/// A test plugin crate's library, built by cargo into its own target directory (a nested cargo
/// must not wait on the lock of the one running the tests).
fn build_cdylib(package: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = root.join("target/test-plugin");
    let status = Command::new(env!("CARGO"))
        .args(["build", "--quiet", "-p", package, "--target-dir"])
        .arg(&target)
        .current_dir(&root)
        .status()
        .expect("cargo runs");
    assert!(status.success(), "{package} builds");
    let stem = package.replace('-', "_");
    let name = if cfg!(target_os = "macos") {
        format!("lib{stem}.dylib")
    } else if cfg!(windows) {
        format!("{stem}.dll")
    } else {
        format!("lib{stem}.so")
    };
    let built = target.join("debug").join(name);
    assert!(built.is_file(), "built at {}", built.display());
    built
}

/// The CLAP test plugin's library.
pub fn test_plugin() -> &'static Path {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| build_cdylib("zonus-clap-test-plugin"))
}

/// The VST3 test plugin's library.
pub fn vst3_test_plugin() -> &'static Path {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| build_cdylib("zonus-vst3-test-plugin"))
}

/// The LV2 test plugin's library.
pub fn lv2_test_plugin() -> &'static Path {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| build_cdylib("zonus-lv2-test-plugin"))
}

/// The LV2 test plugin as the bundle `<dir>/<name>.lv2`: its library and its Turtle, the binary's
/// name filled in; `edit` may change the plugin's description first.
pub fn installed_lv2_with(dir: &Path, name: &str, edit: impl Fn(String) -> String) -> PathBuf {
    let bundle = dir.join(format!("{name}.lv2"));
    std::fs::create_dir_all(&bundle).unwrap();
    let lib = lv2_test_plugin();
    let binary = lib.file_name().unwrap().to_string_lossy().into_owned();
    std::fs::copy(lib, bundle.join(&binary)).unwrap();
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../zonus-lv2-test-plugin/bundle");
    for ttl in ["manifest.ttl", "test.ttl", "presets.ttl"] {
        let text = std::fs::read_to_string(src.join(ttl))
            .unwrap()
            .replace("@BINARY@", &binary);
        let text = if ttl == "test.ttl" { edit(text) } else { text };
        std::fs::write(bundle.join(ttl), text).unwrap();
    }
    bundle
}

pub fn installed_lv2(dir: &Path, name: &str) -> PathBuf {
    installed_lv2_with(dir, name, |t| t)
}

/// A fresh, empty directory under the system temp dir.
pub fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("zonus-clap-tests-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// The CLAP test plugin copied to `<dir>/<name>.clap`: a plain file, the form CLAP has off macOS.
pub fn installed_copy(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(format!("{name}.clap"));
    std::fs::copy(test_plugin(), &p).unwrap();
    p
}

/// The VST3 test plugin as `<dir>/<name>.vst3`: a bundle with the binary in `Contents/MacOS` on
/// macOS, a plain file elsewhere (the single-file form the VST3 spec still accepts).
pub fn installed_vst3(dir: &Path, name: &str) -> PathBuf {
    let bundle = dir.join(format!("{name}.vst3"));
    if cfg!(target_os = "macos") {
        let macos = bundle.join("Contents/MacOS");
        std::fs::create_dir_all(&macos).unwrap();
        std::fs::copy(vst3_test_plugin(), macos.join(name)).unwrap();
    } else {
        std::fs::copy(vst3_test_plugin(), &bundle).unwrap();
    }
    bundle
}

/// The binary inside an installed VST3 test plugin (what a probe opens).
pub fn vst3_binary(bundle: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        bundle
            .join("Contents/MacOS")
            .join(bundle.file_stem().unwrap())
    } else {
        bundle.to_path_buf()
    }
}

/// Reads a test plugin's own counters and journal, from the same loaded image the host uses (the
/// loader hands out the one already loaded for the same path).
pub struct Probe {
    lib: libloading::Library,
}

impl Probe {
    pub fn open(path: &Path) -> Probe {
        Probe {
            lib: unsafe { libloading::Library::new(path) }.expect("the test plugin loads"),
        }
    }

    fn counter_of(&self, symbol: &[u8], name: &str) -> u64 {
        let f = unsafe {
            self.lib
                .get::<unsafe extern "C" fn(*const c_char) -> u64>(symbol)
        }
        .unwrap();
        let n = CString::new(name).unwrap();
        unsafe { f(n.as_ptr()) }
    }

    fn journal_of(&self, symbol: &[u8]) -> Vec<String> {
        let f = unsafe {
            self.lib
                .get::<unsafe extern "C" fn(*mut c_char, usize) -> usize>(symbol)
        }
        .unwrap();
        let n = unsafe { f(std::ptr::null_mut(), 0) };
        let mut buf = vec![0 as c_char; n + 1];
        unsafe { f(buf.as_mut_ptr(), buf.len()) };
        let bytes: Vec<u8> = buf.iter().take(n).map(|c| *c as u8).collect();
        String::from_utf8_lossy(&bytes)
            .lines()
            .map(str::to_string)
            .collect()
    }

    pub fn counter(&self, name: &str) -> u64 {
        self.counter_of(b"zonus_test_plugin_counter\0", name)
    }

    pub fn journal(&self) -> Vec<String> {
        self.journal_of(b"zonus_test_plugin_journal\0")
    }

    pub fn clear_journal(&self) {
        let f = unsafe {
            self.lib
                .get::<unsafe extern "C" fn()>(b"zonus_test_plugin_clear_journal\0")
        }
        .unwrap();
        unsafe { f() };
    }

    pub fn forward_key(&self, key: u32, modifiers: u32, text: u32) -> bool {
        let f = unsafe {
            self.lib.get::<unsafe extern "C" fn(u32, u32, u32) -> bool>(
                b"zonus_test_plugin_forward_key\0",
            )
        }
        .unwrap();
        unsafe { f(key, modifiers, text) }
    }

    /// A counter of the VST3 test plugin (`zonus_vst3_test_counter`).
    pub fn vst3_counter(&self, name: &str) -> u64 {
        self.counter_of(b"zonus_vst3_test_counter\0", name)
    }

    pub fn vst3_journal(&self) -> Vec<String> {
        self.journal_of(b"zonus_vst3_test_journal\0")
    }

    pub fn vst3_clear_journal(&self) {
        let f = unsafe {
            self.lib
                .get::<unsafe extern "C" fn()>(b"zonus_vst3_test_clear_journal\0")
        }
        .unwrap();
        unsafe { f() };
    }

    /// The VST3 test plugin's editor turns its gain knob: begin, perform, end edit.
    pub fn vst3_touch(&self, normalized: f64) -> bool {
        let f = unsafe {
            self.lib
                .get::<unsafe extern "C" fn(f64) -> bool>(b"zonus_vst3_test_touch\0")
        }
        .unwrap();
        unsafe { f(normalized) }
    }

    /// The VST3 test plugin asks for a restart (`RestartFlags`).
    pub fn vst3_restart(&self, flags: i32) -> bool {
        let f = unsafe {
            self.lib
                .get::<unsafe extern "C" fn(i32) -> bool>(b"zonus_vst3_test_restart\0")
        }
        .unwrap();
        unsafe { f(flags) }
    }
}

impl Probe {
    /// A counter of the LV2 test plugin (`zonus_lv2_test_counter`).
    pub fn lv2_counter(&self, name: &str) -> u64 {
        self.counter_of(b"zonus_lv2_test_counter\0", name)
    }

    pub fn lv2_journal(&self) -> Vec<String> {
        self.journal_of(b"zonus_lv2_test_journal\0")
    }

    pub fn lv2_clear_journal(&self) {
        let f = unsafe {
            self.lib
                .get::<unsafe extern "C" fn()>(b"zonus_lv2_test_clear_journal\0")
        }
        .unwrap();
        unsafe { f() };
    }

    /// Gives the LV2 test plugin a file to use, which its state then names.
    pub fn lv2_set_file(&self, path: &Path) {
        let path = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
        let f = unsafe {
            self.lib
                .get::<unsafe extern "C" fn(*const c_char)>(b"zonus_lv2_test_set_file\0")
        }
        .unwrap();
        unsafe { f(path.as_ptr()) };
    }

    /// The LV2 test plugin's open UI sends a note-on to the event input (`atom:eventTransfer`).
    pub fn lv2_ui_send_note(&self, key: u8) -> bool {
        let f = unsafe {
            self.lib
                .get::<unsafe extern "C" fn(u8) -> bool>(b"zonus_lv2_test_ui_send_note\0")
        }
        .unwrap();
        unsafe { f(key) }
    }

    /// The LV2 test plugin's open UI turns its gain knob (touch, write, release).
    pub fn lv2_ui_touch(&self, value: f32) -> bool {
        let f = unsafe {
            self.lib
                .get::<unsafe extern "C" fn(f32) -> bool>(b"zonus_lv2_test_ui_touch\0")
        }
        .unwrap();
        unsafe { f(value) }
    }
}

/// Two tones an octave apart, one per channel, so folding stereo to mono shows.
pub fn tone(block: usize, channel: usize, frames: usize, rate: f64) -> Vec<f32> {
    let hz = if channel == 0 { 220.0 } else { 440.0 };
    (0..frames)
        .map(|i| {
            (0.35 * (2.0 * std::f64::consts::PI * hz * (block * frames + i) as f64 / rate).sin())
                as f32
        })
        .collect()
}

/// `blocks` blocks of the tone on an audio thread of its own (silence into sidechains); the main
/// output's channels, each flattened over the blocks.
pub fn render(
    p: &mut Box<dyn zonus_plugin_api::PluginProcessor>,
    ports: &zonus_plugin_api::AudioPortLayout,
    blocks: usize,
    frames: usize,
    rate: f64,
) -> Vec<Vec<f32>> {
    use zonus_plugin_api::*;
    std::thread::scope(|s| {
        s.spawn(|| {
            let channels = ports.outputs.first().map_or(0, |p| p.channels as usize);
            let mut all = vec![Vec::new(); channels];
            for block in 0..blocks {
                let ins: Vec<Vec<Vec<f32>>> = ports
                    .inputs
                    .iter()
                    .map(|port| {
                        (0..port.channels as usize)
                            .map(|c| {
                                if port.main {
                                    tone(block, c, frames, rate)
                                } else {
                                    vec![0.0; frames]
                                }
                            })
                            .collect()
                    })
                    .collect();
                let in_refs: Vec<Vec<&[f32]>> = ins
                    .iter()
                    .map(|p| p.iter().map(|c| c.as_slice()).collect())
                    .collect();
                let inputs: Vec<PortBuffers> = in_refs
                    .iter()
                    .map(|c| PortBuffers { channels: c })
                    .collect();
                let mut outs: Vec<Vec<Vec<f32>>> = ports
                    .outputs
                    .iter()
                    .map(|p| vec![vec![0.0; frames]; p.channels as usize])
                    .collect();
                {
                    let mut out_refs: Vec<Vec<&mut [f32]>> = outs
                        .iter_mut()
                        .map(|p| p.iter_mut().map(|c| c.as_mut_slice()).collect())
                        .collect();
                    let mut outputs: Vec<PortBuffersMut> = out_refs
                        .iter_mut()
                        .map(|c| PortBuffersMut { channels: c })
                        .collect();
                    let ev_in = EventList::with_capacity(4);
                    let mut ev_out = EventList::with_capacity(256);
                    // A transport that moves with the audio, as the engine's does: seconds and beats
                    // from the block's first frame, the bar from the beats.
                    let seconds = (block * frames) as f64 / rate;
                    let beats = seconds * 120.0 / 60.0;
                    let transport = Transport {
                        playing: true,
                        tempo_bpm: 120.0,
                        time_signature: (4, 4),
                        position_beats: beats,
                        position_seconds: seconds,
                        bar_start_beats: (beats / 4.0).floor() * 4.0,
                        ..Default::default()
                    };
                    let mut io = ProcessIo {
                        frames,
                        steady_time: (block * frames) as u64,
                        transport: &transport,
                        inputs: &inputs,
                        outputs: &mut outputs,
                        events_in: &ev_in,
                        events_out: &mut ev_out,
                    };
                    p.process(&mut io);
                }
                if let Some(main) = outs.first() {
                    for (c, ch) in main.iter().enumerate() {
                        all[c].extend_from_slice(ch);
                    }
                }
            }
            all
        })
        .join()
        .unwrap()
    })
}

/// Every state in `bad` is refused as [`PluginError::BadState`] and moves no parameter.
pub fn refuses(i: &mut dyn PluginInstance, bad: &[(&str, PluginState)]) {
    let held = |i: &dyn PluginInstance| -> Vec<Option<f64>> {
        i.params().iter().map(|p| i.param_value(p.id)).collect()
    };
    let before = held(i);
    for (what, state) in bad {
        match i.load_state(state) {
            Err(PluginError::BadState(why)) => println!("{what}: {why}"),
            other => panic!("{what}: {other:?}"),
        }
        assert_eq!(held(i), before, "{what}: the instance is left as it was");
    }
}
