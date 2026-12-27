//! Out-of-process plugin scanning, and the cache it writes.
//!
//! Scanning is when a plugin is loaded for the first time, on a machine nobody tested it against,
//! and it is where third-party plugins overwhelmingly die. In process, one bad plugin takes the
//! whole DAW down and the person loses their session with no idea which of four hundred files did
//! it. So every file is loaded in a **child process** (the scanner binary, `--one`): it is the
//! child that dies, the parent records it, and the file is not tried again until it changes or a
//! retry is asked for.
//!
//! The parent never loads a plugin, so it can run inside the app; the binary's own parent mode
//! (`--cache`) calls the same [`scan_out_of_process`].

use crate::formats::{self, default_search_paths, find_plugin_files, format_of};
use crate::jsfx;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use zonus_plugin_api::{Format, PluginDescriptor};

/// An older cache is dropped, so every file is read again: 2 since descriptions are kept, 3 since a
/// JSFX is named by its place in its effects folder.
pub const CACHE_VERSION: u32 = 3;

/// How long one file gets before it is declared hung. A crash answers in milliseconds; a plugin
/// stuck in its own initialisation never answers, and without a deadline the scan would hang.
/// Generous, because a large sample-library plugin legitimately takes a while.
pub const PER_FILE_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Debug)]
pub struct ScanOptions {
    pub timeout: Duration,
    /// Try files that failed before, even if they have not changed.
    pub retry_failures: bool,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            timeout: PER_FILE_TIMEOUT,
            retry_failures: false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScanReport {
    /// Files loaded (in a child) this time.
    pub scanned: usize,
    /// Files answered from the cache, unchanged since.
    pub from_cache: usize,
    /// Cache entries dropped because their file is gone.
    pub removed: usize,
    /// Files that failed this time or are still failed, with the reason.
    pub failed: Vec<(PathBuf, String)>,
}

/// One plugin as the cache keeps it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CachedPlugin {
    pub id: String,
    pub name: String,
    pub vendor: String,
    pub version: String,
    pub features: Vec<String>,
    pub description: String,
}

/// One file: what is in it, or why it could not be read.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScanEntry {
    /// Empty for an Audio Unit, which is not a file.
    pub path: PathBuf,
    pub format: String,
    /// The file's modification time (for a macOS bundle, the later of the bundle's and its
    /// binary's), nanoseconds since the Unix epoch.
    pub modified: u128,
    pub plugins: Vec<CachedPlugin>,
    pub failure: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ScanCache {
    pub version: u32,
    pub entries: Vec<ScanEntry>,
}

fn nanos(t: SystemTime) -> u128 {
    t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos())
}

/// A fingerprint of when a file last changed: the later modification time of the file and (for a
/// macOS bundle) the binary inside, whose own time is what moves when a plugin is rebuilt, plus
/// the binary's size, because a copy can carry its source's time.
pub fn modified(path: &Path) -> u128 {
    let meta = |p: &Path| std::fs::metadata(p).ok();
    let own = meta(path).and_then(|m| m.modified().ok()).map_or(0, nanos);
    let binary = formats::binary_inside(path).and_then(|b| meta(&b));
    let inner = binary
        .as_ref()
        .and_then(|m| m.modified().ok())
        .map_or(0, nanos);
    let size = binary.map_or(0, |m| u128::from(m.len()));
    own.max(inner) ^ (size << 96)
}

