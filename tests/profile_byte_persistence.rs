use seihai_listserver::{
    profiles::{Profile, Profiles},
    store::Store,
};
use std::{path::Path, sync::Arc};
fn open(root: &Path, sqlite: bool) -> Profiles {
    if sqlite {
        Profiles::with_store(
            Arc::new(Store::open(&root.join("data.sqlite")).unwrap()),
            Path::new(""),
        )
        .unwrap()
        .0
    } else {
        Profiles::open(&root.join("profiles.tsv")).unwrap()
    }
}
#[test]
fn profile_byte_limits_survive_reopen_and_case_insensitive_replacement() {
    let sizes = [0, 1, 222, 223, 224, 300, 225, 223, 224];
    let authored: Profile = std::array::from_fn(|i| {
        let pattern = [b'a' + i as u8, b'\\', b'\t', b'\r', b'\n', 0xff];
        let mut bytes: Vec<u8> = (0..sizes[i]).map(|n| pattern[n % pattern.len()]).collect();
        for (at, byte) in [(221, b'\\'), (222, 0xff), (223, b'\n')] {
            if let Some(value) = bytes.get_mut(at) {
                *value = byte;
            }
        }
        bytes
    });
    let expected: Profile = std::array::from_fn(|i| authored[i][..sizes[i].min(223)].to_vec());
    let unrelated: Profile = std::array::from_fn(|i| format!("unchanged-{i}").into_bytes());
    let replacement: Profile = std::array::from_fn(|i| vec![b'0' + i as u8; i]);
    for sqlite in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        {
            let profiles = open(dir.path(), sqlite);
            profiles.set(b"Bob", unrelated.clone()).unwrap();
            profiles.set(b"Alice", authored.clone()).unwrap();
            assert_eq!(profiles.len(), 2);
            assert_eq!(profiles.get(b"ALICE"), Some(expected.clone()));
        }
        {
            let profiles = open(dir.path(), sqlite);
            assert_eq!(profiles.get(b"alice"), Some(expected.clone()));
            assert_eq!(profiles.get(b"BOB"), Some(unrelated.clone()));
            profiles.set(b"aLiCe", replacement.clone()).unwrap();
            assert_eq!(profiles.len(), 2);
            assert_eq!(profiles.get(b"ALICE"), Some(replacement.clone()));
        }
        {
            let profiles = open(dir.path(), sqlite);
            assert_eq!(profiles.len(), 2);
            assert_eq!(profiles.get(b"Alice"), Some(replacement.clone()));
            assert_eq!(profiles.get(b"bob"), Some(unrelated.clone()));
        }
    }
}
