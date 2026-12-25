//! Lists apps that have an audio session.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};

use quietbus_core::platform::{AppId, AudioApp, PlatformError};
use windows::Win32::Media::Audio::eRender;

use crate::app_identity::{app_id, group, owner, readable_name};
use crate::com::on_mta;
use crate::processes::{file_description, ProcessTable};
use crate::strip_health::says_it_plays;
use crate::{devices, sessions, watch};

/// Names by program path, because finding one reads the program's file.
static NAMES: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Mutex::default);

pub(crate) fn list() -> Result<Vec<AudioApp>, PlatformError> {
    find().map(|(apps, _)| apps)
}

/// Whether Windows lists the app as playing. `None` when it could not tell.
pub(crate) fn is_playing(app: &AppId) -> Option<bool> {
    let (apps, is_complete) = find().ok()?;
    says_it_plays(&apps, app, is_complete)
}

/// The apps, and whether every device could be asked for them.
fn find() -> Result<(Vec<AudioApp>, bool), PlatformError> {
    watch::start();
    on_mta(|| {
        let mut playing = Vec::new();
        let mut is_complete = true;
        for device in devices::active(&devices::enumerator()?, eRender)? {
            // It may have been unplugged during this loop. List the others.
            let found = sessions::manager(&device).and_then(|manager| sessions::all(&manager));
            is_complete &= found.is_ok();
            playing.extend(
                found
                    .unwrap_or_default()
                    .iter()
                    .filter_map(sessions::process),
            );
        }
        // Windows may leave new sessions out of the lists above.
        playing.extend(watch::announced().iter().filter_map(sessions::process));

        let processes = ProcessTable::snapshot()?;
        let own_pid = std::process::id();
        let own_id = processes.facts(own_pid).map(|own| app_id(&own.path));
        let owned = playing
            .into_iter()
            .filter(|(pid, _)| *pid != own_pid)
            .filter_map(|(pid, is_playing)| {
                Some((owner(pid, |pid| processes.facts(pid))?.path, is_playing))
            });
        Ok((group(owned, own_id.as_ref(), name_of), is_complete))
    })
}

fn name_of(path: &str) -> String {
    let mut names = NAMES.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(name) = names.get(path) {
        return name.clone();
    }
    let name = readable_name(file_description(path).as_deref(), path);
    names.insert(path.to_owned(), name.clone());
    name
}
