use seihai_listserver::buddies::Buddies;
use seihai_listserver::config::Config;
use seihai_listserver::profiles::{Profile, Profiles};

fn profile() -> Profile {
    [
        "Alice",
        "34",
        "F",
        "JP",
        "chat",
        "email",
        "url",
        "hangout",
        "first quote",
    ]
    .map(|field| field.as_bytes().to_vec())
}

fn configured(dir: &tempfile::TempDir, profiles: &str, buddies: &str) -> Config {
    let config = dir.path().join("listserver.toml");
    std::fs::write(
        &config,
        format!("data = \"\"\nprofiles = \"{profiles}\"\nbuddies = \"{buddies}\"\n"),
    )
    .unwrap();
    let config = Config::load(&config).unwrap();
    assert!(config.data.as_os_str().is_empty());
    assert_eq!(config.profiles, dir.path().join(profiles));
    assert_eq!(config.buddies, dir.path().join(buddies));
    assert_ne!(config.profiles, config.buddies);
    config
}

#[test]
fn buddy_saves_preserve_a_separately_configured_profile_file() {
    for profile_name in ["profiles.tsv", "records.tmp"] {
        let dir = tempfile::tempdir().unwrap();
        let config = configured(&dir, profile_name, "records.buddies");
        let seed = dir.path().join("seed.tsv");
        let expected = profile();
        {
            let profiles = Profiles::open(&seed).unwrap();
            profiles.set(b"Alice", expected.clone()).unwrap();
        }
        // Canonical writer output, placed at the accepted configured path.
        std::fs::rename(&seed, &config.profiles).unwrap();
        let profiles = Profiles::open(&config.profiles).unwrap();
        let buddies = Buddies::open(&config.buddies).unwrap();
        assert_eq!(profiles.get(b"alice"), Some(expected.clone()));
        let original = std::fs::read(&config.profiles).unwrap();
        let first = vec![b"Bob".to_vec()];
        assert_eq!(buddies.add(b"Alice", &first).unwrap(), first);
        assert_eq!(profiles.get(b"ALICE"), Some(expected.clone()));
        assert_eq!(std::fs::read(&config.profiles).unwrap(), original);
        drop(profiles);
        drop(buddies);
        assert_eq!(
            Profiles::open(&config.profiles).unwrap().get(b"alice"),
            Some(expected.clone())
        );
        let buddies = Buddies::open(&config.buddies).unwrap();
        assert_eq!(buddies.list(b"alice"), first);
        let both = vec![b"Bob".to_vec(), b"Carol".to_vec()];
        assert_eq!(buddies.add(b"Alice", &[b"Carol".to_vec()]).unwrap(), both);
        drop(buddies);
        assert_eq!(Buddies::open(&config.buddies).unwrap().list(b"alice"), both);
        assert_eq!(
            Profiles::open(&config.profiles).unwrap().get(b"alice"),
            Some(expected)
        );
        assert_eq!(std::fs::read(&config.profiles).unwrap(), original);
    }
}

#[test]
fn profile_saves_preserve_a_separately_configured_buddy_file() {
    for buddy_name in ["buddies.tsv", "records.tmp"] {
        let dir = tempfile::tempdir().unwrap();
        let config = configured(&dir, "records.profiles", buddy_name);
        let seed = dir.path().join("seed.tsv");
        let expected_buddies = vec![b"Bob".to_vec(), b"Carol".to_vec()];
        {
            let buddies = Buddies::open(&seed).unwrap();
            assert_eq!(
                buddies.add(b"Alice", &expected_buddies).unwrap(),
                expected_buddies
            );
        }
        std::fs::rename(&seed, &config.buddies).unwrap();
        let profiles = Profiles::open(&config.profiles).unwrap();
        let buddies = Buddies::open(&config.buddies).unwrap();
        assert_eq!(buddies.list(b"ALICE"), expected_buddies);
        let original = std::fs::read(&config.buddies).unwrap();
        let expected = profile();
        profiles.set(b"Alice", expected.clone()).unwrap();
        assert_eq!(profiles.get(b"alice"), Some(expected.clone()));
        assert_eq!(std::fs::read(&config.buddies).unwrap(), original);
        drop(profiles);
        drop(buddies);
        assert_eq!(
            Profiles::open(&config.profiles).unwrap().get(b"alice"),
            Some(expected.clone())
        );
        assert_eq!(
            Buddies::open(&config.buddies).unwrap().list(b"alice"),
            expected_buddies
        );
        let profiles = Profiles::open(&config.profiles).unwrap();
        let mut second = expected;
        second[8] = b"second quote".to_vec();
        profiles.set(b"Alice", second.clone()).unwrap();
        drop(profiles);
        assert_eq!(
            Profiles::open(&config.profiles).unwrap().get(b"alice"),
            Some(second)
        );
        assert_eq!(
            Buddies::open(&config.buddies).unwrap().list(b"alice"),
            expected_buddies
        );
        assert_eq!(std::fs::read(&config.buddies).unwrap(), original);
    }
}

#[test]
fn a_failed_profile_replacement_keeps_live_values_and_allows_retry() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profiles.tsv");
    let saved = dir.path().join("profiles.saved");
    let profiles = Profiles::open(&path).unwrap();
    let original = profile();
    profiles.set(b"Alice", original.clone()).unwrap();
    let original_bytes = std::fs::read(&path).unwrap();
    std::fs::rename(&path, &saved).unwrap();
    std::fs::create_dir(&path).unwrap();
    let mut changed = original.clone();
    changed[8] = b"updated quote".to_vec();
    assert!(profiles.set(b"Alice", changed.clone()).is_err());
    assert_eq!(profiles.get(b"alice"), Some(changed.clone()));
    assert_eq!(std::fs::read(&saved).unwrap(), original_bytes);
    assert_eq!(
        Profiles::open(&saved).unwrap().get(b"alice"),
        Some(original)
    );
    std::fs::remove_dir(&path).unwrap();
    std::fs::rename(&saved, &path).unwrap();
    profiles.set(b"Alice", changed.clone()).unwrap();
    drop(profiles);
    assert_eq!(Profiles::open(&path).unwrap().get(b"alice"), Some(changed));
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}
