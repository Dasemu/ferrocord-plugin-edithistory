//! Bounded LRU of the latest known content of messages, with the last few
//! previous versions of the ones that were edited.
//!
//! Pure logic, no host calls. Deletions are never recorded: [`Store::remove`]
//! forgets everything about a message.

use std::collections::{BTreeMap, HashMap};

/// Previous contents kept per message.
pub const MAX_VERSIONS: usize = 3;
/// Messages kept in memory.
pub const MAX_MESSAGES: usize = 2000;
/// Approximate memory kept (content bytes plus a fixed cost per message).
pub const MAX_BYTES: usize = 1024 * 1024;
/// Fixed accounting cost of one entry (map slots, tick, flags).
const OVERHEAD: usize = 48;

/// What is remembered about one message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Latest known content.
    pub content: String,
    /// Previous contents, oldest first, at most [`MAX_VERSIONS`].
    pub versions: Vec<String>,
    /// How many edits were seen in total (can exceed `versions.len()`).
    pub edits: u32,
    /// Sent in a DM / group DM (no guild).
    pub dm: bool,
    /// Sent by the logged-in user.
    pub mine: bool,
}

impl Entry {
    pub(crate) fn cost(&self) -> usize {
        OVERHEAD + self.content.len() + self.versions.iter().map(String::len).sum::<usize>()
    }
}

/// Result of [`Store::observe`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Observed {
    /// First time we see this message.
    New,
    /// Known, same content.
    Same,
    /// Known, the content changed: a version was pushed.
    Edited,
    /// Not known and not allowed to create it.
    Unknown,
}

struct Slot {
    entry: Entry,
    tick: u64,
}

pub struct Store {
    map: HashMap<u64, Slot>,
    /// tick -> id, oldest first.
    order: BTreeMap<u64, u64>,
    tick: u64,
    bytes: usize,
    max_messages: usize,
    max_bytes: usize,
    evicted: Vec<u64>,
}

impl Default for Store {
    fn default() -> Self {
        Self::with_limits(MAX_MESSAGES, MAX_BYTES)
    }
}

