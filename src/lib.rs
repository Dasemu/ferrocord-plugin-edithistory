//! EditHistory: shows what a message said before it was edited.
//!
//! Deliberately limited: it remembers the latest content of messages it has
//! seen only to be able to show the previous text when an edit arrives, and it
//! NEVER records deletions (a delete event wipes everything stored for that
//! message). See the README.

pub mod persist;
pub mod settings;
pub mod store;
pub mod text;

use ferrocord_plugin_sdk::prelude::*;

use settings::Settings;
use store::{Observed, Store};

/// Most decorations cleared by `/edithistory clear` (host calls per hook: 256).
const CLEAR_DECORATION_BUDGET: usize = 200;

#[derive(Default)]
pub struct EditHistory {
    store: Store,
    settings: Settings,
    /// Bit per shard that changed since the last flush.
    dirty: u32,
}

impl EditHistory {
    fn mark(&mut self, id: u64) {
        self.dirty |= 1 << persist::shard_of(id);
    }

    fn mark_evicted(&mut self) {
        for id in self.store.take_evicted() {
            self.mark(id);
        }
    }

    fn decorate(&self, id: u64) {
        if let Some(e) = self.store.get(id) {
            let _ = host::decorate(id, text::decorations(e));
        }
    }

    /// A message from `message_create` or `history`.
    fn see(&mut self, m: &MessageInfo, from_history: bool) {
        let dm = m.guild_id.is_none();
        if !self.settings.allows(dm, m.mine) {
            return;
        }
        let r = self.store.observe(m.id, &m.content, dm, m.mine, true);
        if r != Observed::Same {
            self.mark(m.id);
        }
        self.mark_evicted();
        let edited = self.store.get(m.id).is_some_and(|e| e.edits > 0);
        if r == Observed::Edited || (from_history && edited) {
            self.decorate(m.id);
        }
    }

    fn updated(&mut self, id: u64, content: &str) {
        let Some((dm, mine)) = self.store.get(id).map(|e| (e.dm, e.mine)) else {
            return; // never seen: nothing known about its past
        };
        if !self.settings.allows(dm, mine) {
            self.store.remove(id);
            self.mark(id);
            return;
        }
        if self.store.observe(id, content, dm, mine, false) == Observed::Edited {
            self.mark(id);
            self.mark_evicted();
            self.decorate(id);
        }
    }

    /// A deletion is never recorded: everything about the message goes.
    fn deleted(&mut self, id: u64) {
        let had_edits = self.store.get(id).is_some_and(|e| e.edits > 0);
        if self.store.remove(id) {
            self.mark(id);
            if had_edits {
                let _ = host::decorate(id, Vec::new());
            }
        }
    }

    fn flush(&mut self) {
        if self.dirty == 0 {
            return;
        }
        let dirty = std::mem::take(&mut self.dirty);
        if !self.settings.remember {
            return;
        }
        for shard in 0..persist::SHARDS {
            if dirty & (1 << shard) == 0 {
                continue;
            }
            let bytes = persist::encode_shard(&self.store, shard, persist::SHARD_CAP);
            let empty = bytes.len() <= 1; // an empty MessagePack array
            let _ = if empty {
                host::kv_delete(&persist::key(shard))
            } else {
                host::kv_set(&persist::key(shard), &bytes)
            };
        }
    }

    fn wipe_persisted() {
        for shard in 0..persist::SHARDS {
            let _ = host::kv_delete(&persist::key(shard));
        }
    }

    fn clear(&mut self) {
        let ids: Vec<u64> = self
            .store
            .iter_oldest_first()
            .filter(|(_, e)| e.edits > 0)
            .map(|(id, _)| id)
            .take(CLEAR_DECORATION_BUDGET)
            .collect();
        for id in ids {
            let _ = host::decorate(id, Vec::new());
        }
        self.store.clear();
        self.dirty = 0;
        Self::wipe_persisted();
        let _ = host::toast("EditHistory: everything was forgotten");
    }
}

impl Plugin for EditHistory {
    fn load(&mut self, info: LoadInfo) {
        self.settings = Settings::from_map(&info.settings);
        if self.settings.remember {
            let shards: Vec<Vec<u8>> = (0..persist::SHARDS)
                .filter_map(|s| host::kv_get(&persist::key(s)).ok().flatten())
                .collect();
            persist::load_into(&mut self.store, &shards);
        }
    }

