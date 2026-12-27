//! The plugin scanner, a process of its own.
//!
//! - `zonus-plugin-scan --cache <file.json> [--retry-failures] [dir or .clap ...]`: scans the given
//!   places (the default CLAP folders and `CLAP_PATH` when none), each file in a child process of
//!   its own, and writes the cache the app reads.
//! - `zonus-plugin-scan --one clap <file>`: the child: loads one file, prints what is in it as one
//!   line of JSON and exits. A plugin that crashes takes only this process with it.

use std::path::PathBuf;
use zonus_plugin_host::scan::{ScanOptions, child_main, scan_out_of_process};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--one") {
        std::process::exit(child_main(&args[1..]));
    }
    let mut cache = None;
    let mut options = ScanOptions::default();
    let mut dirs = Vec::new();
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--cache" => cache = it.next().map(PathBuf::from),
            "--retry-failures" => options.retry_failures = true,
            _ => dirs.push(PathBuf::from(a)),
        }
    }
    let Some(cache) = cache else {
        eprintln!(
            "usage: zonus-plugin-scan --cache <file.json> [--retry-failures] [dir or .clap ...]"
        );
        std::process::exit(2);
    };
    let me = std::env::current_exe().expect("the scanner knows where it is");
    match scan_out_of_process(&me, &cache, &dirs, &options) {
        Ok(report) => {
            println!(
                "scanned {}, from cache {}, removed {}, failed {}",
                report.scanned,
                report.from_cache,
                report.removed,
                report.failed.len()
            );
            for (path, why) in &report.failed {
                println!("  {}: {why}", path.display());
            }
        }
        Err(e) => {
            eprintln!("scan failed: {e}");
            std::process::exit(1);
        }
    }
}
