//! Wraps the test plugins the way real ones are installed.
#![allow(dead_code)] // Not every test file uses every helper.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use quietbus_plugins::vst3::{classes, Vst3Plugin};

/// A fresh plugin bundle around one of the libraries in `examples/`.
pub fn bundle(example: &str) -> PathBuf {
    let worker = Path::new(env!("CARGO_BIN_EXE_quietbus-plugin-scan"));
    let (prefix, end) = (std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX);
    let library = worker
        .with_file_name("examples")
        .join(format!("{prefix}{example}{end}"));
    assert!(
        library.exists(),
        "run `cargo test`, which builds {library:?}"
    );
    wrap(example, &std::fs::read(library).unwrap())
}

/// A plugin bundle with any content as its program.
pub fn wrap(name: &str, program: &[u8]) -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let unique = format!("{}-{}", std::process::id(), NEXT.fetch_add(1, Relaxed));
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(unique);
    let bundle = folder.join(format!("{name}.vst3"));
    if cfg!(windows) {
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(&bundle, program).unwrap();
        return bundle;
    }
    std::fs::create_dir_all(bundle.join("Contents/MacOS")).unwrap();
    std::fs::write(bundle.join("Contents/MacOS").join(name), program).unwrap();
    let info = format!(
        "<plist version=\"1.0\"><dict><key>CFBundleExecutable</key><string>{name}</string>\
         <key>CFBundleIdentifier</key><string>test.{name}</string>\
         <key>CFBundlePackageType</key><string>BNDL</string></dict></plist>"
    );
    std::fs::write(bundle.join("Contents/Info.plist"), info).unwrap();
    bundle
}

/// Loads one effect of the fixture by name.
pub fn effect(name: &str) -> Box<Vst3Plugin> {
    static FILE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    let file = FILE.get_or_init(|| bundle("fixture_plugin"));
    let all = classes(file).unwrap();
    let class = all.iter().find(|c| c.name == name).unwrap();
    Box::new(Vst3Plugin::load(file, class).unwrap())
}