    fn unload(&mut self) {
        self.flush();
    }

    fn on_event(&mut self, event: Event) {
        match event {
            Event::MessageCreate { message } => self.see(&message, false),
            Event::History { messages, .. } => {
                for m in &messages {
                    self.see(m, true);
                }
            }
            Event::MessageUpdate {
                id,
                content: Some(c),
                ..
            } => self.updated(id, &c),
            Event::MessageDelete { id, .. } => self.deleted(id),
            _ => {}
        }
        self.flush();
    }

    fn setting_changed(&mut self, key: String, value: SettingValue) {
        let was = self.settings;
        self.settings.set(&key, &value);
        if self.settings.remember != was.remember {
            if self.settings.remember {
                self.dirty = (1 << persist::SHARDS) - 1;
            } else {
                Self::wipe_persisted();
                self.dirty = 0;
            }
        }
        if self.settings.scope != was.scope || self.settings.ignore_own != was.ignore_own {
            let s = self.settings;
            for id in self.store.retain(|e| s.allows(e.dm, e.mine)) {
                self.mark(id);
            }
        }
        self.flush();
    }

    fn command(&mut self, input: CommandInput) {
        if input.name != "edithistory" {
            return;
        }
        match input.args.trim() {
            "clear" => self.clear(),
            _ => {
                let _ = host::toast("Usage: /edithistory clear");
            }
        }
    }
}

register_plugin!(EditHistory);

#[cfg(test)]
mod tests {
    use super::*;
    use ferrocord_plugin_sdk::abi::{
        DecorateReq, DecorationKind, KvSetReq, SettingValue, decode, op,
    };
    use ferrocord_plugin_sdk::host::testing::take_calls;

    fn msg(id: u64, content: &str, guild: Option<u64>, mine: bool) -> MessageInfo {
        MessageInfo {
            id,
            channel_id: 5,
            guild_id: guild,
            author_id: 7,
            author_name: "a".into(),
            content: content.into(),
            timestamp_ms: 1,
            mine,
        }
    }

    fn plugin(remember: bool) -> EditHistory {
        let mut p = EditHistory::default();
        p.settings.remember = remember;
        p
    }

    fn create(p: &mut EditHistory, m: MessageInfo) {
        p.on_event(Event::MessageCreate { message: m });
    }

    fn update(p: &mut EditHistory, id: u64, c: &str) {
        p.on_event(Event::MessageUpdate {
            id,
            channel_id: 5,
            content: Some(c.into()),
        });
    }

    fn decorations(calls: &[(i32, Vec<u8>)]) -> Vec<DecorateReq> {
        calls
            .iter()
            .filter(|(o, _)| *o == op::DECORATE)
            .map(|(_, b)| decode(b).unwrap())
            .collect()
    }

