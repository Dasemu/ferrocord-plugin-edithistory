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
use text::Lang;

/// Most decorations re-issued when "Remember across restarts" changes
/// (host calls per hook: 256).
const REDECORATE_BUDGET: usize = 200;

#[derive(Default)]
pub struct EditHistory {
    store: Store,
    settings: Settings,
    lang: Lang,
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
            let d = text::decorations(e, self.lang);
            // Persisted decorations hold message text on disk, so they follow
            // the same opt-in as the remembered messages.
            let _ = if self.settings.remember {
                host::decorate_persistent(id, d)
            } else {
                host::decorate(id, d)
            };
        }
    }

    /// Re-issues the decorations of the edited messages we hold (the
    /// persistence of the stored copy changed).
    fn redecorate(&self) {
        let ids: Vec<u64> = self
            .store
            .iter_oldest_first()
            .filter(|(_, e)| e.edits > 0)
            .map(|(id, _)| id)
            .take(REDECORATE_BUDGET)
            .collect();
        for id in ids {
            self.decorate(id);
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

    /// A `message_update` with new text. `old` (the text before the edit),
    /// `guild_id` and `mine` come from the app's copy of the message, absent
    /// when it was not loaded; the own cache is the fallback.
    fn updated(
        &mut self,
        id: u64,
        content: &str,
        old: Option<&str>,
        guild_id: Option<u64>,
        mine: bool,
    ) {
        let (dm, mine) = match self.store.get(id) {
            Some(e) => (e.dm, e.mine),
            // Only a message the app had loaded carries `old_content`, and
            // then `guild_id` / `mine` are meaningful.
            None if old.is_some() => (guild_id.is_none(), mine),
            None => return, // never seen: nothing known about its past
        };
        if !self.settings.allows(dm, mine) {
            if self.store.remove(id) {
                self.mark(id);
                let _ = host::decorate(id, Vec::new());
            }
            return;
        }
        if self.store.observe_edit(id, old, content, dm, mine) == Observed::Edited {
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
                return;
            }
        }
        // A copy we no longer hold (evicted, or from an earlier run) may still
        // be persisted by the host: replace it with nothing.
        if self.settings.remember {
            let _ = host::decorate(id, Vec::new());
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
        let _ = host::clear_decorations();
        self.store.clear();
        self.dirty = 0;
        Self::wipe_persisted();
        let _ = host::toast(self.lang.cleared());
    }
}

impl Plugin for EditHistory {
    fn load(&mut self, info: LoadInfo) {
        self.settings = Settings::from_map(&info.settings);
        self.lang = Lang::parse(&info.locale);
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
                old_content,
                guild_id,
                mine,
                ..
            } => self.updated(id, &c, old_content.as_deref(), guild_id, mine),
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
                // Drops the persisted decorations (and the shown ones).
                let _ = host::clear_decorations();
            }
            self.redecorate();
        }
        if self.settings.scope != was.scope || self.settings.ignore_own != was.ignore_own {
            let s = self.settings;
            let had_edits: Vec<u64> = self
                .store
                .iter_oldest_first()
                .filter(|(_, e)| e.edits > 0 && !s.allows(e.dm, e.mine))
                .map(|(id, _)| id)
                .take(REDECORATE_BUDGET)
                .collect();
            for id in self.store.retain(|e| s.allows(e.dm, e.mine)) {
                self.mark(id);
            }
            for id in had_edits {
                let _ = host::decorate(id, Vec::new());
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
                let _ = host::toast(self.lang.usage());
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
            old_content: None,
            author_id: None,
            author_name: None,
            guild_id: None,
            mine: false,
        });
    }

    fn update_with_old(p: &mut EditHistory, id: u64, old: Option<&str>, c: &str, mine: bool) {
        p.on_event(Event::MessageUpdate {
            id,
            channel_id: 5,
            content: Some(c.into()),
            old_content: old.map(Into::into),
            author_id: Some(7),
            author_name: Some("a".into()),
            guild_id: Some(9),
            mine,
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

    #[test]
    fn old_content_captures_edits_of_unseen_messages() {
        take_calls();
        let mut p = plugin(false);
        update_with_old(&mut p, 40, Some("was"), "is", false);
        let d = decorations(&take_calls());
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].decorations[0].text, "Before: was");
        assert_eq!(p.store.get(40).unwrap().versions, ["was"]);
        // Without old_content an unseen message is still ignored.
        update_with_old(&mut p, 41, None, "x", false);
        assert!(p.store.get(41).is_none());
        // Own edits follow the "ignore my own messages" setting (default on)...
        update_with_old(&mut p, 42, Some("a"), "b", true);
        assert!(p.store.get(42).is_none());
        assert!(decorations(&take_calls()).is_empty());
        // ...and are captured when it is off.
        p.setting_changed("ignore_own".into(), SettingValue::Bool(false));
        update_with_old(&mut p, 42, Some("a"), "b", true);
        assert_eq!(p.store.get(42).unwrap().versions, ["a"]);
    }

    #[test]
    fn decorations_persist_only_with_remember() {
        take_calls();
        let mut p = plugin(false);
        create(&mut p, msg(1, "a", None, false));
        update(&mut p, 1, "b");
        assert!(!decorations(&take_calls())[0].persist);
        // Turning remember on persists what is shown.
        p.setting_changed("remember".into(), SettingValue::Bool(true));
        let d = decorations(&take_calls());
        assert_eq!(d.len(), 1);
        assert!(d[0].persist);
        update(&mut p, 1, "c");
        assert!(decorations(&take_calls())[0].persist);
        // Turning it off clears the persisted copy and shows them memory-only.
        p.setting_changed("remember".into(), SettingValue::Bool(false));
        let calls = take_calls();
        assert!(calls.iter().any(|(o, _)| *o == op::CLEAR_DECORATIONS));
        let d = decorations(&calls);
        assert_eq!(d.len(), 1);
        assert!(!d[0].persist);
    }

    #[test]
    fn clear_command_clears_decorations_and_speaks_spanish() {
        take_calls();
        let mut p = plugin(true);
        p.load(LoadInfo {
            api_version: 1,
            plugin_id: "edithistory".into(),
            settings: Default::default(),
            locale: "es".into(),
            self_user_id: None,
        });
        create(&mut p, msg(1, "a", None, false));
        update(&mut p, 1, "b");
        let d = decorations(&take_calls());
        assert_eq!(d[0].decorations[0].text, "Antes: a");
        p.settings.remember = true;
        p.command(CommandInput {
            name: "edithistory".into(),
            args: "clear".into(),
            channel_id: 5,
            guild_id: None,
        });
        assert!(
            take_calls()
                .iter()
                .any(|(o, _)| *o == op::CLEAR_DECORATIONS)
        );
    }

    #[test]
    fn delete_of_an_evicted_message_replaces_a_persisted_copy() {
        take_calls();
        let mut p = plugin(true);
        p.on_event(Event::MessageDelete {
            id: 77,
            channel_id: 5,
        });
        let d = decorations(&take_calls());
        assert_eq!(d.len(), 1);
        assert!(d[0].decorations.is_empty());
        assert!(!d[0].persist);
    }
}