impl Store {
    pub fn with_limits(max_messages: usize, max_bytes: usize) -> Self {
        Self {
            map: HashMap::new(),
            order: BTreeMap::new(),
            tick: 0,
            bytes: 0,
            max_messages: max_messages.max(1),
            max_bytes,
            evicted: Vec::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Accounted bytes.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn get(&self, id: u64) -> Option<&Entry> {
        self.map.get(&id).map(|s| &s.entry)
    }

    /// Ids dropped by the bounds since the last call.
    pub fn take_evicted(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.evicted)
    }

    fn next_tick(&mut self) -> u64 {
        self.tick += 1;
        self.tick
    }

    /// Records the content `content` of message `id` (create, history or
    /// update). With `create` false an unknown message is left alone: an
    /// update of a message we never saw says nothing about its past.
    pub fn observe(
        &mut self,
        id: u64,
        content: &str,
        dm: bool,
        mine: bool,
        create: bool,
    ) -> Observed {
        let tick = self.next_tick();
        let result = if let Some(slot) = self.map.get_mut(&id) {
            self.order.remove(&slot.tick);
            slot.tick = tick;
            self.order.insert(tick, id);
            slot.entry.dm = dm;
            slot.entry.mine = mine;
            if slot.entry.content == content {
                Observed::Same
            } else {
                let before = slot.entry.cost();
                let old = std::mem::replace(&mut slot.entry.content, content.to_owned());
                slot.entry.versions.push(old);
                if slot.entry.versions.len() > MAX_VERSIONS {
                    slot.entry.versions.remove(0);
                }
                slot.entry.edits = slot.entry.edits.saturating_add(1);
                self.bytes = self.bytes - before + slot.entry.cost();
                Observed::Edited
            }
        } else if create {
            let entry = Entry {
                content: content.to_owned(),
                versions: Vec::new(),
                edits: 0,
                dm,
                mine,
            };
            self.bytes += entry.cost();
            self.map.insert(id, Slot { entry, tick });
            self.order.insert(tick, id);
            Observed::New
        } else {
            return Observed::Unknown;
        };
        self.enforce();
        result
    }

    /// An edit event: `new` is the content after the edit and `old` the text
    /// before it when the host knew it. The host's `old` wins over our copy
    /// (we may have missed an intermediate edit) and lets a message we never
    /// saw start its history here. Without `old`, an unknown message is left
    /// alone ([`Observed::Unknown`]).
    pub fn observe_edit(
        &mut self,
        id: u64,
        old: Option<&str>,
        new: &str,
        dm: bool,
        mine: bool,
    ) -> Observed {
        match (self.map.contains_key(&id), old) {
            (true, Some(o)) => {
                self.sync_content(id, o);
                self.observe(id, new, dm, mine, false)
            }
            (true, None) => self.observe(id, new, dm, mine, false),
            (false, Some(o)) if o != new => {
                self.observe(id, o, dm, mine, true);
                self.observe(id, new, dm, mine, false)
            }
            (false, _) => Observed::Unknown,
        }
    }

    /// Replaces the latest known content without counting an edit.
    fn sync_content(&mut self, id: u64, content: &str) {
        if let Some(slot) = self.map.get_mut(&id)
            && slot.entry.content != content
        {
            let before = slot.entry.cost();
            slot.entry.content = content.to_owned();
            self.bytes = self.bytes - before + slot.entry.cost();
        }
    }

    /// Re-inserts a persisted entry as the most recent one.
    pub fn restore(&mut self, id: u64, entry: Entry) {
        self.remove(id);
        let tick = self.next_tick();
        self.bytes += entry.cost();
        self.map.insert(id, Slot { entry, tick });
        self.order.insert(tick, id);
        self.enforce();
    }

    /// Forgets everything about a message. True when something was stored.
    pub fn remove(&mut self, id: u64) -> bool {
        match self.map.remove(&id) {
            Some(slot) => {
                self.order.remove(&slot.tick);
                self.bytes -= slot.entry.cost();
                true
            }
            None => false,
        }
    }

    /// Drops every entry for which `keep` is false; returns their ids.
    pub fn retain(&mut self, keep: impl Fn(&Entry) -> bool) -> Vec<u64> {
        let drop: Vec<u64> = self
            .map
            .iter()
            .filter(|(_, s)| !keep(&s.entry))
            .map(|(id, _)| *id)
            .collect();
        for id in &drop {
            self.remove(*id);
        }
        drop
    }

    pub fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
        self.bytes = 0;
        self.evicted.clear();
    }

    /// Entries, least recently used first.
    pub fn iter_oldest_first(&self) -> impl Iterator<Item = (u64, &Entry)> {
        self.order
            .values()
            .filter_map(|id| self.map.get(id).map(|s| (*id, &s.entry)))
    }

