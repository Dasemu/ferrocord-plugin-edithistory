# EditHistory

A [Ferrocord](https://github.com/FerroApps/Ferrocord) plugin that shows what a
message said **before it was edited**.

When someone edits a message, EditHistory adds under it:

- a muted line `Before: <previous text>` (cut to 100 characters; hover it for
  the previous text with its line breaks, up to 200 characters), and
- a badge `edited` (or `edited 3×` after several edits) whose tooltip has the
  previous text in full (up to 200 characters) or the list of kept versions.

It keeps the last 3 previous versions of each message; the badge counts all
edits, including those older than the 3 kept.

Texts are shown in English or Spanish, following the app language.

**Requires Ferrocord 0.23.0 or newer.**

Inspired by the edit-logging part of Vencord's MessageLogger, but deliberately
smaller.

## What it does not do: deleted messages

**EditHistory never records deletions.** When a message is deleted, the plugin
drops everything it holds about it (content, versions, decorations) and keeps
nothing. This is a design decision, not a missing feature:

- A message someone deleted is their decision about their own words. Keeping
  other people's deleted messages is not ours to do, and doing it quietly
  works against what the deleter expected.
- Retaining and surfacing content users removed goes against Discord's
  privacy expectations, and we do not want to build it.
- Edits are different in scale: you could see the previous text while it was
  on screen, and the plugin only holds it to show you the difference.

If you want a deleted-message logger, this is not it, and pull requests that
add one will not be merged.

## How it works

Discord's edit event carries only the new text, but Ferrocord adds the text
the message had before the edit when it had the message loaded
(`old_content`). EditHistory uses that first, so edits are captured even for
messages the plugin never saw being created. As a fallback it keeps its own
copy of the latest content of messages it saw (`message_create` and the
`history` pages the app loads) and compares when an edit arrives. Consequences:

- A message the app had not loaded and the plugin had not seen has no history
  for its first edit; later edits are tracked.
- Edits that carry neither the host's old text nor a known copy are ignored
  (nothing is stored for them).
- The scope and "Ignore my messages" settings apply to those edits too.

## Storage and privacy

- A bounded LRU in memory: at most 2000 messages and about 1 MiB, whichever
  comes first. The oldest entries are dropped first.
- **Memory only by default.** Nothing is written anywhere and everything is
  forgotten when the app closes.
- With **Remember across restarts** on, the same data is kept in the plugin's
  private key-value store (`plugins.sqlite3` in Ferrocord's data dir, 16
  small shards, under 1 MiB), and the host persists the "Before" line and the
  badge (also in `plugins.sqlite3`, at most 4096 messages) so they show again
  after a restart. Turning the setting off, or `/edithistory clear`, erases
  both. This stores message text on disk, which is why it is off by default;
  with it off, decorations are never persisted.
- Deleting a message wipes its entry from memory and from the persisted copy,
  and removes its decorations.
- `/edithistory clear` wipes everything, memory and persisted, and removes all
  the decorations it added.

## Permissions

| Permission | Why |
|---|---|
| `read_messages` | to see message create / update / delete / history events |
| `decorations` | to draw the "Before" line and the badge (and to persist or clear them) |
| `storage` | only used when "Remember across restarts" is on (the permission is needed up front by the host) |

No network, no clipboard, no sending messages, no reactions. The plugin never
sends anything on your behalf.

## Settings

| Setting | Default | Meaning |
|---|---|---|
| Remember across restarts | off | persist the remembered messages and their decorations (see above) |
| Where to track edits | everywhere | `everywhere`, `servers only` or `DMs only` (DMs include group DMs). Changing it forgets the messages that no longer qualify |
| Ignore my own messages | on | do not remember or decorate your own messages, including edits you make |

## Commands

- `/edithistory clear` forgets everything.

## Install

Download `edithistory-<version>.ferroplug` (and check it against the `.sha256`)
from the [Releases](../../releases) page, then in Ferrocord open
User Settings → Plugins → Install from file, or use the in-app Browse catalog
if the plugin is listed there. Enable it, review the permissions and click
Enable.

## Build

```sh
rustup target add wasm32-unknown-unknown
./build.sh        # dist/edithistory-<version>.ferroplug + .sha256
cargo test        # unit tests, plus the built module under wasmi
```

The SDK is a git dependency on Ferrocord's `development` branch.

## License

MIT
