use seihai_listserver::{
    profiles::{Profile, Profiles},
    store::Store,
};
use std::{path::Path, sync::Arc};
fn fields(tag: &str) -> Profile {
    std::array::from_fn(|i| format!("{tag}-{i}").into_bytes())
}
#[test]
fn sqlite_profile_save_failure_keeps_live_fields_and_allows_identical_retry() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profiles.sqlite");
    let old = fields("old");
    let new = fields("new");
    let bob = fields("unrelated");
    let buddies = vec![b"Carol".to_vec(), b"Dora".to_vec()];
    {
        let store = Arc::new(Store::open(&path).unwrap());
        let (profiles, imported) = Profiles::with_store(Arc::clone(&store), Path::new("")).unwrap();
        assert_eq!(imported, None);
        profiles.set(b"Alice", old.clone()).unwrap();
        profiles.set(b"Bob", bob.clone()).unwrap();
        store.put_buddies(b"bob", &buddies).unwrap();
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch("CREATE TRIGGER fail_profile BEFORE INSERT ON profiles WHEN NEW.account = X'616c696365' BEGIN SELECT RAISE(ABORT, 'owned refusal'); END;").unwrap();
        assert!(profiles.set(b"ALICE", new.clone()).is_err());
        assert_eq!(profiles.get(b"alice"), Some(new.clone()));
        {
            let durable = Store::open(&path).unwrap();
            let rows = durable.profiles().unwrap();
            assert_eq!(rows.get(b"alice".as_slice()), Some(&old));
            assert_eq!(rows.get(b"bob".as_slice()), Some(&bob));
            assert_eq!(
                durable.buddies().unwrap().get(b"bob".as_slice()),
                Some(&buddies)
            );
        }
        conn.execute_batch("DROP TRIGGER fail_profile;").unwrap();
        profiles.set(b"ALICE", new.clone()).unwrap();
    }
    {
        let store = Arc::new(Store::open(&path).unwrap());
        let (profiles, _) = Profiles::with_store(Arc::clone(&store), Path::new("")).unwrap();
        assert_eq!(profiles.len(), 2);
        assert_eq!(profiles.get(b"alice"), Some(new));
        assert_eq!(profiles.get(b"BOB"), Some(bob));
        assert_eq!(
            store.buddies().unwrap().get(b"bob".as_slice()),
            Some(&buddies)
        );
    }
}
