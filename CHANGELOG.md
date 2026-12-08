# Changelog

## 1.1.0

Requires Ferrocord 0.23.0 or newer.

- Uses the previous text that Ferrocord now sends with each edit
  (`old_content`): edits are captured even for messages the plugin never saw
  being created or loaded. The plugin's own copy is still the fallback when
  the app did not have the message.
- Uses `mine` / `guild_id` of the edit event so "Ignore my own messages" and
  "Where to track edits" also apply to those messages.
- With "Remember across restarts" on, the "Before" line and the badge are
  persisted by the host (`decorate_persistent`) and show again after a
  restart. With it off nothing is persisted. Turning it off, or
  `/edithistory clear`, removes the persisted decorations too.
- The "Before" line has a tooltip with the previous text (line breaks kept, up
  to 200 characters) when the line itself had to cut it.
- Spanish and English texts, chosen by the app language.
- Deletions are still never recorded.

## 1.0.0

- Initial release: "Before: ..." line and "edited N×" badge on edited messages,
  last 3 versions per message, bounded LRU, optional persistence, scope and
  own-message filters, `/edithistory clear`.
- Deletions are never recorded; a delete event wipes everything stored for
  that message.
