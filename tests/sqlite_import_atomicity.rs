use seihai_listserver::buddies::Buddies;
use seihai_listserver::profiles::{Profile, Profiles};
use seihai_listserver::store::{Source, Store};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

fn profile(label: &[u8]) -> Profile {
    std::array::from_fn(|i| {
        let mut field = vec![i as u8, 0xff, b'\t', b'\\', b'\r'];
        field.extend_from_slice(label);
        field
    })
}

fn import(store: &Arc<Store>, source: Source, file: &Path) -> Result<Option<usize>, String> {
    match source {
        Source::Profiles => Profiles::with_store(Arc::clone(store), file).map(|(_, n)| n),
        Source::Buddies => Buddies::with_store(Arc::clone(store), file).map(|(_, n)| n),
    }
}

fn markers(path: &Path) -> Vec<(String, String, i64, i64)> {
    let conn = rusqlite::Connection::open(path).unwrap();
    let mut query = conn
        .prepare("SELECT source, file, rows, at FROM imports ORDER BY source")
        .unwrap();
    let rows = query
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    rows
}

fn check_import_rollback(source: Source) {
    for marker_failure in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("data.sqlite");
        let profiles_file = dir.path().join("profiles.tsv");
        let buddies_file = dir.path().join("buddies.tsv");
        {
            let profiles = Profiles::open(&profiles_file).unwrap();
            let buddies = Buddies::open(&buddies_file).unwrap();
            for name in [b"alice".as_slice(), b"bob", b"carol"] {
                profiles.set(name, profile(name)).unwrap();
                buddies
                    .add(name, &[b"Second".to_vec(), b"First".to_vec()])
                    .unwrap();
            }
        }
        let baseline_profiles = BTreeMap::from([(b"alice".to_vec(), profile(b"kept"))]);
        let baseline_buddies = BTreeMap::from([(b"alice".to_vec(), vec![b"Kept".to_vec()])]);
        let (table, source_name, file) = match source {
            Source::Profiles => ("profiles", "profiles", &profiles_file),
            Source::Buddies => ("buddies", "buddies", &buddies_file),
        };
        let other = match source {
            Source::Profiles => Source::Buddies,
            Source::Buddies => Source::Profiles,
        };
        let baseline_markers;
        {
            let store = Arc::new(Store::open(&db).unwrap());
            store.put_profile(b"alice", &profile(b"kept")).unwrap();
            store.put_buddies(b"alice", &[b"Kept".to_vec()]).unwrap();
            let copied = match other {
                Source::Profiles => {
                    store.import_profiles(Path::new("already-profiles.tsv"), &baseline_profiles)
                }
                Source::Buddies => {
                    store.import_buddies(Path::new("already-buddies.tsv"), &baseline_buddies)
                }
            };
            assert_eq!(copied.unwrap(), Some(0));
            baseline_markers = markers(&db);
            assert_eq!(baseline_markers.len(), 1);
            assert_eq!(store.profiles().unwrap(), baseline_profiles);
            assert_eq!(store.buddies().unwrap(), baseline_buddies);
            let control = rusqlite::Connection::open(&db).unwrap();
            let trigger = if marker_failure {
                format!("CREATE TRIGGER fail_import BEFORE INSERT ON imports WHEN NEW.source = '{source_name}' BEGIN SELECT RAISE(ABORT, 'authored marker refusal'); END;")
            } else {
                let position = if matches!(source, Source::Buddies) {
                    " AND NEW.pos = 1"
                } else {
                    ""
                };
                format!("CREATE TRIGGER fail_import BEFORE INSERT ON {table} WHEN NEW.account = X'6361726f6c'{position} BEGIN SELECT RAISE(ABORT, 'authored row refusal'); END;")
            };
            control.execute_batch(&trigger).unwrap();
            let error = import(&store, source, file).unwrap_err();
            assert!(
                error.contains(if marker_failure {
                    "authored marker refusal"
                } else {
                    "authored row refusal"
                }),
                "{error}"
            );
            assert_eq!(store.profiles().unwrap(), baseline_profiles);
            assert_eq!(store.buddies().unwrap(), baseline_buddies);
            assert!(!store.imported(source).unwrap());
            assert!(store.imported(other).unwrap());
        }
        assert_eq!(markers(&db), baseline_markers);
        // Check the reopened database, not just an adapter's cached view.
        {
            let store = Arc::new(Store::open(&db).unwrap());
            assert_eq!(store.profiles().unwrap(), baseline_profiles);
            assert_eq!(store.buddies().unwrap(), baseline_buddies);
            assert!(!store.imported(source).unwrap());
            rusqlite::Connection::open(&db)
                .unwrap()
                .execute_batch("DROP TRIGGER fail_import")
                .unwrap();
            assert_eq!(import(&store, source, file).unwrap(), Some(2));
            assert!(store.imported(source).unwrap());
        }
        let first_marker = markers(&db);
        assert_eq!(first_marker.len(), 2);
        assert!(first_marker.contains(&baseline_markers[0]));
        let added = first_marker
            .iter()
            .find(|row| row.0 == source_name)
            .unwrap();
        assert_eq!(added.1, file.display().to_string());
        assert_eq!(added.2, 2);
        assert!(added.3 >= 0);
        {
            // Change the source: successful retry must still consume it only once.
            match source {
                Source::Profiles => Profiles::open(file)
                    .unwrap()
                    .set(b"later", profile(b"ignored"))
                    .unwrap(),
                Source::Buddies => {
                    Buddies::open(file)
                        .unwrap()
                        .add(b"later", &[b"Ignored".to_vec()])
                        .unwrap();
                }
            }
            let store = Arc::new(Store::open(&db).unwrap());
            assert_eq!(import(&store, source, file).unwrap(), None);
            let mut expected_profiles = baseline_profiles.clone();
            let mut expected_buddies = baseline_buddies.clone();
            match source {
                Source::Profiles => {
                    for name in [b"bob".as_slice(), b"carol"] {
                        expected_profiles.insert(name.to_vec(), profile(name));
                    }
                }
                Source::Buddies => {
                    for name in [b"bob".as_slice(), b"carol"] {
                        expected_buddies
                            .insert(name.to_vec(), vec![b"Second".to_vec(), b"First".to_vec()]);
                    }
                }
            }
            assert_eq!(store.profiles().unwrap(), expected_profiles);
            assert_eq!(store.buddies().unwrap(), expected_buddies);
        }
        assert_eq!(markers(&db), first_marker);
    }
}

#[test]
fn profile_import_row_and_marker_failures_roll_back_and_retry_after_reopen() {
    check_import_rollback(Source::Profiles);
}

#[test]
fn buddy_import_row_and_marker_failures_roll_back_and_retry_after_reopen() {
    check_import_rollback(Source::Buddies);
}
