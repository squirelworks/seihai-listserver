# Profile and buddy storage

This reference describes the implemented schema version 1 and storage selection.
It complements the configuration defaults in
[`seihai-listserver.sample.toml`](../seihai-listserver.sample.toml).
It is not a historical database migration or crash-durability contract.

## Selecting storage

`profiles`, `buddies` and `data` default to empty. With `data` empty, each
profile/buddy path independently selects its text file, or memory when empty.
With `data` set, one SQLite file stores both; the text paths become one-shot
import sources. Accounts and guilds are outside this SQLite Store.

Nonempty relative paths resolve against the TOML file's directory. Changing
these storage paths requires restart: configuration reload retains current paths.

## Schema version 1

`PRAGMA user_version` is 1. The tables are defined in `src/store.rs`:

- `profiles`: `account BLOB PRIMARY KEY`, followed by nine `BLOB NOT NULL`
  fields: `name`, `age`, `sex`, `country`, `messenger`, `email`, `url`,
  `hangout`, `quote`. This table uses `WITHOUT ROWID`.
- `buddies`: `account BLOB NOT NULL`, `pos INTEGER NOT NULL`,
  `buddy BLOB NOT NULL`, primary key `(account, pos)`, `WITHOUT ROWID`.
- `imports`: `source TEXT PRIMARY KEY`, `file TEXT NOT NULL`,
  `rows INTEGER NOT NULL`, `at INTEGER NOT NULL`.

Account keys are ASCII-lowercased bytes. Profile fields and buddy values are
byte BLOBs, not assumed UTF-8. Buddy ordering uses zero-based `pos`.

Opening a file sets a five-second busy timeout, WAL journal mode and
`synchronous=NORMAL`, then checks its version. Versions above 1 are refused.
Accepted versions, including 0, run `CREATE TABLE IF NOT EXISTS` and are tagged
1. This does not establish compatibility with an arbitrary historical layout.
Journal setup precedes the version check, so refusal does not promise a
byte-identical file or no journal metadata changes.

## One-shot imports

Import markers are keyed by source name, `profiles` or `buddies`, rather than
filename. Once a source marker exists, changing its configured filename does
not import that source again.

An absent configured source defers import. An existing empty file completes a
zero-row import. Read errors return an error without completing the import.
Existing database accounts win over imported values. Copying data and inserting
the marker share one transaction; a failed copy or marker operation can be
retried after recovery. This is not a background retry mechanism.

`imports.file` records the displayed source path, `rows` counts imported
accounts or buddy lists, and `at` records Unix seconds.

## Runtime and error boundaries

Reads use startup-loaded memory; external database edits are not automatically
reloaded. A profile save error is returned while the changed profile remains
in memory. Buddy changes persist the candidate list before committing the
in-memory change. The two adapters therefore do not promise identical rollback
behavior.

The existing file/reopen and import transaction tests cover bounded logical
preservation and explicit recovery. They do not establish fsync guarantees,
crash durability, historical migration or general upgrade safety. The broader
stability, migration and release criteria in issue #64 remain open.

Implementation references: `src/config.rs` (selection/path resolution),
`src/server.rs` (startup/reload), `src/store.rs` (schema/version/transactions),
`src/profiles.rs` and `src/buddies.rs` (adapter memory/error behavior).
