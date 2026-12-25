//! Finds plugins. Each file is opened in a child process with a time limit, so
//! a broken plugin cannot hurt the app.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use crate::vst3::{self, PluginClass};

/// Marks our lines, because plugins may print too.
const MARK: &str = "quietbus-scan:";
const MAX_DEPTH: usize = 4;

/// What the scan learned about one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScanResult {
    /// It loaded; these are the plugins inside.
    Found(Vec<PluginClass>),
    /// It cannot be used, and why, in words for the user.
    Unusable(String),
    /// It crashed while loading.
    Crashed,
    /// It did not finish in time.
    TimedOut,
}

/// The folders VST3 plugins are installed in, whether or not they exist.
#[must_use]
pub fn standard_folders() -> Vec<PathBuf> {
    let from_env =
        |name: &str, rest: &str| std::env::var_os(name).map(|v| Path::new(&v).join(rest));
    let folders = if cfg!(windows) {
        [
            from_env("LOCALAPPDATA", "Programs/Common/VST3"),
            from_env("COMMONPROGRAMFILES", "VST3"),
        ]
    } else {
        [
            from_env("HOME", "Library/Audio/Plug-Ins/VST3"),
            Some(PathBuf::from("/Library/Audio/Plug-Ins/VST3")),
        ]
    };
    folders.into_iter().flatten().collect()
}

/// Lists `.vst3` files and bundles below the folders, without opening them.
#[must_use]
pub fn find_files(folders: &[PathBuf]) -> Vec<PathBuf> {
    fn walk(folder: &Path, depth: usize, found: &mut Vec<PathBuf>) {
        // A missing or unreadable folder simply holds no plugins.
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("vst3"))
            {
                found.push(path);
            } else if depth > 0 && path.is_dir() {
                walk(&path, depth - 1, found);
            }
        }
    }
    let mut found = Vec::new();
    folders.iter().for_each(|f| walk(f, MAX_DEPTH, &mut found));
    found.sort();
    found.dedup();
    found
}

/// Opens one file in a child process. `worker` is the `quietbus-plugin-scan`
/// program shipped beside the app. Blocks for up to `limit`, so call it from a
/// background thread.
///
/// # Errors
/// Fails when the worker itself cannot be started.
pub fn scan_file(worker: &Path, file: &Path, limit: Duration) -> std::io::Result<ScanResult> {
    let mut child = Command::new(worker)
        .arg(file)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let (sender, receiver) = mpsc::channel();
    if let Some(mut stdout) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            // Broken output is handled like no output.
            let _ = stdout.by_ref().take(1 << 20).read_to_end(&mut bytes);
            let _ = sender.send(String::from_utf8_lossy(&bytes).into_owned());
        });
    }
    let output = receiver.recv_timeout(limit);
    // The answer is complete, or it is too late for one.
    let _ = child.kill();
    child.wait()?;
    Ok(output.map_or(ScanResult::TimedOut, |text| parse(&text)))
}

/// The whole job of the worker program: prints what `file` contains.
///
/// # Errors
/// Fails when the answer cannot be written.
pub fn run_worker(file: &Path) -> std::io::Result<()> {
    let result =
        wrong_processor(file).map_or_else(|| vst3::classes(file).map_err(|e| e.to_string()), Err);
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(report(&result).as_bytes())?;
    stdout.flush()
}

/// The answer as text. It starts with a new line, because the plugin may have
/// left one unfinished, and is written in one go.
fn report(result: &Result<Vec<PluginClass>, String>) -> String {
    let classes = match result {
        Err(why) => return format!("\n{MARK}no\t{}\n", clean(why)),
        Ok(classes) => classes,
    };
    let line = |class: &PluginClass| {
        let id = u128::from_be_bytes(class.id);
        let (name, vendor) = (clean(&class.name), clean(&class.vendor));
        let (version, effect) = (clean(&class.version), class.is_effect);
        format!("{MARK}class\t{id:032x}\t{effect}\t{name}\t{vendor}\t{version}\n")
    };
    let lines: String = classes.iter().map(line).collect();
    format!("\n{lines}{MARK}done\t{}\n", classes.len())
}

