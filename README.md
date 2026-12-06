# EditHistory

A [Ferrocord](https://github.com/FerroApps/Ferrocord) plugin that shows what a
message said **before it was edited**.

When someone edits a message, EditHistory adds under it:

- a muted line `Before: <previous text>` (cut to 100 characters), and
- a badge `edited` (or `edited 3×` after several edits) whose tooltip has the
  previous text in full (up to 200 characters) or the list of kept versions.

It keeps the last 3 previous versions of each message; the badge counts all
edits, including those older than the 3 kept.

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

Discord's edit event carries only the new text, not the old one (the plugin
API gives plugins `message_update` with the new `content` only). So EditHistory
keeps its own copy of the latest content of messages it saw (`message_create`
and the `history` pages the app loads) and compares when an edit arrives.
Consequences:

- It can only show the previous text of messages it saw before the edit. A
  message edited before the plugin was on, or never loaded, has no history.
- Edits to messages it never saw are ignored (nothing is stored for them).

## Storage and privacy

- A bounded LRU in memory: at most 2000 messages and about 1 MiB, whichever
  comes first. The oldest entries are dropped first.
- **Memory only by default.** Nothing is written anywhere and everything is
  forgotten when the app closes.
- With **Remember across restarts** on, the same data is kept in the plugin's
  private key-value store (`plugins.sqlite3` in Ferrocord's data dir, 16
  small shards, under 1 MiB). Turning the setting off erases it. This stores
  message text on disk, which is why it is off by default.
- Deleting a message wipes its entry from memory and from the persisted copy.
- `/edithistory clear` wipes everything, memory and persisted, and removes the
  decorations it added.

## Permissions

| Permission | Why |
|---|---|
| `read_messages` | to see message create / update / delete / history events |
| `decorations` | to draw the "Before" line and the badge |
| `storage` | only used when "Remember across restarts" is on (the permission is needed up front by the host) |

No network, no clipboard, no sending messages, no reactions. The plugin never
sends anything on your behalf.

## Settings

| Setting | Default | Meaning |
|---|---|---|
| Remember across restarts | off | persist the remembered messages (see above) |
| Where to track edits | everywhere | `everywhere`, `servers only` or `DMs only` (DMs include group DMs). Changing it forgets the messages that no longer qualify |
| Ignore my own messages | on | do not remember or decorate your own messages |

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
