//! Decides which app a process belongs to and what to call it.
//!
//! No OS calls here, so the rules are tested on every system.

use std::collections::BTreeMap;

use quietbus_core::platform::{AppId, AudioApp};

/// What the system says about one process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProcessFacts {
    pub(crate) parent: u32,
    /// Start time in the system's own unit. `None` when it cannot be read.
    pub(crate) started: Option<u64>,
    /// Full path of the program, or only its file name when the path is hidden.
    pub(crate) path: String,
}

/// Programs that play sound for the app that started them. Apps whose helpers
/// share the app's own file, like Chrome and Discord, need no entry.
const HELPER_MARKS: [&str; 4] = ["helper", "webview", "subprocess", "webengineprocess"];

/// Programs that start everything else. They never own a helper's sound.
const LAUNCHERS: [&str; 4] = ["explorer", "svchost", "services", "sihost"];

/// File descriptions left over from an engine's template.
const TEMPLATE_NAMES: [&str; 4] = [
    "bootstrappackagedgame",
    "electron",
    "unreal engine",
    "application",
];

const MAX_PARENTS: usize = 8;
const MAX_NAME_CHARS: usize = 80;

/// The process that started this one. Windows reuses process ids, so a parent
/// counts only if it is older than its child. When both hide their start time,
/// the same program is taken as proof instead.
pub(crate) fn parent_of(
    child: &ProcessFacts,
    lookup: impl Fn(u32) -> Option<ProcessFacts>,
) -> Option<ProcessFacts> {
    lookup(child.parent).filter(|parent| match (parent.started, child.started) {
        (Some(parent), Some(child)) => parent <= child,
        (None, None) => parent.path == child.path,
        _ => false,
    })
}

/// Whether a process belongs to an app that [`group`] listed under `app`.
pub(crate) fn belongs_to(
    pid: u32,
    app: &AppId,
    lookup: impl Fn(u32) -> Option<ProcessFacts>,
) -> bool {
    owner(pid, lookup).is_some_and(|top| app_id(&top.path) == *app)
}

/// The process that stands for the whole app: the first one above any helpers.
pub(crate) fn owner(
    pid: u32,
    lookup: impl Fn(u32) -> Option<ProcessFacts>,
) -> Option<ProcessFacts> {
    let mut current = lookup(pid)?;
    for _ in 0..MAX_PARENTS {
        if !is_helper(&current.path) {
            break;
        }
        let Some(parent) = parent_of(&current, &lookup) else {
            break;
        };
        if LAUNCHERS.contains(&stem(&parent.path).to_lowercase().as_str()) {
            break;
        }
        current = parent;
    }
    Some(current)
}

/// An id that survives updates.
///
/// Store apps use their package family name, which is the app user model id
/// without the part after "!". Other apps use the program's path in lower case,
/// without folders that only carry a version, such as Discord's "app-1.0.9175".
/// It is a key to compare, not a path to open.
pub(crate) fn app_id(path: &str) -> AppId {
    let path = path.replace('/', "\\");
    if let Some(family) = package_family(&path) {
        return AppId(family);
    }
    let (folders, file) = path.rsplit_once('\\').unwrap_or(("", &path));
    let kept = folders
        .split('\\')
        .filter(|folder| !is_version(folder))
        .chain([file])
        .collect::<Vec<_>>();
    AppId(kept.join("\\").trim_start_matches('\\').to_lowercase())
}

/// A name for people: the program's own description, or else its file name.
pub(crate) fn readable_name(description: Option<&str>, path: &str) -> String {
    let described = description
        .map(|text| text.replace(char::is_control, " ").trim().to_owned())
        .filter(|text| {
            let lower = text.to_lowercase();
            !lower.is_empty()
                && !lower.ends_with(".exe")
                && !TEMPLATE_NAMES.contains(&lower.as_str())
        });
    let name = described.unwrap_or_else(|| {
        let stem = stem(path);
        ["-Win64-Shipping", "-WinGDK-Shipping"]
            .iter()
            .find_map(|suffix| stem.strip_suffix(suffix))
            .unwrap_or(stem)
            .to_owned()
    });
    name.chars().take(MAX_NAME_CHARS).collect()
}