    #[test]
    fn edit_shows_before_line_and_badge() {
        take_calls();
        let mut p = plugin(false);
        create(&mut p, msg(1, "hello", Some(9), false));
        assert!(decorations(&take_calls()).is_empty());
        update(&mut p, 1, "hello world");
        let d = decorations(&take_calls());
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].message_id, 1);
        assert_eq!(d[0].decorations[0].kind, DecorationKind::Line);
        assert_eq!(d[0].decorations[0].text, "Before: hello");
        assert_eq!(d[0].decorations[1].text, "edited");
        assert_eq!(d[0].decorations[1].tooltip.as_deref(), Some("hello"));
        update(&mut p, 1, "third");
        let d = decorations(&take_calls());
        assert_eq!(d[0].decorations[0].text, "Before: hello world");
        assert_eq!(d[0].decorations[1].text, "edited 2×");
        // Same content again (an embed refresh) decorates nothing.
        update(&mut p, 1, "third");
        assert!(decorations(&take_calls()).is_empty());
    }

    #[test]
    fn delete_wipes_and_clears_decorations_without_recording() {
        take_calls();
        let mut p = plugin(true);
        create(&mut p, msg(16, "a", None, false));
        update(&mut p, 16, "b");
        take_calls();
        p.on_event(Event::MessageDelete {
            id: 16,
            channel_id: 5,
        });
        assert!(p.store.get(16).is_none());
        let calls = take_calls();
        let d = decorations(&calls);
        assert_eq!(d.len(), 1);
        assert!(d[0].decorations.is_empty());
        // The persisted shard no longer holds the message (shard 0 -> deleted key).
        assert!(calls.iter().any(|(o, _)| *o == op::KV_DELETE));
        // A late edit event for it records nothing.
        update(&mut p, 16, "c");
        assert!(p.store.get(16).is_none());
        assert!(decorations(&take_calls()).is_empty());
    }

    #[test]
    fn memory_only_by_default_writes_nothing() {
        take_calls();
        let mut p = plugin(false);
        create(&mut p, msg(1, "a", None, false));
        update(&mut p, 1, "b");
        p.unload();
        assert!(
            take_calls()
                .iter()
                .all(|(o, _)| *o != op::KV_SET && *o != op::KV_DELETE)
        );
    }

    #[test]
    fn remember_persists_and_reloads() {
        take_calls();
        let mut p = plugin(true);
        create(&mut p, msg(2, "first", None, false));
        update(&mut p, 2, "second");
        let sets: Vec<KvSetReq> = take_calls()
            .iter()
            .filter(|(o, _)| *o == op::KV_SET)
            .map(|(_, b)| decode(b).unwrap())
            .collect();
        assert!(!sets.is_empty());
        let mut q = EditHistory::default();
        let mut persisted = Vec::new();
        for s in &sets {
            persisted.push(s.value.clone());
        }
        persist::load_into(&mut q.store, &persisted);
        assert_eq!(q.store.get(2).unwrap().versions, ["first"]);
    }

    #[test]
    fn filters_apply_to_events() {
        take_calls();
        let mut p = plugin(false);
        p.settings.scope = settings::Scope::DmsOnly;
        create(&mut p, msg(1, "x", Some(3), false)); // server: skipped
        create(&mut p, msg(2, "x", None, true)); // own: skipped
        create(&mut p, msg(3, "x", None, false));
        assert!(p.store.get(1).is_none() && p.store.get(2).is_none());
        assert!(p.store.get(3).is_some());
        // Switching scope purges what no longer qualifies.
        p.setting_changed("scope".into(), SettingValue::Str("servers only".into()));
        assert!(p.store.is_empty());
    }

    #[test]
    fn history_decorates_known_edits_and_unknown_updates_are_ignored() {
        take_calls();
        let mut p = plugin(false);
        update(&mut p, 1, "ghost"); // never seen
        assert!(p.store.is_empty());
        create(&mut p, msg(1, "a", None, false));
        update(&mut p, 1, "b");
        take_calls();
        p.on_event(Event::History {
            channel_id: 5,
            messages: vec![msg(1, "b", None, false), msg(2, "plain", None, false)],
        });
        let d = decorations(&take_calls());
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].message_id, 1);
    }

    #[test]
    fn clear_command_wipes_everything() {
        take_calls();
        let mut p = plugin(true);
        create(&mut p, msg(1, "a", None, false));
        update(&mut p, 1, "b");
        take_calls();
        p.command(CommandInput {
            name: "edithistory".into(),
            args: " clear ".into(),
            channel_id: 5,
            guild_id: None,
        });
        assert!(p.store.is_empty());
        let calls = take_calls();
        assert_eq!(
            calls.iter().filter(|(o, _)| *o == op::KV_DELETE).count(),
            persist::SHARDS as usize
        );
        assert!(calls.iter().any(|(o, _)| *o == op::TOAST));
        p.command(CommandInput {
            name: "edithistory".into(),
            args: "bogus".into(),
            channel_id: 5,
            guild_id: None,
        });
        assert!(take_calls().iter().any(|(o, _)| *o == op::TOAST));
    }

    #[test]
    fn turning_remember_off_erases_the_persisted_copy() {
        take_calls();
        let mut p = plugin(true);
        p.setting_changed("remember".into(), SettingValue::Bool(false));
        let calls = take_calls();
        assert_eq!(
            calls.iter().filter(|(o, _)| *o == op::KV_DELETE).count(),
            persist::SHARDS as usize
        );
        assert!(!p.settings.remember);
    }
}
