//! Decides which processes to capture and which output to play on. No OS calls,
//! so it is tested anywhere.

use quietbus_core::platform::{AppId, PlatformError};

use crate::app_identity::{belongs_to, parent_of, ProcessFacts};
use crate::cables::Output;

const MAX_DEPTH: usize = 32;

/// One process whose whole tree is captured. The start time tells a reused id
/// apart from the old process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Root {
    pub(crate) pid: u32,
    pub(crate) started: Option<u64>,
}

impl Root {
    /// Fails when the process that has this id now is not the one that was
    /// listed. Listing again helps, so the error is one that is tried again.
    pub(crate) fn check(self, started: Option<u64>, has_ended: bool) -> Result<(), PlatformError> {
        if has_ended || started != self.started {
            return Err(PlatformError::Os("the app's process has just ended".into()));
        }
        Ok(())
    }
}

/// Whether an open capture is still needed. `None` stands for a whole cable.
/// Without start times, a new process with an old id looks like the ended one.
pub(crate) fn is_wanted(wanted: &[Option<Root>], root: Option<Root>, has_ended: bool) -> bool {
    !has_ended && wanted.contains(&root)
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
/// Installing a cable can make it the default. Playing into the mic's cable would
/// send app audio to the call, into an app's cable it would be a loop, and nobody
/// hears any other. So when the default becomes a cable, the bus stays where it is.
pub(crate) fn follow_default(
    default: Output,
    current: Option<Output>,
) -> Result<Output, PlatformError> {
    if default.cable.is_none() {
        return Ok(default);
    }
    current
        .filter(|output| output.cable.is_none())
        .ok_or_else(|| {
            PlatformError::Unsupported(
                "the default output is a virtual cable, so choose another output".into(),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_identity::app_id;
    use quietbus_core::platform::DeviceId;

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

    fn root(pid: u32, started: Option<u64>) -> Root {
        Root { pid, started }
    }

    #[test]
    fn a_reused_id_or_an_ended_process_is_refused() {
        let listed = root(10, Some(5));
        assert!(listed.check(Some(5), false).is_ok());
        for (started, has_ended) in [(Some(6), false), (None, false), (Some(5), true)] {
            let refused = listed.check(started, has_ended);
            assert!(matches!(refused, Err(PlatformError::Os(_))));
        }
        // It refused to tell when it was listed, and still does.
        assert!(root(10, None).check(None, false).is_ok());
        assert!(root(10, None).check(Some(5), false).is_err());
    }

    #[test]
    fn a_capture_is_kept_until_its_process_ends_or_is_replaced() {
        let wanted = [Some(root(10, None)), Some(root(11, Some(5)))];
        assert!(is_wanted(&wanted, Some(root(10, None)), false));
        assert!(!is_wanted(&wanted, Some(root(10, None)), true));
        assert!(is_wanted(&wanted, Some(root(11, Some(5))), false));
        assert!(!is_wanted(&wanted, Some(root(11, Some(4))), false));
        assert!(is_wanted(&[None], None, false));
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
    fn the_default_is_followed_unless_it_is_a_cable() {
        let output = |id: &str, cable: Option<&str>| Output {
            id: DeviceId(id.into()),
            cable: cable.map(str::to_owned),
        };
        let speakers = output("speakers", None);
        let usb = output("usb", None);
        let cable = output("cable", Some("VB-Audio Cable A"));
        let follow = |default: &Output, current: Option<&Output>| {
            follow_default(default.clone(), current.cloned())
        };
        assert_eq!(follow(&speakers, None), Ok(speakers.clone()));
        assert_eq!(follow(&speakers, Some(&usb)), Ok(speakers));
        assert_eq!(follow(&cable, Some(&usb)), Ok(usb));
        assert!(follow(&cable, None).is_err());
        assert!(follow(&cable, Some(&cable)).is_err());
    }

    #[test]
    fn a_protected_app_is_captured_once() {
        // Windows hides the start time and folder of protected processes.
        let hidden = |parent, file: &str| ProcessFacts {
            parent,
            started: None,
            path: file.into(),
        };
        let lookup = |pid| match pid {
            10 => Some(hidden(1, "game.exe")),
            11 => Some(hidden(10, "game.exe")),
            _ => None,
        };
        let found = roots(&[10, 11], lookup, &app_id("game.exe"), 99);
        assert_eq!(found.iter().map(|root| root.pid).collect::<Vec<_>>(), [10]);
    }
}
