//! Buddy lists (design §6).
//!
//! What the sources say:
//! - The real 4.04r2 and 4.20r8 send `GraalEngine,lister,verifybuddies,
//!   <flag>,<crc>` when the Login server accepts them: `<flag>` is the
//!   `loadbuddiesfromserver` setting (0/1) and `<crc>` the CRC-32 of their
//!   buddy list joined with commas, in decimal, 0 when empty (Graal_analysis
//!   `protocol/v4x-clients.md`, live 4.04 login `…,verifybuddies,1,0`).
//! - GServer-v2 passes `verifybuddies`, `addbuddy` and `deletebuddy` from a
//!   logged-in non-guest player to the listserver in `REQUESTLIST` (26), and
//!   hands the listserver's `REQUESTTEXT` (19) to the client unchanged. It
//!   stores nothing.
//! - An open listserver answers with `<weapon>,lister,buddylist,acc1,…`
//!   (Graal_analysis `client-internals/feature-specs/14-friends-ignore.md`).
//!
//! Checked with a real 4.20r8 (`docs/lab/2026-11-14-buddies-pm-tab-4.20r8.md`):
//! the client sends one account with `addbuddy` / `deletebuddy` and wants
//! no answer, and it takes `buddylist` and rewrites its own list to match.
//! Chosen here before that run, and still how it works: `addbuddy` / `deletebuddy` carry one or more accounts after the
//! option; the listserver answers `verifybuddies` only when the client
//! asks to load from the server (flag 1) and its CRC differs from the
//! stored list's; `addbuddy` / `deletebuddy` change the stored list and
//! answer nothing (the client has already changed its own).
//!
//! With the `data` setting the lists live in the SQLite store instead
//! (`crate::store`), and the text file is only read once, to import it.

use crate::store::{Source, Store};
use crate::wire::GCHAR_MAX;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Most buddies kept for one account.
pub const MAX_BUDDIES: usize = 100;

type BuddyLists = BTreeMap<Vec<u8>, Vec<Vec<u8>>>;

/// The buddy store: account (lower case) to its buddies, in the order they
/// were added, as the player wrote them.
pub struct Buddies {
    backing: Backing,
    map: Mutex<BuddyLists>,
}

/// Where changes are written.
enum Backing {
    Memory,
    File(PathBuf),
    Data(Arc<Store>),
}

fn key(account: &[u8]) -> Vec<u8> {
    account.to_ascii_lowercase()
}