impl ScanCache {
    /// The cache at `path`. Missing or unreadable is an empty cache: the answer is a rescan, not
    /// an error the person has to deal with.
    pub fn read(path: &Path) -> std::io::Result<ScanCache> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(ScanCache::default()),
            Err(e) => return Err(e),
        };
        Ok(serde_json::from_str::<ScanCache>(&text)
            .ok()
            .filter(|c| c.version == CACHE_VERSION)
            .unwrap_or_default())
    }

    /// Written to a temporary file and renamed into place, so a reader never sees half of it.
    pub fn write(&self, path: &Path) -> std::io::Result<()> {
        let tmp = path.with_extension("json.tmp");
        std::fs::write(
            &tmp,
            serde_json::to_string_pretty(self).map_err(std::io::Error::other)?,
        )?;
        std::fs::rename(&tmp, path)
    }

    /// Every plugin the cache knows, as the plugin API describes them.
    pub fn plugins(&self) -> Vec<PluginDescriptor> {
        self.entries
            .iter()
            .filter(|e| e.failure.is_none())
            .filter_map(|e| Some((e, Format::from_name(&e.format)?)))
            .flat_map(|(e, format)| {
                e.plugins.iter().map(move |p| PluginDescriptor {
                    format,
                    id: p.id.clone(),
                    name: p.name.clone(),
                    vendor: p.vendor.clone(),
                    version: p.version.clone(),
                    features: p.features.clone(),
                    description: p.description.clone(),
                    path: e.path.clone(),
                })
            })
            .collect()
    }
}

fn key_of(path: &Path) -> String {
    format_of(path).map_or("unknown", Format::name).to_string()
}

fn cached(found: Vec<PluginDescriptor>) -> Vec<CachedPlugin> {
    found
        .into_iter()
        .map(|d| CachedPlugin {
            id: d.id,
            name: d.name,
            vendor: d.vendor,
            version: d.version,
            features: d.features,
            description: d.description,
        })
        .collect()
}

/// What the child prints: one line of JSON.
#[derive(Serialize, Deserialize)]
struct ChildAnswer {
    plugins: Vec<CachedPlugin>,
    failure: Option<String>,
}

impl ScanEntry {
    /// Reads a child's answer for `path`; `None` when there is none (it died before answering).
    pub fn from_child_output(path: &Path, stdout: &str) -> Option<ScanEntry> {
        let line = stdout.lines().rev().find(|l| l.starts_with('{'))?;
        let answer: ChildAnswer = serde_json::from_str(line).ok()?;
        Some(ScanEntry {
            path: path.to_path_buf(),
            format: key_of(path),
            modified: modified(path),
            plugins: answer.plugins,
            failure: answer.failure,
        })
    }

    fn failed(path: &Path, why: String) -> ScanEntry {
        ScanEntry {
            path: path.to_path_buf(),
            format: key_of(path),
            modified: modified(path),
            plugins: Vec::new(),
            failure: Some(why),
        }
    }
}

/// The child: `<format> <file>`. Prints the answer and returns the exit code.
pub fn child_main(args: &[String]) -> i32 {
    let [format, file] = args else {
        eprintln!("usage: zonus-plugin-scan --one <clap|vst3|au|lv2|jsfx> <file>");
        return 2;
    };
    if Format::from_name(format).is_none_or(|f| Some(f) != format_of(Path::new(file))) {
        eprintln!("unknown format {format} for {file}");
        return 2;
    }
    // The parent knows the folders searched, and names a JSFX by them itself.
    let answer = match formats::scan_file(Path::new(file), &[]) {
        Ok(found) => ChildAnswer {
            plugins: cached(found),
            failure: None,
        },
        Err(e) => ChildAnswer {
            plugins: Vec::new(),
            failure: Some(e.to_string()),
        },
    };
    println!("{}", serde_json::to_string(&answer).unwrap_or_default());
    0
}

/// Runs the child on one file, with the deadline.
fn scan_one(scanner: &Path, file: &Path, timeout: Duration) -> ScanEntry {
    let child = Command::new(scanner)
        .args(["--one", &key_of(file)])
        .arg(file)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => return ScanEntry::failed(file, format!("the scanner did not start: {e}")),
    };
    // The pipes are drained on threads, so a chatty plugin cannot fill one and stall the child.
    let drain = |r: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut s = String::new();
            if let Some(mut r) = r {
                let _ = r.read_to_string(&mut s);
            }
            s
        })
    };
    let out = drain(
        child
            .stdout
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
    );
    let err = drain(
        child
            .stderr
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
    );
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(_) => break None,
        }
    };
    let (stdout, stderr) = (
        out.join().unwrap_or_default(),
        err.join().unwrap_or_default(),
    );
    let Some(status) = status else {
        return ScanEntry::failed(file, format!("timed out after {} s", timeout.as_secs_f64()));
    };
    if let Some(entry) = status
        .success()
        .then(|| ScanEntry::from_child_output(file, &stdout))
        .flatten()
    {
        return entry;
    }
    let tail: String = stderr
        .lines()
        .rev()
        .take(3)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join(" | ");
    ScanEntry::failed(
        file,
        format!(
            "crashed ({}){}",
            describe(&status),
            if tail.is_empty() {
                String::new()
            } else {
                format!(": {tail}")
            }
        ),
    )
}

