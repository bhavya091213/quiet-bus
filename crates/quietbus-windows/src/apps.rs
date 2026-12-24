//! Lists apps that have an audio session.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};

use quietbus_core::platform::{AudioApp, PlatformError};
use windows::Win32::Media::Audio::eRender;

use crate::app_identity::{app_id, group, owner, readable_name};
use crate::com::on_mta;
use crate::processes::{file_description, ProcessTable};
use crate::{devices, sessions, watch};

/// Names by program path, because finding one reads the program's file.
static NAMES: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Mutex::default);

pub(crate) fn list() -> Result<Vec<AudioApp>, PlatformError> {
    watch::start();
    on_mta(|| {
        let mut playing = Vec::new();
        for device in devices::active(&devices::enumerator()?, eRender)? {
            // A device unplugged during this loop has no sessions left to list.
            let found = sessions::manager(&device).and_then(|manager| sessions::all(&manager));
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
        Ok(group(owned, own_id.as_ref(), name_of))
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
