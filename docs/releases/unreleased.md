Notes for the next seihai-listserver release. One line per user-visible change, added by the PR that makes it; the release PR moves them into `vX.Y.Z.md` (VERSIONING.md).

- Fix: profile and buddy text saves use exclusively created sibling temporary files, preventing the old `.tmp` scratch-name collision from removing another configured backing file. Keep existing serialization, file-creation permissions and save-error behavior.
