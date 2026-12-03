Notes for the next seihai-listserver release. One line per user-visible change, added by the PR that makes it; the release PR moves them into `vX.Y.Z.md` (VERSIONING.md).

- Docs: align operator-facing current/latest release references with the already published v0.1.2; no package version or release criteria change.

- Fix: separate appended machine-table rows from an accepted final row or comment without LF, preserving existing bytes and identifiers across reload. Matching and extension policy are unchanged.

- Tests: verify all nine profile field byte limits through text/SQLite save and reopen, retaining escaped/non-UTF8 boundary bytes, shorter case-insensitive replacements and unrelated profiles.

- Tests: cover runtime SQLite profile-save refusal, the documented live-new/durable-old state, identical-value retry and fresh reopen while preserving unrelated profiles and ordered buddies.

- Tests: cover missing, directory-obstructed and malformed configuration reload refusal, preserving active text/SQLite stores and recovering after repair. No production reload-policy change.

- Tests: cover text/SQLite storage paths retained by configuration reload, writes continuing to the active store, and edited paths selected through fresh startup helpers. No production reload-policy change.

- CI: run formatting and Clippy on drafts, add full tests when ready and on subsequent ready-PR pushes, and cancel only superseded runs of the same PR. Main-push checks and existing check names remain unchanged.

- Docs: describe schema v1, profile/buddy storage selection, one-shot import markers and runtime error boundaries without closing migration or release criteria.

- Docs: record the merged text-save collision fix and SQLite import rollback/retry acceptance in the roadmap, keeping broader validation and release gates open.

- Tests: cover SQLite profile and buddy one-shot import rollback after partial row insertion and import-marker failure, preserving existing data and unrelated import records across reopen, then retrying once. No production behavior or schema change.

- Fix: profile and buddy text saves use exclusively created sibling temporary files, preventing the old `.tmp` scratch-name collision from removing another configured backing file. Keep existing serialization, file-creation permissions and save-error behavior.