/// Merges sessions into one entry per app, sorted by name.
///
/// Each session is the path of its owning process and whether it is playing.
/// `own_id` is left out.
pub(crate) fn group(
    sessions: impl IntoIterator<Item = (String, bool)>,
    own_id: Option<&AppId>,
    name_of: impl Fn(&str) -> String,
) -> Vec<AudioApp> {
    let mut by_id: BTreeMap<String, (String, bool)> = BTreeMap::new();
    for (path, is_playing) in sessions {
        let id = app_id(&path);
        if own_id == Some(&id) {
            continue;
        }
        by_id.entry(id.0).or_insert((path, false)).1 |= is_playing;
    }
    let mut apps: Vec<AudioApp> = by_id
        .into_iter()
        .map(|(id, (path, is_playing))| AudioApp {
            id: AppId(id),
            name: name_of(&path),
            is_playing,
        })
        .collect();
    apps.sort_by_cached_key(|app| (app.name.to_lowercase(), app.id.0.clone()));
    apps
}

fn is_helper(path: &str) -> bool {
    let stem = stem(path).to_lowercase();
    HELPER_MARKS.iter().any(|mark| stem.contains(mark))
}

fn stem(path: &str) -> &str {
    let file = path.rsplit(['\\', '/']).next().unwrap_or(path);
    match file.rsplit_once('.') {
        Some((stem, extension)) if extension.eq_ignore_ascii_case("exe") => stem,
        _ => file,
    }
}