fn clean(text: &str) -> String {
    text.replace(char::is_control, " ")
}

fn parse(output: &str) -> ScanResult {
    let mut found = Vec::new();
    for line in output.lines().filter_map(|l| l.strip_prefix(MARK)) {
        let fields: Vec<&str> = line.split('\t').collect();
        match fields[..] {
            ["done", count] if count == found.len().to_string() => {
                return ScanResult::Found(found);
            }
            ["done", _] => {
                return ScanResult::Unusable("its list of plugins could not be read".into());
            }
            ["no", why] => return ScanResult::Unusable(why.into()),
            ["class", id, effect, name, vendor, version] => {
                let Ok(id) = u128::from_str_radix(id, 16) else {
                    continue;
                };
                found.push(PluginClass {
                    id: id.to_be_bytes(),
                    name: name.into(),
                    vendor: vendor.into(),
                    version: version.into(),
                    is_effect: effect == "true",
                });
            }
            _ => {}
        }
    }
    // The last line never came, so the plugin took the worker down.
    ScanResult::Crashed
}

/// Explains a file built for another processor, or `None` if it may fit.
#[cfg(target_os = "macos")]
fn wrong_processor(file: &Path) -> Option<String> {
    let folder = std::fs::read_dir(file.join("Contents/MacOS")).ok()?;
    let mut binaries = folder.flatten().filter_map(|e| mac_processors(&e.path()));
    let kinds = binaries.next()?;
    let ours: u32 = if cfg!(target_arch = "aarch64") {
        0x0100_000c
    } else {
        0x0100_0007
    };
    (!kinds.contains(&ours)).then(|| "it is made for another processor (Intel only)".into())
}

/// CPU types in a Mach-O file, or `None` if it is something else.
#[cfg(target_os = "macos")]
fn mac_processors(file: &Path) -> Option<Vec<u32>> {
    let mut head = Vec::new();
    let file = std::fs::File::open(file).ok()?;
    file.take(4_096).read_to_end(&mut head).ok()?;
    let word = |at: usize| head.get(at..at + 4)?.try_into().ok();
    let big = |at| word(at).map(u32::from_be_bytes);
    match big(0)? {
        0xcffa_edfe => Some(vec![u32::from_le_bytes(word(4)?)]),
        0xcafe_babe => (0..big(4)?.min(16) as usize)
            .map(|i| big(8 + i * 20))
            .collect(),
        _ => None,
    }
}

/// Windows refuses such files itself and says so.
#[cfg(not(target_os = "macos"))]
fn wrong_processor(_: &Path) -> Option<String> {
    None
}

/// A Windows plugin is one file, or a folder with one file per processor.
#[cfg(windows)]
pub(crate) fn windows_binary(path: &Path) -> PathBuf {
    let folder = if cfg!(target_arch = "aarch64") {
        "arm64-win"
    } else {
        "x86_64-win"
    };
    match path.file_name() {
        Some(name) if path.is_dir() => path.join("Contents").join(folder).join(name),
        _ => path.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn class(name: &str) -> PluginClass {
        PluginClass {
            id: [7; 16],
            name: name.into(),
            vendor: "Maker".into(),
            version: "1.0".into(),
            is_effect: true,
        }
    }

    #[test]
    fn an_answer_is_read_back_after_unfinished_plugin_output() {
        let found = vec![class("One"), class("Two")];
        let output = format!("Loading...{}bye", report(&Ok(found.clone())));
        assert_eq!(parse(&output), ScanResult::Found(found));
        let output = format!("Loading...{}", report(&Err("too old".into())));
        assert_eq!(parse(&output), ScanResult::Unusable("too old".into()));
    }

    #[test]
    fn a_missing_plugin_is_not_passed_over_in_silence() {
        let output = report(&Ok(vec![class("One"), class("Two")]));
        let damaged = output.replacen(MARK, "", 1);
        assert!(matches!(parse(&damaged), ScanResult::Unusable(_)));
        let cut = output.split(&format!("{MARK}done")).next();
        assert_eq!(cut.map(parse), Some(ScanResult::Crashed));
    }
}
