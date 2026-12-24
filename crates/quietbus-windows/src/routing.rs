//! Decides which processes to capture and which output to play on. No OS calls,
//! so it is tested anywhere.

use quietbus_core::platform::{AppId, PlatformError};

use crate::app_identity::{belongs_to, parent_of, ProcessFacts};

const MAX_DEPTH: usize = 32;

/// One process whose whole tree is captured. The start time tells a reused id
/// apart from the old process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Root {
    pub(crate) pid: u32,
    pub(crate) started: Option<u64>,
}

/// The topmost processes of an app. Their trees cover all of its processes, and
/// no tree lies inside another, or its sound would be captured twice.
///
/// A tree that holds Quietbus itself is left out, because it would feed the
/// output back into the mix.
pub(crate) fn roots(
    pids: &[u32],
    lookup: impl Fn(u32) -> Option<ProcessFacts>,
    app: &AppId,
    own_pid: u32,
) -> Vec<Root> {
    let belongs = |pid| belongs_to(pid, app, &lookup);
    let own_line = ancestors(own_pid, &lookup);
    let mut found: Vec<Root> = pids
        .iter()
        .copied()
        .filter(|pid| *pid != own_pid && !own_line.contains(pid) && belongs(*pid))
        .filter(|pid| {
            let above = ancestors(*pid, &lookup);
            !above
                .into_iter()
                .any(|parent| !own_line.contains(&parent) && belongs(parent))
        })
        .filter_map(|pid| {
            let started = lookup(pid)?.started;
            Some(Root { pid, started })
        })
        .collect();
    found.sort_by_key(|root| root.pid);
    found
}

/// The processes above this one, nearest first.
fn ancestors(pid: u32, lookup: &impl Fn(u32) -> Option<ProcessFacts>) -> Vec<u32> {
    let mut line = Vec::new();
    let mut current = lookup(pid);
    while let Some(child) = current.take().filter(|_| line.len() < MAX_DEPTH) {
        let parent = parent_of(&child, lookup);
        if parent.is_some() && child.parent != pid && !line.contains(&child.parent) {
            line.push(child.parent);
            current = parent;
        }
    }
    line
}

/// The device to play on when following the system's default.
///
/// Playing into a cable that feeds the mix would be a loop, and playing into the
/// mic's cable would send app audio to the call. So when the default becomes one
/// of them, the bus stays where it is.
pub(crate) fn follow_default(
    default: String,
    current: Option<&str>,
    is_cable_in_use: impl Fn(&str) -> bool,
) -> Result<String, PlatformError> {
    if !is_cable_in_use(&default) {
        return Ok(default);
    }
    current
        .filter(|id| !is_cable_in_use(id))
        .map(str::to_owned)
        .ok_or_else(|| {
            PlatformError::Unsupported(
                "the default output is a virtual cable that Quietbus uses".into(),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_identity::app_id;

    const CHAT: &str = "C:\\Chat\\chat.exe";

    fn find(app: &str, table: &[(u32, u32, u64, &str)], own_pid: u32) -> Vec<u32> {
        let pids: Vec<u32> = table.iter().map(|row| row.0).collect();
        let lookup = |pid| {
            let row = table.iter().find(|row| row.0 == pid)?;
            Some(ProcessFacts {
                parent: row.1,
                started: Some(row.2),
                path: row.3.into(),
            })
        };
        roots(&pids, lookup, &app_id(app), own_pid)
            .iter()
            .map(|root| root.pid)
            .collect()
    }

    #[test]
    fn helpers_are_covered_by_the_main_process() {
        let table = [
            (1, 0, 1, "C:\\Windows\\explorer.exe"),
            (10, 1, 5, CHAT),
            (11, 10, 6, CHAT),
            (12, 11, 7, "C:\\Chat\\chat-helper.exe"),
            (20, 1, 5, "C:\\Game\\game.exe"),
        ];
        assert_eq!(find(CHAT, &table, 99), [10]);
    }

    #[test]
    fn separate_and_orphaned_processes_each_count() {
        // 11's parent id now belongs to a younger, unrelated process.
        let table = [
            (10, 0, 50, "C:\\Game\\game.exe"),
            (11, 10, 6, CHAT),
            (30, 0, 9, CHAT),
        ];
        assert_eq!(find(CHAT, &table, 99), [11, 30]);
    }

    #[test]
    fn an_app_that_started_quietbus_is_not_captured_with_it() {
        let table = [
            (10, 0, 1, CHAT),
            (11, 10, 2, "C:\\Quietbus\\quietbus.exe"),
            (12, 10, 3, CHAT),
        ];
        assert_eq!(find(CHAT, &table, 11), [12]);
    }

    #[test]
    fn parents_in_a_circle_end() {
        let table = [(10, 11, 1, CHAT), (11, 10, 1, "C:\\Game\\game.exe")];
        assert_eq!(find(CHAT, &table, 99), [10]);
    }

    #[test]
    fn the_default_is_followed_unless_it_is_a_source() {
        let is_source = |id: &str| id == "cable";
        let follow = |default: &str, current| follow_default(default.into(), current, is_source);
        assert_eq!(follow("speakers", Some("usb")), Ok("speakers".into()));
        assert_eq!(follow("cable", Some("usb")), Ok("usb".into()));
        assert!(follow("cable", None).is_err());
        assert!(follow("cable", Some("cable")).is_err());
    }
}
