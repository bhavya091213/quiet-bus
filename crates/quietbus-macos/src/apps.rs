//! Lists apps that can play audio, one entry per app.
#![allow(unsafe_code)] // Process paths come from C functions.

use std::collections::BTreeMap;
use std::ffi::{c_void, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use objc2_core_audio::{
    kAudioHardwarePropertyProcessObjectList, kAudioProcessPropertyBundleID,
    kAudioProcessPropertyIsRunningOutput, kAudioProcessPropertyPID, AudioObjectID,
};
use objc2_core_foundation::{CFBundle, CFURL};
use quietbus_core::platform::{AppId, AudioApp, PlatformError};

use crate::hal;

pub fn list() -> Result<Vec<AudioApp>, PlatformError> {
    let address = hal::global(kAudioHardwarePropertyProcessObjectList);
    let processes = hal::get_ids(hal::SYSTEM, address)?;
    Ok(group(processes.into_iter().filter_map(describe)))
}

/// The audio processes of one app right now, and whether any is playing.
pub fn processes_of(app: &AppId) -> Result<(Vec<AudioObjectID>, bool), PlatformError> {
    let address = hal::global(kAudioHardwarePropertyProcessObjectList);
    let found: Vec<_> = hal::get_ids(hal::SYSTEM, address)?
        .into_iter()
        .filter_map(|process| Some((process, describe(process)?)))
        .filter(|(_, description)| description.id == *app)
        .collect();
    let playing = found.iter().any(|(_, description)| description.is_playing);
    Ok((
        found.into_iter().map(|(process, _)| process).collect(),
        playing,
    ))
}

/// Joins an app's processes: a browser plays from a helper, for example.
fn group(processes: impl Iterator<Item = AudioApp>) -> Vec<AudioApp> {
    let mut apps = BTreeMap::<String, AudioApp>::new();
    for process in processes {
        apps.entry(process.id.0.clone())
            .and_modify(|app| app.is_playing |= process.is_playing)
            .or_insert(process);
    }
    apps.into_values().collect()
}

/// `None` for Quietbus, for a process that just exited, and for system
/// services that are silent.
fn describe(process: AudioObjectID) -> Option<AudioApp> {
    let pid = hal::get::<i32>(process, hal::global(kAudioProcessPropertyPID)).ok()?;
    if u32::try_from(pid).ok()? == std::process::id() {
        return None;
    }
    let playing = hal::get::<u32>(process, hal::global(kAudioProcessPropertyIsRunningOutput));
    let is_playing = playing.is_ok_and(|p| p != 0);
    let path = path_of(pid);
    let app = path
        .as_deref()
        .and_then(outermost_app)
        .map(Path::to_path_buf)
        .or_else(|| {
            // Web views play from a system service that works for an app.
            outermost_app(&path_of(responsible_for(pid)?)?).map(Path::to_path_buf)
        });
    if !is_playing && !app.as_deref().is_some_and(is_user_app) {
        return None;
    }
    let (id, name) = match app {
        Some(app) => (bundle_id(&app)?, app.file_stem()?.to_string_lossy().into()),
        None => {
            let bundle = hal::get_string(process, hal::global(kAudioProcessPropertyBundleID));
            let name = path
                .as_deref()
                .and_then(Path::file_name)
                .map(|n| n.to_string_lossy().into_owned());
            let id = bundle.ok().filter(|b| !b.is_empty()).or(name.clone())?;
            (id.clone(), name.unwrap_or(id))
        }
    };
    Some(AudioApp {
        id: AppId(id),
        name,
        is_playing,
    })
}

/// The app a file belongs to. Helpers are nested inside their main app.
fn outermost_app(path: &Path) -> Option<&Path> {
    path.ancestors()
        .filter(|p| p.extension() == Some(OsStr::new("app")))
        .last()
}

/// Leaves out agents such as Control Center, which hold audio sessions too.
fn is_user_app(app: &Path) -> bool {
    !app.starts_with("/System/Library") && !app.starts_with("/usr/libexec")
}

fn bundle_id(app: &Path) -> Option<String> {
    let url = CFURL::from_directory_path(app)?;
    let bundle = CFBundle::new(None, Some(&url))?;
    Some(bundle.identifier()?.to_string())
}

fn path_of(pid: i32) -> Option<PathBuf> {
    let mut buffer = [0_u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer is live and its exact size is given.
    let length = unsafe {
        libc::proc_pidpath(
            pid,
            buffer.as_mut_ptr().cast::<c_void>(),
            buffer.len() as u32,
        )
    };
    let path = buffer.get(..usize::try_from(length).ok()?)?;
    (!path.is_empty()).then(|| PathBuf::from(OsStr::from_bytes(path)))
}

/// The process macOS holds responsible for another one, as Activity Monitor
/// and privacy prompts do. The function is undocumented, so it is looked up
/// while running and its absence only costs the grouping of web views.
fn responsible_for(pid: i32) -> Option<i32> {
    type Lookup = unsafe extern "C" fn(i32) -> i32;
    static LOOKUP: OnceLock<Option<Lookup>> = OnceLock::new();
    let lookup = (*LOOKUP.get_or_init(|| {
        // SAFETY: the name is a valid C string.
        let symbol = unsafe {
            libc::dlsym(
                libc::RTLD_DEFAULT,
                c"responsibility_get_pid_responsible_for_pid".as_ptr(),
            )
        };
        // SAFETY: the function has had this signature since macOS 10.14, and a
        // null symbol becomes `None`.
        unsafe { std::mem::transmute::<*mut c_void, Option<Lookup>>(symbol) }
    }))?;
    // SAFETY: it takes and returns a process id and touches no memory of ours.
    let owner = unsafe { lookup(pid) };
    (owner > 0 && owner != pid).then_some(owner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers_belong_to_their_main_app() {
        let helper = "/Applications/Chat.app/Contents/Frameworks/Chat Helper.app/Contents/MacOS/x";
        assert_eq!(
            outermost_app(Path::new(helper)),
            Some(Path::new("/Applications/Chat.app"))
        );
        assert_eq!(outermost_app(Path::new("/usr/bin/afplay")), None);
    }

    #[test]
    fn an_app_plays_when_any_of_its_processes_does() {
        let process = |id: &str, is_playing| AudioApp {
            id: AppId(id.into()),
            name: id.into(),
            is_playing,
        };
        let apps =
            group([process("b", false), process("a", false), process("b", true)].into_iter());
        assert_eq!(apps, [process("a", false), process("b", true)]);
    }

    #[test]
    fn finds_the_path_of_a_running_process() {
        let own = path_of(std::process::id() as i32).unwrap();
        assert_eq!(
            own,
            std::env::current_exe().unwrap().canonicalize().unwrap()
        );
        assert_eq!(path_of(-1), None);
    }

    #[test]
    fn reads_an_apps_identity_from_its_bundle() {
        let finder = Path::new("/System/Library/CoreServices/Finder.app");
        assert_eq!(bundle_id(finder).as_deref(), Some("com.apple.finder"));
        assert!(!is_user_app(finder));
        assert!(is_user_app(Path::new("/System/Applications/Music.app")));
    }
}