/// True for "1.0.9175" and "app-1.0.9175": three or more numbers.
fn is_version(folder: &str) -> bool {
    let numbers = folder.strip_prefix("app-").unwrap_or(folder);
    numbers.split('.').count() >= 3
        && numbers
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

/// Turns "...\WindowsApps\Name_1.2.3.4_x64__publisher\App.exe" into
/// "name_publisher".
fn package_family(path: &str) -> Option<String> {
    let mut folders = path.split('\\');
    folders.find(|folder| folder.eq_ignore_ascii_case("WindowsApps"))?;
    let full_name = folders.next()?;
    // A plain file here is an alias, not a package folder.
    folders.next()?;
    let parts: Vec<&str> = full_name.split('_').collect();
    match parts[..] {
        [name, _version, _architecture, _resource, publisher]
            if !name.is_empty() && !publisher.is_empty() =>
        {
            Some(format!("{name}_{publisher}").to_lowercase())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(parent: u32, started: u64, path: &str) -> ProcessFacts {
        ProcessFacts {
            parent,
            started: Some(started),
            path: path.into(),
        }
    }

    fn owner_path(table: &[(u32, ProcessFacts)], pid: u32) -> Option<String> {
        let lookup = |pid| {
            table
                .iter()
                .find(|(id, _)| *id == pid)
                .map(|(_, facts)| facts.clone())
        };
        owner(pid, lookup).map(|facts| facts.path)
    }

    #[test]
    fn helpers_belong_to_the_app_that_started_them() {
        let table = [
            (1, facts(0, 1, r"C:\Windows\explorer.exe")),
            (10, facts(1, 10, r"C:\Steam\steam.exe")),
            (11, facts(10, 11, r"C:\Steam\bin\cef\steamwebhelper.exe")),
            (12, facts(11, 12, r"C:\Steam\bin\cef\steamwebhelper.exe")),
            (
                20,
                facts(10, 20, r"C:\Steam\steamapps\common\Game\game.exe"),
            ),
            (30, facts(1, 30, r"C:\Edge\msedgewebview2.exe")),
        ];
        assert_eq!(owner_path(&table, 12).unwrap(), r"C:\Steam\steam.exe");
        // A game is its own app although Steam started it.
        assert!(owner_path(&table, 20).unwrap().ends_with("game.exe"));
        // The desktop never becomes an app.
        assert!(owner_path(&table, 30).unwrap().contains("webview2"));
        assert_eq!(owner_path(&table, 99), None);
    }

    #[test]
    fn a_reused_parent_id_is_not_trusted() {
        let mut table = [
            (5, facts(0, 50, r"C:\Other\other.exe")),
            (6, facts(5, 10, r"C:\App\webhelper.exe")),
        ];
        assert!(owner_path(&table, 6).unwrap().ends_with("webhelper.exe"));
        table[0].1.started = None;
        assert!(owner_path(&table, 6).unwrap().ends_with("webhelper.exe"));
        // Two different programs that both hide their start time.
        table[1].1.started = None;
        assert!(owner_path(&table, 6).unwrap().ends_with("webhelper.exe"));
    }

    #[test]
    fn a_parent_loop_ends() {
        let table = [
            (5, facts(6, 1, r"C:\a\helper.exe")),
            (6, facts(5, 1, r"C:\b\helper.exe")),
        ];
        assert!(owner_path(&table, 5).is_some());
    }

    #[test]
    fn ids_survive_updates() {
        let old = app_id(r"C:\Users\me\AppData\Local\Discord\app-1.0.9175\Discord.exe");
        let new = app_id(r"c:\users\me\AppData\Local\Discord\app-1.0.9200\Discord.exe");
        assert_eq!(old, new);
        assert_eq!(old.0, r"c:\users\me\appdata\local\discord\discord.exe");

        let old = app_id(r"C:\Program Files\WindowsApps\Sp.Music_1.2.3.0_x64__zpdn\Sp.exe");
        let new = app_id(r"D:\WindowsApps\Sp.Music_1.3.0.0_x64__zpdn\bin\Helper.exe");
        assert_eq!(old, new);
        assert_eq!(old.0, "sp.music_zpdn");
    }

    #[test]
    fn different_apps_keep_different_ids() {
        assert_ne!(app_id(r"C:\Games\2.0\a.exe"), app_id(r"C:\Games\3.0\a.exe"));
        assert_ne!(app_id(r"C:\Stable\a.exe"), app_id(r"C:\Beta\a.exe"));
        assert_eq!(app_id("Game.exe").0, "game.exe");
        // An alias in the user's WindowsApps folder is not a package.
        let alias = app_id(r"C:\Local\Microsoft\WindowsApps\python.exe");
        assert!(alias.0.ends_with(r"windowsapps\python.exe"));
        let network = app_id(r"\\server\share\a.exe");
        assert_eq!(network.0, r"server\share\a.exe");
    }

    #[test]
    fn names_are_readable() {
        let path = r"C:\Games\Shooter-Win64-Shipping.exe";
        assert_eq!(
            readable_name(Some(" Google Chrome "), path),
            "Google Chrome"
        );
        for unusable in [
            None,
            Some(" "),
            Some("BootstrapPackagedGame"),
            Some("game.exe"),
        ] {
            assert_eq!(readable_name(unusable, path), "Shooter");
        }
        assert_eq!(readable_name(None, "Player.EXE"), "Player");
        assert_eq!(readable_name(Some("a\nb"), path), "a b");
        assert_eq!(
            readable_name(Some(&"é".repeat(200)), path).chars().count(),
            80
        );
    }

    #[test]
    fn sessions_merge_into_one_entry_per_app() {
        let sessions = [
            (r"C:\z\Zoom.exe", false),
            (r"C:\d\app-1.0.1\Discord.exe", false),
            (r"C:\d\app-1.0.2\Discord.exe", true),
            (r"C:\q\quietbus.exe", true),
        ]
        .map(|(path, playing)| (path.to_owned(), playing));
        let own = app_id(r"C:\Q\Quietbus.exe");
        let apps = group(sessions, Some(&own), |path| readable_name(None, path));
        let seen: Vec<_> = apps
            .iter()
            .map(|a| (a.name.as_str(), a.is_playing))
            .collect();
        assert_eq!(seen, [("Discord", true), ("Zoom", false)]);
    }
}