fn describe(status: &std::process::ExitStatus) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = status.signal() {
            return format!("signal {sig}");
        }
    }
    match status.code() {
        Some(c) => format!("exit status {c}"),
        None => "no exit status".into(),
    }
}

/// Scans `places` (folders or plug-in files; every format's default folders, with `CLAP_PATH`,
/// when empty), loading each new or changed file in a child process (`scanner --one`), and brings the
/// cache at `cache_path` up to date. `ZONUS_SCAN_IN_PROCESS=1` scans in this process instead: one
/// crash takes the caller with it, which is what you want with a debugger on a plugin of ours.
pub fn scan_out_of_process(
    scanner: &Path,
    cache_path: &Path,
    places: &[PathBuf],
    options: &ScanOptions,
) -> std::io::Result<ScanReport> {
    let dirs = if places.is_empty() {
        default_search_paths()
    } else {
        places.to_vec()
    };
    let files = find_plugin_files(&dirs);
    let old = ScanCache::read(cache_path)?;
    let in_process =
        std::env::var("ZONUS_SCAN_IN_PROCESS").is_ok_and(|v| v != "0" && !v.is_empty());
    let mut report = ScanReport::default();
    // Entries outside the places scanned this time are kept: a scan of one folder does not forget
    // the others. Inside them, a file that is gone is dropped.
    let scanned_here = |p: &Path| dirs.iter().any(|d| p.starts_with(d));
    let mut entries: Vec<ScanEntry> = Vec::new();
    for e in &old.entries {
        if scanned_here(&e.path) && !files.contains(&e.path) {
            report.removed += 1;
        } else if !scanned_here(&e.path) {
            entries.push(e.clone());
        }
    }
    for file in &files {
        let known = old.entries.iter().find(|e| &e.path == file);
        let unchanged = known.is_some_and(|e| e.modified == modified(file));
        let mut entry = match known {
            Some(e) if unchanged && (e.failure.is_none() || !options.retry_failures) => {
                report.from_cache += 1;
                e.clone()
            }
            _ => {
                report.scanned += 1;
                if in_process {
                    match formats::scan_file(file, &dirs) {
                        Ok(found) => ScanEntry {
                            path: file.clone(),
                            format: key_of(file),
                            modified: modified(file),
                            plugins: cached(found),
                            failure: None,
                        },
                        Err(e) => ScanEntry::failed(file, e.to_string()),
                    }
                } else {
                    scan_one(scanner, file, options.timeout)
                }
            }
        };
        // Named here rather than in the child: the folders searched can change while the file and its
        // cached entry do not.
        if entry.format == Format::Jsfx.name() {
            for p in &mut entry.plugins {
                p.id = jsfx::effect_id(file, &dirs);
            }
        }
        if let Some(why) = &entry.failure {
            report.failed.push((file.clone(), why.clone()));
        }
        entries.push(entry);
    }
    // Audio Units are not files: the system's registry lists them, and reading it runs no plug-in
    // code, so they are listed here each time rather than scanned in a child.
    entries.retain(|e| e.format != Format::Au.name());
    let units = crate::au::AuFormat::list();
    for d in units {
        entries.push(ScanEntry {
            path: d.path.clone(),
            format: Format::Au.name().into(),
            modified: 0,
            plugins: cached(vec![d]),
            failure: None,
        });
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    ScanCache {
        version: CACHE_VERSION,
        entries,
    }
    .write(cache_path)?;
    Ok(report)
}