    fn enforce(&mut self) {
        while self.map.len() > self.max_messages || self.bytes > self.max_bytes {
            let Some((&tick, &id)) = self.order.iter().next() else {
                break;
            };
            self.order.remove(&tick);
            if let Some(slot) = self.map.remove(&id) {
                self.bytes -= slot.entry.cost();
                self.evicted.push(id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obs(s: &mut Store, id: u64, c: &str) -> Observed {
        s.observe(id, c, false, false, true)
    }

    #[test]
    fn observe_edit_uses_the_hosts_old_content() {
        let mut s = Store::default();
        // Never seen, no old content: nothing known.
        assert_eq!(
            s.observe_edit(1, None, "b", false, false),
            Observed::Unknown
        );
        assert!(s.is_empty());
        // Never seen, old content known: history starts here.
        assert_eq!(
            s.observe_edit(1, Some("a"), "b", false, false),
            Observed::Edited
        );
        let e = s.get(1).unwrap();
        assert_eq!(
            (e.content.as_str(), e.versions.clone(), e.edits),
            ("b", vec!["a".to_owned()], 1)
        );
        // Same text (embed refresh) for an unseen message stores nothing.
        assert_eq!(
            s.observe_edit(2, Some("x"), "x", false, false),
            Observed::Unknown
        );
        assert!(s.get(2).is_none());
        // Our copy missed an edit: the host's old text is the previous version.
        obs(&mut s, 3, "v0");
        assert_eq!(
            s.observe_edit(3, Some("v1"), "v2", false, false),
            Observed::Edited
        );
        assert_eq!(s.get(3).unwrap().versions, ["v1"]);
        // Fallback to our own copy when old is None.
        assert_eq!(
            s.observe_edit(3, None, "v3", false, false),
            Observed::Edited
        );
        assert_eq!(s.get(3).unwrap().versions, ["v1", "v2"]);
        let bytes: usize = [1, 3].iter().map(|i| s.get(*i).unwrap().cost()).sum();
        assert_eq!(s.bytes(), bytes);
    }

    #[test]
    fn tracks_versions_and_keeps_the_last_three() {
        let mut s = Store::default();
        assert_eq!(obs(&mut s, 1, "v0"), Observed::New);
        assert_eq!(obs(&mut s, 1, "v0"), Observed::Same);
        for n in 1..=5 {
            assert_eq!(obs(&mut s, 1, &format!("v{n}")), Observed::Edited);
        }
        let e = s.get(1).unwrap();
        assert_eq!(e.content, "v5");
        assert_eq!(e.versions, ["v2", "v3", "v4"]);
        assert_eq!(e.edits, 5);
    }

    #[test]
    fn unknown_updates_are_not_recorded() {
        let mut s = Store::default();
        assert_eq!(s.observe(9, "x", false, false, false), Observed::Unknown);
        assert!(s.is_empty());
        assert_eq!(s.bytes(), 0);
    }

    #[test]
    fn delete_wipes_everything() {
        let mut s = Store::default();
        obs(&mut s, 1, "a");
        obs(&mut s, 1, "b");
        obs(&mut s, 2, "c");
        assert!(s.remove(1));
        assert!(!s.remove(1));
        assert!(s.get(1).is_none());
        assert_eq!(s.len(), 1);
        assert_eq!(s.bytes(), s.get(2).unwrap().cost());
        assert!(s.iter_oldest_first().all(|(id, _)| id == 2));
        // A later edit event for the deleted message records nothing.
        assert_eq!(s.observe(1, "z", false, false, false), Observed::Unknown);
    }

    #[test]
    fn message_count_is_bounded_and_lru() {
        let mut s = Store::with_limits(3, usize::MAX);
        for id in 1..=3 {
            obs(&mut s, id, "x");
        }
        obs(&mut s, 1, "x"); // touch 1: 2 is now the oldest
        obs(&mut s, 4, "x");
        assert_eq!(s.len(), 3);
        assert!(s.get(2).is_none());
        assert!(s.get(1).is_some() && s.get(3).is_some() && s.get(4).is_some());
        assert_eq!(s.take_evicted(), [2]);
        assert!(s.take_evicted().is_empty());
    }

    #[test]
    fn byte_budget_is_bounded() {
        let mut s = Store::with_limits(usize::MAX, 1000);
        for id in 1..=50 {
            obs(&mut s, id, &"a".repeat(100));
            assert!(s.bytes() <= 1000);
        }
        assert!(s.len() < 50 && s.len() >= 5);
        // The newest survive.
        assert!(s.get(50).is_some());
        assert!(s.get(1).is_none());
        // Versions count toward the budget.
        obs(&mut s, 50, &"b".repeat(100));
        assert!(s.bytes() <= 1000);
    }

    #[test]
    fn accounting_matches_contents() {
        let mut s = Store::default();
        obs(&mut s, 1, "abc");
        obs(&mut s, 1, "abcdef");
        obs(&mut s, 2, "q");
        let total: usize = s.iter_oldest_first().map(|(_, e)| e.cost()).sum();
        assert_eq!(s.bytes(), total);
        s.restore(
            1,
            Entry {
                content: "r".into(),
                versions: vec![],
                edits: 0,
                dm: true,
                mine: false,
            },
        );
        let total: usize = s.iter_oldest_first().map(|(_, e)| e.cost()).sum();
        assert_eq!(s.bytes(), total);
        s.clear();
        assert_eq!(s.bytes(), 0);
    }

    #[test]
    fn retain_drops_matching_entries() {
        let mut s = Store::default();
        s.observe(1, "a", true, false, true);
        s.observe(2, "b", false, false, true);
        let dropped = s.retain(|e| !e.dm);
        assert_eq!(dropped, [1]);
        assert!(s.get(1).is_none() && s.get(2).is_some());
    }
}