/// Read a buddies text file; `None` when the file is missing.
/// LF or CRLF delimit records; an unterminated final record is kept as sent.
fn read_file(path: &Path) -> Result<Option<BuddyLists>, String> {
    let mut map = BTreeMap::new();
    match std::fs::read(path) {
        Ok(data) => {
            for record in data.split_inclusive(|&b| b == b'\n') {
                let line = match record.strip_suffix(b"\n") {
                    Some(line) => line.strip_suffix(b"\r").unwrap_or(line),
                    None => record,
                };
                if line.is_empty() {
                    continue;
                }
                let mut parts = line.split(|&b| b == b'\t');
                let Some(account) = parts.next() else {
                    continue;
                };
                let list: Vec<Vec<u8>> = parts
                    .filter(|p| !p.is_empty())
                    .take(MAX_BUDDIES)
                    .map(<[u8]>::to_vec)
                    .collect();
                map.insert(key(account), list);
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    }
    Ok(Some(map))
}

impl Buddies {
    pub fn memory() -> Self {
        Self {
            backing: Backing::Memory,
            map: Mutex::new(BTreeMap::new()),
        }
    }

    /// Load `path`: one line per account, the account, a tab, then its
    /// buddies separated by tabs. A missing file is empty; an empty path
    /// is [`Self::memory`].
    pub fn open(path: &Path) -> Result<Self, String> {
        if path.as_os_str().is_empty() {
            return Ok(Self::memory());
        }
        Ok(Self {
            backing: Backing::File(path.to_path_buf()),
            map: Mutex::new(read_file(path)?.unwrap_or_default()),
        })
    }

    /// Keep buddy lists in the `data` store. When `file` (the `buddies`
    /// setting) names an existing file not yet imported into this store, its
    /// lists are copied in first. Returns the store and how many accounts
    /// were imported.
    pub fn with_store(store: Arc<Store>, file: &Path) -> Result<(Self, Option<usize>), String> {
        let mut imported = None;
        if !file.as_os_str().is_empty() && !store.imported(Source::Buddies)? {
            imported = match read_file(file)? {
                Some(rows) => store.import_buddies(file, &rows)?,
                None => None,
            };
        }
        let map = store.buddies()?;
        Ok((
            Self {
                backing: Backing::Data(store),
                map: Mutex::new(map),
            },
            imported,
        ))
    }

    /// How many accounts have a buddy list.
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    /// `true` when no account has a list.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The account's buddies.
    pub fn list(&self, account: &[u8]) -> Vec<Vec<u8>> {
        self.lock().get(&key(account)).cloned().unwrap_or_default()
    }

    /// Add `buddies` to the account's list (no repeats, ASCII case
    /// ignored, at most [`MAX_BUDDIES`]). Returns the list.
    pub fn add(&self, account: &[u8], buddies: &[Vec<u8>]) -> Result<Vec<Vec<u8>>, String> {
        self.change(account, |list| {
            for b in buddies {
                if b.is_empty() || b.len() > GCHAR_MAX || !valid(b) {
                    continue;
                }
                if list.len() < MAX_BUDDIES && !list.iter().any(|x| x.eq_ignore_ascii_case(b)) {
                    list.push(b.clone());
                }
            }
        })
    }

    /// Take `buddies` off the account's list. Returns the list.
    pub fn remove(&self, account: &[u8], buddies: &[Vec<u8>]) -> Result<Vec<Vec<u8>>, String> {
        self.change(account, |list| {
            list.retain(|x| !buddies.iter().any(|b| x.eq_ignore_ascii_case(b)));
        })
    }

    fn change(
        &self,
        account: &[u8],
        f: impl FnOnce(&mut Vec<Vec<u8>>),
    ) -> Result<Vec<Vec<u8>>, String> {
        let mut map = self.lock();
        let k = key(account);
        let before = map.get(&k).cloned().unwrap_or_default();
        let mut now = before.clone();
        f(&mut now);
        if now == before {
            return Ok(now);
        }
        if let Backing::Data(store) = &self.backing {
            store.put_buddies(&k, &now)?;
        }
        if let Backing::File(path) = &self.backing {
            let mut candidate = map.clone();
            if now.is_empty() {
                candidate.remove(&k);
            } else {
                candidate.insert(k.clone(), now.clone());
            }
            let mut out = Vec::new();
            for (account, list) in &candidate {
                out.extend_from_slice(account);
                for b in list {
                    out.push(b'\t');
                    out.extend_from_slice(b);
                }
                out.push(b'\n');
            }
            crate::file::replace(path, &out).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        // Failed persistence must leave memory at the last saved state,
        // so an identical retry cannot be mistaken for a saved no-op.
        if now.is_empty() {
            map.remove(&k);
        } else {
            map.insert(k, now.clone());
        }
        Ok(now)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<Vec<u8>, Vec<Vec<u8>>>> {
        self.map.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// An account name that can sit in the buddy file and a comma list.
fn valid(b: &[u8]) -> bool {
    !b.iter().any(|&c| matches!(c, b'\t' | b'\n' | b'\r' | b','))
}

/// The CRC-32 (zlib's) of the list joined with commas, as the 4.x client
/// sends it in `verifybuddies`. 0 for an empty list.
pub fn list_crc(list: &[Vec<u8>]) -> u32 {
    if list.is_empty() {
        return 0;
    }
    crc32(&list.join(&b","[..]))
}

fn crc32(data: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                (c >> 1) ^ 0xEDB8_8320
            } else {
                c >> 1
            };
        }
    }
    !c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_is_zlibs_and_zero_when_empty() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(list_crc(&[]), 0);
        assert_eq!(
            list_crc(&[b"alice".to_vec(), b"bob".to_vec()]),
            crc32(b"alice,bob")
        );
    }

    #[test]
    fn add_remove_and_reload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("buddies.tsv");
        let s = Buddies::open(&path).unwrap();
        let l = s
            .add(
                b"Me",
                &[
                    b"alice".to_vec(),
                    b"ALICE".to_vec(),
                    b"bad,name".to_vec(),
                    b"bob".to_vec(),
                ],
            )
            .unwrap();
        assert_eq!(l, vec![b"alice".to_vec(), b"bob".to_vec()]);
        assert_eq!(Buddies::open(&path).unwrap().list(b"me"), l);
        assert_eq!(
            s.remove(b"me", &[b"Alice".to_vec()]).unwrap(),
            vec![b"bob".to_vec()]
        );
        assert!(s.remove(b"me", &[b"bob".to_vec()]).unwrap().is_empty());
        assert!(Buddies::open(&path).unwrap().list(b"me").is_empty());
    }

    #[test]
    fn a_list_stops_at_the_cap() {
        let s = Buddies::memory();
        let many: Vec<Vec<u8>> = (0..150).map(|n| format!("p{n}").into_bytes()).collect();
        assert_eq!(s.add(b"me", &many).unwrap().len(), MAX_BUDDIES);
    }

    fn change_for_test(s: &Buddies, remove: bool) -> Result<Vec<Vec<u8>>, String> {
        if remove {
            s.remove(b"me", &[b"alice".to_vec()])
        } else {
            s.add(b"me", &[b"bob".to_vec()])
        }
    }

    fn expected(remove: bool) -> Vec<Vec<u8>> {
        if remove {
            vec![]
        } else {
            vec![b"alice".to_vec(), b"bob".to_vec()]
        }
    }

    #[test]
    fn file_write_failures_preserve_memory_and_allow_retry_after_restart() {
        for remove in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let live = dir.path().join("live");
            let saved = dir.path().join("saved");
            std::fs::create_dir(&live).unwrap();
            let path = live.join("buddies.tsv");
            let s = Buddies::open(&path).unwrap();
            let original = s.add(b"me", &[b"alice".to_vec()]).unwrap();
            // Make the configured parent unavailable without permissions
            // assumptions or depending on a particular scratch filename.
            std::fs::rename(&live, &saved).unwrap();
            assert!(change_for_test(&s, remove).is_err());
            assert_eq!(s.list(b"me"), original);
            assert_eq!(
                Buddies::open(&saved.join("buddies.tsv"))
                    .unwrap()
                    .list(b"me"),
                original
            );
            std::fs::rename(&saved, &live).unwrap();
            assert_eq!(Buddies::open(&path).unwrap().list(b"me"), original);
            assert_eq!(change_for_test(&s, remove).unwrap(), expected(remove));
            drop(s);
            assert_eq!(Buddies::open(&path).unwrap().list(b"me"), expected(remove));
        }
    }

    #[test]
    fn file_replace_failures_preserve_memory_and_allow_retry() {
        for remove in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("buddies.tsv");
            let saved = dir.path().join("buddies.saved");
            let s = Buddies::open(&path).unwrap();
            let original = s.add(b"me", &[b"alice".to_vec()]).unwrap();
            std::fs::rename(&path, &saved).unwrap();
            std::fs::create_dir(&path).unwrap();
            assert!(change_for_test(&s, remove).is_err());
            assert_eq!(s.list(b"me"), original);
            assert_eq!(Buddies::open(&saved).unwrap().list(b"me"), original);
            std::fs::remove_dir(&path).unwrap();
            std::fs::rename(&saved, &path).unwrap();
            assert_eq!(Buddies::open(&path).unwrap().list(b"me"), original);
            assert_eq!(change_for_test(&s, remove).unwrap(), expected(remove));
            drop(s);
            assert_eq!(Buddies::open(&path).unwrap().list(b"me"), expected(remove));
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        }
    }

    #[test]
    fn sqlite_write_failures_preserve_memory_and_allow_retry_after_restart() {
        for remove in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("data.sqlite");
            let store = Arc::new(Store::open(&path).unwrap());
            let (s, _) = Buddies::with_store(store, Path::new("")).unwrap();
            let original = s.add(b"me", &[b"alice".to_vec()]).unwrap();
            let control = rusqlite::Connection::open(&path).unwrap();
            let operation = if remove { "DELETE" } else { "INSERT" };
            control
                .execute_batch(&format!(
                    "CREATE TRIGGER fail_buddies BEFORE {operation} ON buddies
                 BEGIN SELECT RAISE(ABORT, 'injected write failure'); END;"
                ))
                .unwrap();
            assert!(change_for_test(&s, remove).is_err());
            assert_eq!(s.list(b"me"), original);
            assert_eq!(
                Store::open(&path)
                    .unwrap()
                    .buddies()
                    .unwrap()
                    .get(&key(b"me")),
                Some(&original)
            );
            control.execute_batch("DROP TRIGGER fail_buddies").unwrap();
            assert_eq!(change_for_test(&s, remove).unwrap(), expected(remove));
            drop(control);
            drop(s);
            let (reopened, _) =
                Buddies::with_store(Arc::new(Store::open(&path).unwrap()), Path::new("")).unwrap();
            assert_eq!(reopened.list(b"me"), expected(remove));
        }
    }

    #[test]
    fn a_missing_buddy_import_is_deferred_until_the_file_exists() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("data.sqlite");
        let file = dir.path().join("buddies.tsv");
        let kept = vec![b"kept".to_vec()];
        let imported_buddies = vec![b"carol".to_vec(), b"dave".to_vec()];
        assert!(Buddies::open(&file).unwrap().is_empty());
        assert!(!file.exists());
        {
            let store = Arc::new(Store::open(&db).unwrap());
            store.put_buddies(b"alice", &kept).unwrap();
            let (buddies, imported) = Buddies::with_store(Arc::clone(&store), &file).unwrap();
            assert_eq!(imported, None);
            assert!(!store.imported(Source::Buddies).unwrap());
            assert_eq!(buddies.len(), 1);
            assert_eq!(buddies.list(b"ALICE"), kept);
            assert!(buddies.list(b"bob").is_empty());
        }
        std::fs::write(&file, b"Alice\tignored\nBob\tcarol\tdave\n").unwrap();
        {
            let store = Arc::new(Store::open(&db).unwrap());
            let (buddies, imported) = Buddies::with_store(Arc::clone(&store), &file).unwrap();
            assert_eq!(imported, Some(1));
            assert!(store.imported(Source::Buddies).unwrap());
            assert_eq!(buddies.len(), 2);
            assert_eq!(buddies.list(b"alice"), kept);
            assert_eq!(buddies.list(b"BOB"), imported_buddies);
        }
        std::fs::write(
            &file,
            b"Alice\toverwritten\nBob\toverwritten\nCarol\tdifferent\n",
        )
        .unwrap();
        {
            let store = Arc::new(Store::open(&db).unwrap());
            let (buddies, imported) = Buddies::with_store(Arc::clone(&store), &file).unwrap();
            assert_eq!(imported, None);
            assert!(store.imported(Source::Buddies).unwrap());
            assert_eq!(buddies.len(), 2);
            assert_eq!(buddies.list(b"alice"), kept);
            assert_eq!(buddies.list(b"bob"), imported_buddies);
            assert!(buddies.list(b"carol").is_empty());
        }
    }

    #[test]
    fn empty_buddy_imports_complete_but_read_errors_do_not() {
        for directory in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let db = dir.path().join("data.sqlite");
            let file = dir.path().join("buddies.tsv");
            if directory {
                std::fs::create_dir(&file).unwrap();
            } else {
                std::fs::write(&file, b"").unwrap();
            }
            {
                let store = Arc::new(Store::open(&db).unwrap());
                if directory {
                    assert!(Buddies::with_store(Arc::clone(&store), &file).is_err());
                    assert!(!store.imported(Source::Buddies).unwrap());
                } else {
                    let (buddies, imported) =
                        Buddies::with_store(Arc::clone(&store), &file).unwrap();
                    assert_eq!(imported, Some(0));
                    assert!(buddies.is_empty());
                    assert!(store.imported(Source::Buddies).unwrap());
                }
            }
            if directory {
                std::fs::remove_dir(&file).unwrap();
            }
            std::fs::write(&file, b"Bob\tcarol\tdave\n").unwrap();
            {
                let store = Arc::new(Store::open(&db).unwrap());
                let (buddies, imported) = Buddies::with_store(Arc::clone(&store), &file).unwrap();
                assert!(store.imported(Source::Buddies).unwrap());
                if directory {
                    assert_eq!(imported, Some(1));
                    assert_eq!(
                        buddies.list(b"bob"),
                        vec![b"carol".to_vec(), b"dave".to_vec()]
                    );
                } else {
                    assert_eq!(imported, None);
                    assert!(buddies.is_empty());
                }
            }
        }
    }

    #[test]
    fn lf_and_crlf_buddy_records_preserve_order_removal_and_sqlite_data() {
        for crlf in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("buddies.tsv");
            let db = dir.path().join("data.sqlite");
            let original = vec![b"Bob".to_vec(), b"Carol".to_vec()];
            {
                let text = Buddies::open(&file).unwrap();
                text.add(b"Alice", &original).unwrap();
                text.add(b"Bob", &[b"Alice".to_vec()]).unwrap();
            }
            let canonical = std::fs::read(&file).unwrap();
            let mut input = Vec::new();
            for byte in canonical {
                if crlf && byte == b'\n' {
                    input.push(b'\r');
                }
                input.push(byte);
            }
            std::fs::write(&file, &input).unwrap();
            {
                let text = Buddies::open(&file).unwrap();
                assert_eq!(text.list(b"ALICE"), original, "CRLF={crlf}");
                assert_eq!(text.list(b"bob"), vec![b"Alice".to_vec()]);
                assert_eq!(
                    text.remove(b"alice", &[b"CAROL".to_vec()]).unwrap(),
                    vec![b"Bob".to_vec()]
                );
            }
            {
                let text = Buddies::open(&file).unwrap();
                assert_eq!(text.list(b"alice"), vec![b"Bob".to_vec()]);
                assert_eq!(text.list(b"bob"), vec![b"Alice".to_vec()]);
            }
            // Import the same original record representation, not the rewritten LF file.
            std::fs::write(&file, &input).unwrap();
            {
                let store = Arc::new(Store::open(&db).unwrap());
                let (buddies, imported) = Buddies::with_store(Arc::clone(&store), &file).unwrap();
                assert_eq!(imported, Some(2));
                assert!(store.imported(Source::Buddies).unwrap());
                assert_eq!(buddies.list(b"alice"), original);
                assert_eq!(buddies.list(b"BOB"), vec![b"Alice".to_vec()]);
            }
            {
                let store = Arc::new(Store::open(&db).unwrap());
                let (buddies, imported) =
                    Buddies::with_store(Arc::clone(&store), Path::new("")).unwrap();
                assert_eq!(imported, None);
                assert!(store.imported(Source::Buddies).unwrap());
                assert_eq!(buddies.list(b"alice"), original);
                assert_eq!(buddies.list(b"bob"), vec![b"Alice".to_vec()]);
            }
        }
    }
}
