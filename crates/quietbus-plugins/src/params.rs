//! Setting changes for the audio thread. Only the newest value of each setting
//! is kept, so nothing can overflow and nobody waits.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::OnceLock;

#[derive(Debug)]
struct Setting {
    id: u32,
    value: AtomicU64,
    /// Counts edits. The value is stored first, so whoever reads this number
    /// sees that edit's value or a newer one.
    edits: AtomicU64,
    /// The last edit the plugin has taken over.
    delivered: AtomicU64,
}

impl Setting {
    fn waiting(&self) -> Option<(f64, u64)> {
        let edit = self.edits.load(Acquire);
        let waits = edit > self.delivered.load(Acquire);
        waits.then(|| (f64::from_bits(self.value.load(Acquire)), edit))
    }
}

/// Settings that became known together, sorted by id.
#[derive(Debug, Default)]
struct Group {
    settings: Box<[Setting]>,
    next: OnceLock<Box<Group>>,
}

/// Grows when a plugin gains settings. Nothing is ever moved or removed, so
/// other threads can keep using it meanwhile.
#[derive(Debug, Default)]
pub(crate) struct ParamTable {
    first: Group,
    any: AtomicBool,
}

impl ParamTable {
    fn groups(&self) -> impl Iterator<Item = &Group> {
        std::iter::successors(Some(&self.first), |g| g.next.get().map(|next| &**next))
    }

    fn settings(&self) -> impl Iterator<Item = &Setting> {
        self.groups().flat_map(|g| g.settings.iter())
    }

    fn find(&self, id: u32) -> Option<&Setting> {
        self.groups().find_map(|g| {
            let index = g.settings.binary_search_by_key(&id, |s| s.id).ok()?;
            g.settings.get(index)
        })
    }

    /// Adds the ids that are not known yet. UI thread only.
    pub(crate) fn learn(&self, ids: impl Iterator<Item = u32>) {
        let mut new: Vec<u32> = ids.filter(|id| self.find(*id).is_none()).collect();
        if new.is_empty() {
            return;
        }
        new.sort_unstable();
        new.dedup();
        let setting = |id| Setting {
            id,
            value: AtomicU64::new(0),
            edits: AtomicU64::new(0),
            delivered: AtomicU64::new(0),
        };
        let mut group = Box::new(Group {
            settings: new.into_iter().map(setting).collect(),
            next: OnceLock::new(),
        });
        for place in self.groups() {
            match place.next.set(group) {
                Ok(()) => return,
                Err(back) => group = back,
            }
        }
    }

    /// Any thread. False for an unknown id.
    pub(crate) fn set(&self, id: u32, value: f64) -> bool {
        let Some(setting) = self.find(id) else {
            return false;
        };
        setting.value.store(value.to_bits(), Release);
        setting.edits.fetch_add(1, AcqRel);
        self.any.store(true, Release);
        true
    }

    /// Offers waiting changes, as id, value and edit number, until `take`
    /// returns false. They keep waiting until [`ParamTable::confirm`]; if the
    /// plugin did not take them, call [`ParamTable::retry`].
    pub(crate) fn collect(&self, mut take: impl FnMut(u32, f64, u64) -> bool) {
        if !self.any.swap(false, AcqRel) {
            return;
        }
        for setting in self.settings() {
            if let Some((value, edit)) = setting.waiting() {
                if !take(setting.id, value, edit) {
                    self.retry();
                    return;
                }
            }
        }
    }

    /// The plugin has this edit now. A newer one keeps waiting.
    pub(crate) fn confirm(&self, id: u32, edit: u64) {
        if let Some(setting) = self.find(id) {
            setting.delivered.fetch_max(edit, AcqRel);
        }
    }

    /// Makes the next `collect` offer everything again that still waits.
    pub(crate) fn retry(&self) {
        self.any.store(true, Release);
    }

    /// Forgets all changes made so far.
    pub(crate) fn discard(&self) {
        for setting in self.settings() {
            let edit = setting.edits.load(Acquire);
            setting.delivered.fetch_max(edit, AcqRel);
        }
    }

    /// Changes the plugin's audio half may not know yet, including those in a
    /// block that is still being processed.
    pub(crate) fn pending(&self) -> Vec<(u32, f64)> {
        self.settings()
            .filter_map(|s| s.waiting().map(|(value, _)| (s.id, value)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::ParamTable;

    fn collected(table: &ParamTable) -> Vec<(u32, f64, u64)> {
        let mut all = Vec::new();
        table.collect(|id, value, edit| {
            all.push((id, value, edit));
            true
        });
        all
    }

    #[test]
    fn a_change_waits_until_it_is_confirmed() {
        let table = ParamTable::default();
        table.learn([7, 3].into_iter());
        assert!(table.set(7, 0.5));
        assert_eq!(collected(&table), [(7, 0.5, 1)]);
        assert_eq!(table.pending(), [(7, 0.5)]);
        table.retry();
        assert_eq!(collected(&table), [(7, 0.5, 1)]);
        table.confirm(7, 1);
        table.retry();
        assert!(collected(&table).is_empty());
        assert!(table.pending().is_empty());
    }

    #[test]
    fn confirming_an_old_edit_keeps_a_newer_one() {
        let table = ParamTable::default();
        table.learn([1].into_iter());
        table.set(1, 0.2);
        let old = collected(&table);
        table.set(1, 0.9);
        table.confirm(1, old[0].2);
        assert_eq!(table.pending(), [(1, 0.9)]);
        assert_eq!(collected(&table), [(1, 0.9, 2)]);
    }

    #[test]
    fn a_discarded_edit_does_not_come_back_with_a_late_block() {
        let table = ParamTable::default();
        table.learn([1].into_iter());
        table.set(1, 0.2);
        let old = collected(&table);
        table.set(1, 0.9);
        table.discard();
        table.confirm(1, old[0].2);
        table.retry();
        assert!(collected(&table).is_empty());
    }

    #[test]
    fn learning_more_ids_keeps_waiting_changes() {
        let table = ParamTable::default();
        assert!(!table.set(1, 0.5));
        table.learn([5, 1, 5].into_iter());
        assert!(table.set(5, 0.5));
        table.learn([5, 2, 1].into_iter());
        table.learn([9, 2].into_iter());
        assert!(table.set(9, 0.1) && table.set(2, 0.2));
        assert_eq!(table.pending(), [(5, 0.5), (2, 0.2), (9, 0.1)]);
        assert_eq!(table.settings().count(), 4);
    }

    #[test]
    fn what_does_not_fit_follows_later() {
        let table = ParamTable::default();
        table.learn(0..3);
        (0..3).for_each(|id| assert!(table.set(id, 0.5)));
        table.collect(|id, _, edit| {
            if id < 2 {
                table.confirm(id, edit);
            }
            id < 2
        });
        assert_eq!(collected(&table), [(2, 0.5, 1)]);
    }
}
