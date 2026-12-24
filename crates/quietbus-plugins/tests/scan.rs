//! Broken plugins must only hurt the scanner's child process.
#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use std::path::Path;
use std::time::{Duration, Instant};

use quietbus_plugins::scan::{find_files, scan_file, ScanResult};

fn scan(file: &Path, seconds: u64) -> ScanResult {
    let worker = Path::new(env!("CARGO_BIN_EXE_quietbus-plugin-scan"));
    scan_file(worker, file, Duration::from_secs(seconds)).unwrap()
}

#[test]
fn lists_every_effect_in_a_file() {
    let ScanResult::Found(classes) = scan(&common::bundle("fixture_plugin"), 60) else {
        panic!("the test plugin did not load");
    };
    assert_eq!(classes.len(), 10);
    assert_eq!((classes[0].name.as_str(), classes[0].id), ("Gain", [1; 16]));
}

#[test]
fn survives_a_plugin_that_crashes() {
    let file = common::bundle("crashing_plugin");
    assert_eq!(scan(&file, 60), ScanResult::Crashed);
}

#[test]
fn gives_up_on_a_plugin_that_hangs() {
    let start = Instant::now();
    let file = common::bundle("hanging_plugin");
    assert_eq!(scan(&file, 3), ScanResult::TimedOut);
    assert!(start.elapsed() < Duration::from_secs(30));
}

#[test]
fn explains_files_that_are_not_plugins() {
    let file = common::wrap("text", b"this is not a program");
    assert!(matches!(scan(&file, 60), ScanResult::Unusable(_)));
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
fn names_intel_only_plugins() {
    let head = [0xcf, 0xfa, 0xed, 0xfe, 0x07, 0, 0, 0x01, 0, 0, 0, 0];
    let ScanResult::Unusable(why) = scan(&common::wrap("intel", &head), 60) else {
        panic!("an Intel plugin was accepted");
    };
    assert!(why.contains("Intel"));
}

#[test]
fn finds_plugins_in_subfolders() {
    let file = common::wrap("nested", b"");
    let folders = [file.parent().unwrap().to_owned()];
    assert_eq!(find_files(&folders), vec![file]);
    assert!(find_files(&[folders[0].join("missing")]).is_empty());
}
