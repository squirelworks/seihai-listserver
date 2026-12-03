//! Listening sockets and one thread per link.

use crate::accounts::{Accounts, FailLimit, GuessKind};
use crate::buddies::Buddies;
use crate::config::Config;
use crate::links::Links;
use crate::machines::Machines;
use crate::profiles::Profiles;
use crate::state::Servers;
use crate::store::Store;
use seihai_core::protocol::seclogin::{self, ServerIdentity};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime};

/// Channel names each player (gserver link id, player id) is in.
pub type Channels = BTreeMap<(u64, u16), BTreeSet<Vec<u8>>>;

/// What every link thread shares.
pub struct Shared {
    settings: RwLock<Config>,
    accounts_cell: RwLock<Arc<Accounts>>,
    pub servers: Servers,
    /// This listserver's secure-login key; `None` when secure logins are off.
    identity_cell: RwLock<Option<ServerIdentity>>,
    fails: FailLimit,
    /// The machines table; `None` when `machines` is empty (no PC ids).
    pub machines: Option<Machines>,
    /// Every gserver link's outbox, for pushes between gservers.
    pub links: Links,
    /// Player profiles (`GETPROF` / `SETPROF`).
    pub profiles: Profiles,
    /// Buddy lists.
    pub buddies: Buddies,
    /// Channel (`irc`) membership by gserver link and player id.
    pub channels: Mutex<Channels>,
    open: AtomicUsize,
    next_id: AtomicU64,
    /// Config file to read again on reload. `None` when started from defaults.
    config_path: Mutex<Option<PathBuf>>,
    reload_flag: Arc<AtomicBool>,
}

/// A started listserver.
pub struct Running {
    /// Where gservers register.
    pub gserver_addr: SocketAddr,
    /// Where clients ask for the list, in `client_ports` order.
    pub client_addrs: Vec<SocketAddr>,
    pub shared: Arc<Shared>,
}

impl Running {
    /// Read the config file again and apply it. The listeners stay on the
    /// address and ports they already bound.
    pub fn reload(&self) -> Result<(), String> {
        if self
            .shared
            .config_path
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_none()
        {
            return Err("no config file to reload".into());
        }
        self.shared.reload_file()
    }
}

impl Shared {
    /// A copy of the settings, so a reload can replace them without holding
    /// the lock across a login check.
    pub fn config(&self) -> Config {
        self.settings
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn accounts(&self) -> Arc<Accounts> {
        Arc::clone(&self.accounts_cell.read().unwrap_or_else(|e| e.into_inner()))
    }

    pub(crate) fn identity(&self) -> std::sync::RwLockReadGuard<'_, Option<ServerIdentity>> {
        self.identity_cell.read().unwrap_or_else(|e| e.into_inner())
    }

    /// `None` when the login is allowed, else the error text. Over the
    /// failure cap, the password is not checked.
    pub fn check_login(
        &self,
        kind: GuessKind,
        peer: Option<IpAddr>,
        account: &[u8],
        password: &[u8],
    ) -> Option<&'static [u8]> {
        let cfg = self.config();
        let (limit, window) = (cfg.login_fail_limit, cfg.login_fail_window());
        if self.fails.blocked(kind, peer, limit, window) {
            return Some(crate::accounts::TOO_MANY);
        }
        let err = self.accounts().check(account, password);
        if err.is_some() {
            self.fails.record(kind, peer, limit, window);
        }
        err
    }

    fn reload_file(&self) -> Result<(), String> {
        let path = self
            .config_path
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Some(path) = path else {
            return Ok(());
        };
        let cfg = Config::load(&path)?;
        self.apply(cfg)?;
        log!("reloaded config from {}", path.display());
        Ok(())
    }

    /// Swap in `cfg`. Bind address and ports that differ are kept, because
    /// the listeners are already up. A missing secure-login key is an error
    /// and changes nothing (reload does not mint a key).
    fn apply(&self, mut cfg: Config) -> Result<(), String> {
        let old = self.config();
        if cfg.bind != old.bind
            || cfg.gserver_port != old.gserver_port
            || cfg.client_ports != old.client_ports
        {
            log!(
                "reload: bind and ports stay {} gserver {} clients {:?} until a restart",
                old.bind,
                old.gserver_port,
                old.client_ports
            );
            cfg.bind.clone_from(&old.bind);
            cfg.gserver_port = old.gserver_port;
            cfg.client_ports.clone_from(&old.client_ports);
        }
        for (key, new, old) in [
            ("profiles", &mut cfg.profiles, &old.profiles),
            ("buddies", &mut cfg.buddies, &old.buddies),
            ("data", &mut cfg.data, &old.data),
        ] {
            if new != old {
                log!("reload: {key} stays {} until a restart", old.display());
                new.clone_from(old);
            }
        }
        if cfg.machines != old.machines {
            log!(
                "reload: machines stays {} until a restart",
                old.machines.display()
            );
            cfg.machines.clone_from(&old.machines);
        }
        let accounts = Accounts::new(&cfg.accounts)?;
        let identity = load_identity_existing(&cfg.secure_login_key)?;
        if cfg.log_file != old.log_file && !cfg.log_file.as_os_str().is_empty() {
            crate::log::open(&cfg.log_file)
                .map_err(|e| format!("{}: {e}", cfg.log_file.display()))?;
        }
        let old_pk = self.identity().as_ref().map(ServerIdentity::public_key);
        let new_pk = identity.as_ref().map(ServerIdentity::public_key);
        *self
            .accounts_cell
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Arc::new(accounts);
        *self
            .identity_cell
            .write()
            .unwrap_or_else(|e| e.into_inner()) = identity;
        if old_pk != new_pk {
            match &new_pk {
                Some(pk) => log!(
                    "secure login key now {}, fingerprint {}",
                    seclogin::encode_key(pk),
                    seclogin::fingerprint(pk)
                ),
                None => log!("secure login (SEI00001): off"),
            }
        }
        if cfg.log_file != old.log_file && cfg.log_file.as_os_str().is_empty() {
            crate::log::close();
        }
        let n = cfg.gservers.len();
        let cap = if cfg.login_fail_limit == 0 || cfg.login_fail_window_secs == 0 {
            "no cap".to_string()
        } else {
            format!(
                "{} per {}s per address",
                cfg.login_fail_limit, cfg.login_fail_window_secs
            )
        };
        *self.settings.write().unwrap_or_else(|e| e.into_inner()) = cfg;
        log!("reload applied: gserver allow-list {n} entries, login failures {cap}");
        Ok(())
    }
}

/// `key-fingerprint`'s answer. `Ok(None)` means the arguments are wrong.
/// A missing key file is an error; it is not created.
pub fn fingerprint_command(args: &[String]) -> Result<Option<String>, String> {
    let path = match args {
        [] => PathBuf::from("seihai-login.key"),
        [flag, file] if flag == "--config" => {
            let cfg = Config::load(Path::new(file))?;
            if cfg.secure_login_key.as_os_str().is_empty() {
                return Err("secure_login_key is empty".into());
            }
            cfg.secure_login_key
        }
        [file] => PathBuf::from(file),
        _ => return Ok(None),
    };
    Ok(Some(login_key_lines(&path)?))
}

/// The public key text and fingerprint of the key file at `path`.
/// The file is not created, and the seed is not printed.
pub fn login_key_lines(path: &Path) -> Result<String, String> {
    let id = read_login_key(path)?;
    let pk = id.public_key();
    Ok(format!(
        "key {}\nfingerprint {}\n",
        seclogin::encode_key(&pk),
        seclogin::fingerprint(&pk)
    ))
}

fn read_login_key(path: &Path) -> Result<ServerIdentity, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let seed = seclogin::decode_key(&text)
        .ok_or_else(|| format!("{}: not a secure-login key", path.display()))?;
    Ok(ServerIdentity::from_seed(&seed))
}

fn load_identity_existing(path: &Path) -> Result<Option<ServerIdentity>, String> {
    if path.as_os_str().is_empty() {
        Ok(None)
    } else {
        Ok(Some(read_login_key(path)?))
    }
}

/// Bind every port and start accepting links in background threads.
/// A port of 0 picks a free one (for tests).
pub fn start(config: Config) -> Result<Running, String> {
    start_at(config, None)
}

/// [`start`], and remember `config_path` so a later reload reads that file.
/// On Unix, SIGHUP reloads it too. The file is also read again when its
/// modification time changes.
pub fn start_at(config: Config, config_path: Option<PathBuf>) -> Result<Running, String> {
    let accounts = Accounts::new(&config.accounts)?;
    let identity = if config.secure_login_key.as_os_str().is_empty() {
        log!("secure login (SEI00001): off");
        None
    } else {
        let path = &config.secure_login_key;
        let (id, created) = ServerIdentity::load_or_create(path)
            .map_err(|e| format!("secure login key {}: {e}", path.display()))?;
        log!(
            "secure login (SEI00001): {} key {}, fingerprint {}",
            if created { "made a new" } else { "loaded" },
            seclogin::encode_key(&id.public_key()),
            seclogin::fingerprint(&id.public_key())
        );
        Some(id)
    };
    let machines = if config.machines.as_os_str().is_empty() {
        log!("pc ids: off");
        None
    } else {
        let m = Machines::open(&config.machines)?;
        let (n, digests) = m.counts();
        log!(
            "pc ids: {} machines, {digests} machine digests in {}",
            n,
            config.machines.display()
        );
        Some(m)
    };
    let (profiles, buddies) = open_profiles_and_buddies(&config)?;
    let bind = |port: u16| {
        TcpListener::bind((config.bind.as_str(), port))
            .map_err(|e| format!("cannot listen on {}:{port}: {e}", config.bind))
    };
    let gserver = bind(config.gserver_port)?;
    let clients = config
        .client_ports
        .iter()
        .map(|&p| bind(p))
        .collect::<Result<Vec<_>, _>>()?;
    let addr = |l: &TcpListener| l.local_addr().map_err(|e| e.to_string());
    let gserver_addr = addr(&gserver)?;
    let client_addrs = clients.iter().map(addr).collect::<Result<Vec<_>, _>>()?;

    let reload_flag = Arc::new(AtomicBool::new(false));
    let shared = Arc::new(Shared {
        settings: RwLock::new(config),
        accounts_cell: RwLock::new(Arc::new(accounts)),
        servers: Servers::default(),
        identity_cell: RwLock::new(identity),
        fails: FailLimit::default(),
        machines,
        links: Links::default(),
        profiles,
        buddies,
        channels: Mutex::new(BTreeMap::new()),
        open: AtomicUsize::new(0),
        next_id: AtomicU64::new(1),
        config_path: Mutex::new(config_path),
        reload_flag: Arc::clone(&reload_flag),
    });
    log!(
        "listening on {gserver_addr} for gservers and {} for clients; accounts: {}",
        client_addrs
            .iter()
            .map(|a| a.to_string())
            .collect::<Vec<_>>()
            .join(", "),
        shared.accounts().describe()
    );
    let cfg = shared.config();
    if cfg.gservers.is_empty() {
        log!("gserver allow-list: off");
    } else {
        log!("gserver allow-list: {} entries", cfg.gservers.len());
    }
    if cfg.login_fail_limit == 0 || cfg.login_fail_window_secs == 0 {
        log!("login failures: no cap");
    } else {
        log!(
            "login failures: {} per {}s per address",
            cfg.login_fail_limit,
            cfg.login_fail_window_secs
        );
    }
    if cfg.silent_list_after_ms == 0 {
        log!("silent list (shape S): off");
    } else {
        log!(
            "silent list (shape S): after {} ms",
            cfg.silent_list_after_ms
        );
    }
    if cfg.gserver_ping_secs == 0 {
        log!("gserver ping: off");
    } else {
        log!("gserver ping: every {}s", cfg.gserver_ping_secs);
    }

    arm_reload(&reload_flag);
    spawn_housekeeping(Arc::clone(&shared));
    spawn_accept(gserver, Arc::clone(&shared), |s, id, _port, shared| {
        crate::gserver::serve(s, id, shared)
    });
    for l in clients {
        spawn_accept(l, Arc::clone(&shared), crate::client::serve);
    }
    Ok(Running {
        gserver_addr,
        client_addrs,
        shared,
    })
}

fn spawn_housekeeping(shared: Arc<Shared>) {
    std::thread::Builder::new()
        .name("reload".into())
        .spawn(move || {
            let path = shared
                .config_path
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let mut seen = path.as_deref().and_then(mtime);
            let mut last_status = Instant::now();
            let mut last_counts = Instant::now();
            let mut last_ping = Instant::now();
            let mut counts = crate::gserver::Counts::default();
            loop {
                std::thread::sleep(Duration::from_millis(200));
                if shared.reload_flag.swap(false, Ordering::AcqRel) {
                    if let Err(e) = shared.reload_file() {
                        log!("reload: {e}");
                    }
                    let path = shared
                        .config_path
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone();
                    seen = path.as_deref().and_then(mtime);
                }
                let path = shared
                    .config_path
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                if let Some(path) = path.as_deref() {
                    if let Some(t) = mtime(path) {
                        if seen != Some(t) {
                            seen = Some(t);
                            if let Err(e) = shared.reload_file() {
                                log!("reload: {e}");
                            }
                        }
                    }
                }
                if last_counts.elapsed() >= Duration::from_secs(1) {
                    crate::gserver::push_counts(&shared, &mut counts);
                    last_counts = Instant::now();
                }
                let ping_secs = shared.config().gserver_ping_secs;
                if ping_secs > 0 && last_ping.elapsed() >= Duration::from_secs(ping_secs) {
                    crate::gserver::push_pings(&shared);
                    last_ping = Instant::now();
                }
                let secs = shared.config().status_log_secs;
                if secs > 0 && last_status.elapsed() >= Duration::from_secs(secs) {
                    log!("{}", shared.servers.status_line());
                    last_status = Instant::now();
                }
            }
        })
        .ok();
}

fn mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

#[cfg(unix)]
fn arm_reload(flag: &Arc<AtomicBool>) {
    if let Err(e) = signal_hook::flag::register(signal_hook::consts::SIGHUP, Arc::clone(flag)) {
        log!("SIGHUP reload not armed: {e}");
    }
}

#[cfg(not(unix))]
fn arm_reload(_flag: &Arc<AtomicBool>) {}

fn spawn_accept(
    listener: TcpListener,
    shared: Arc<Shared>,
    serve: fn(TcpStream, u64, u16, &Shared),
) {
    let port = listener.local_addr().map_or(0, |a| a.port());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let stream = match stream {
                Ok(s) => s,
                Err(e) => {
                    log!("accept on {port}: {e}");
                    if is_fatal(&e) {
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                    continue;
                }
            };
            let max = shared.config().max_connections;
            if shared.open.fetch_add(1, Ordering::SeqCst) >= max {
                shared.open.fetch_sub(1, Ordering::SeqCst);
                log!("refused a link on {port}: {max} links already open");
                continue;
            }
            let id = shared.next_id.fetch_add(1, Ordering::Relaxed);
            let link = Arc::clone(&shared);
            let spawned = std::thread::Builder::new()
                .name(format!("link-{id}"))
                .spawn(move || {
                    let _ = stream.set_nodelay(true);
                    serve(stream, id, port, &link);
                    link.open.fetch_sub(1, Ordering::SeqCst);
                });
            if let Err(e) = spawned {
                shared.open.fetch_sub(1, Ordering::SeqCst);
                log!("cannot start a thread for link {id}: {e}");
            }
        }
    });
}

/// Errors such as running out of file handles, where accepting again at
/// once would spin.
fn is_fatal(e: &io::Error) -> bool {
    !matches!(
        e.kind(),
        io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::Interrupted
    )
}

/// Profiles and buddy lists: in the `data` store when it is set, otherwise
/// in their own text files or in memory.
fn open_profiles_and_buddies(config: &Config) -> Result<(Profiles, Buddies), String> {
    if config.data.as_os_str().is_empty() {
        let profiles = Profiles::open(&config.profiles)?;
        let buddies = Buddies::open(&config.buddies)?;
        for (what, path) in [("profiles", &config.profiles), ("buddies", &config.buddies)] {
            if path.as_os_str().is_empty() {
                log!("{what}: in memory");
            } else {
                log!("{what}: {}", path.display());
            }
        }
        return Ok((profiles, buddies));
    }
    let store = Arc::new(Store::open(&config.data)?);
    let (profiles, p_in) = Profiles::with_store(Arc::clone(&store), &config.profiles)?;
    let (buddies, b_in) = Buddies::with_store(store, &config.buddies)?;
    for (what, file, n) in [
        ("profiles", &config.profiles, p_in),
        ("buddies", &config.buddies, b_in),
    ] {
        if let Some(n) = n {
            log!(
                "data: imported {n} {what} from {} (once; that file is no longer used)",
                file.display()
            );
        }
    }
    log!(
        "data: {} ({} profiles, {} buddy lists)",
        config.data.display(),
        profiles.len(),
        buddies.len()
    );
    Ok((profiles, buddies))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_key_lines_print_the_public_key_and_not_the_seed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("seihai-login.key");
        let (id, created) = ServerIdentity::load_or_create(&path).unwrap();
        assert!(created);
        let text = login_key_lines(&path).unwrap();
        let pk = id.public_key();
        assert!(text.contains(&seclogin::encode_key(&pk)));
        assert!(text.contains(&seclogin::fingerprint(&pk)));
        let seed = std::fs::read_to_string(&path).unwrap();
        let seed = seed.trim();
        assert!(!seed.is_empty());
        assert!(!text.contains(seed), "the seed must not be printed");
        assert!(login_key_lines(dir.path().join("missing").as_path()).is_err());

        let printed = fingerprint_command(&[path.display().to_string()])
            .unwrap()
            .unwrap();
        assert_eq!(printed, text);
        let cfg_path = dir.path().join("list.toml");
        let key = path.display().to_string().replace('\\', "/");
        std::fs::write(&cfg_path, format!("secure_login_key = \"{key}\"\n")).unwrap();
        let via_cfg = fingerprint_command(&["--config".into(), cfg_path.display().to_string()])
            .unwrap()
            .unwrap();
        assert!(via_cfg.contains(&seclogin::fingerprint(&pk)));
        assert!(
            fingerprint_command(&["too".into(), "many".into(), "args".into()])
                .unwrap()
                .is_none()
        );
        let default_key = PathBuf::from("seihai-login.key");
        if !default_key.exists() {
            assert!(fingerprint_command(&[]).is_err());
            assert!(
                !default_key.exists(),
                "key-fingerprint does not create a missing key"
            );
        }
        std::fs::write(dir.path().join("off.toml"), "secure_login_key = \"\"\n").unwrap();
        assert!(fingerprint_command(&[
            "--config".into(),
            dir.path().join("off.toml").display().to_string()
        ])
        .is_err());
    }

    #[test]
    fn reload_without_a_file_is_an_error() {
        let cfg = Config {
            gserver_port: 0,
            client_ports: vec![0],
            secure_login_key: PathBuf::new(),
            status_log_secs: 0,
            ..Config::default()
        };
        let run = start(cfg).unwrap();
        assert!(run.reload().is_err());
    }

    #[test]
    fn storage_paths_stay_on_reload_and_change_on_fresh_startup() {
        for sqlite in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("list.toml");
            std::fs::write(dir.path().join("accounts.txt"), "").unwrap();
            let config_text = |tag: &str, limit: u32| {
                format!(
                "accounts = \"accounts.txt\"\nsecure_login_key = \"\"\nlog_file = \"\"\nmachines = \"\"\nprofiles = \"{tag}.profiles\"\nbuddies = \"{tag}.buddies\"\ndata = \"{}\"\nlogin_fail_limit = {limit}\n",
                if sqlite { format!("{tag}.sqlite") } else { String::new() }
            )
            };
            let profile = |tag: &str| std::array::from_fn(|i| format!("{tag}-{i}").into_bytes());
            std::fs::write(&path, config_text("a", 3)).unwrap();
            let a = Config::load(&path).unwrap();
            assert_eq!(a.profiles, dir.path().join("a.profiles"));
            assert_eq!(a.buddies, dir.path().join("a.buddies"));
            if sqlite {
                assert_eq!(a.data, dir.path().join("a.sqlite"));
            }
            let (profiles, buddies) = open_profiles_and_buddies(&a).unwrap();
            profiles.set(b"Alice", profile("a")).unwrap();
            buddies
                .add(b"Alice", &[b"Bob".to_vec(), b"Carol".to_vec()])
                .unwrap();
            let shared = Shared {
                settings: RwLock::new(a.clone()),
                accounts_cell: RwLock::new(Arc::new(Accounts::new(&a.accounts).unwrap())),
                servers: Servers::default(),
                identity_cell: RwLock::new(None),
                fails: FailLimit::default(),
                machines: None,
                links: Links::default(),
                profiles,
                buddies,
                channels: Mutex::new(BTreeMap::new()),
                open: AtomicUsize::new(0),
                next_id: AtomicU64::new(1),
                config_path: Mutex::new(Some(path.clone())),
                reload_flag: Arc::new(AtomicBool::new(false)),
            };
            std::fs::write(&path, config_text("b", 9)).unwrap();
            let b = Config::load(&path).unwrap();
            assert_eq!(b.profiles, dir.path().join("b.profiles"));
            assert_eq!(b.buddies, dir.path().join("b.buddies"));
            if sqlite {
                assert_eq!(b.data, dir.path().join("b.sqlite"));
            }
            // Authored B sources exist, but reload must neither import nor alter them.
            {
                let p = Profiles::open(&b.profiles).unwrap();
                let bs = Buddies::open(&b.buddies).unwrap();
                p.set(b"Alice", profile("b")).unwrap();
                bs.add(b"Alice", &[b"Dora".to_vec(), b"Eve".to_vec()])
                    .unwrap();
            }
            let b_profile_bytes = std::fs::read(&b.profiles).unwrap();
            let b_buddy_bytes = std::fs::read(&b.buddies).unwrap();
            assert!(!dir.path().join("b.sqlite").exists());
            let edited_config = std::fs::read(&path).unwrap();
            for failure in ["missing", "directory", "malformed"] {
                std::fs::remove_file(&path).unwrap();
                match failure {
                    "missing" => {}
                    "directory" => std::fs::create_dir(&path).unwrap(),
                    "malformed" => std::fs::write(&path, "not valid TOML = [").unwrap(),
                    _ => unreachable!(),
                }
                assert!(shared.reload_file().is_err(), "{failure}, sqlite={sqlite}");
                let kept = shared.config();
                assert_eq!(kept.login_fail_limit, 3, "{failure}");
                assert_eq!(kept.profiles, a.profiles, "{failure}");
                assert_eq!(kept.buddies, a.buddies, "{failure}");
                assert_eq!(kept.data, a.data, "{failure}");
                assert_eq!(shared.profiles.get(b"ALICE"), Some(profile("a")));
                assert_eq!(
                    shared.buddies.list(b"alice"),
                    [b"Bob".to_vec(), b"Carol".to_vec()]
                );
                assert_eq!(std::fs::read(&b.profiles).unwrap(), b_profile_bytes);
                assert_eq!(std::fs::read(&b.buddies).unwrap(), b_buddy_bytes);
                assert!(!dir.path().join("b.sqlite").exists());
                if failure == "directory" {
                    std::fs::remove_dir(&path).unwrap();
                }
                std::fs::write(&path, &edited_config).unwrap();
            }
            // The same live store can reload successfully after the file is repaired.
            shared.reload_file().unwrap();
            let active = shared.config();
            assert_eq!(active.profiles, a.profiles);
            assert_eq!(active.buddies, a.buddies);
            assert_eq!(active.data, a.data);
            assert_eq!(active.login_fail_limit, 9);
            assert_eq!(shared.profiles.get(b"ALICE"), Some(profile("a")));
            assert_eq!(
                shared.buddies.list(b"alice"),
                [b"Bob".to_vec(), b"Carol".to_vec()]
            );
            shared
                .profiles
                .set(b"Alice", profile("after reload"))
                .unwrap();
            shared.buddies.add(b"Alice", &[b"Later".to_vec()]).unwrap();
            assert_eq!(std::fs::read(&b.profiles).unwrap(), b_profile_bytes);
            assert_eq!(std::fs::read(&b.buddies).unwrap(), b_buddy_bytes);
            assert!(!dir.path().join("b.sqlite").exists());
            drop(shared);
            {
                let (p, bs) = open_profiles_and_buddies(&a).unwrap();
                assert_eq!(p.get(b"alice"), Some(profile("after reload")));
                assert_eq!(
                    bs.list(b"Alice"),
                    [b"Bob".to_vec(), b"Carol".to_vec(), b"Later".to_vec()]
                );
            }
            // Fresh startup uses the edited TOML, not the retained runtime config.
            let restarted = Config::load(&path).unwrap();
            let (p, bs) = open_profiles_and_buddies(&restarted).unwrap();
            assert_eq!(p.get(b"Alice"), Some(profile("b")));
            assert_eq!(bs.list(b"alice"), [b"Dora".to_vec(), b"Eve".to_vec()]);
            assert_eq!(dir.path().join("b.sqlite").exists(), sqlite);
            drop((p, bs));
            let (p, bs) = open_profiles_and_buddies(&a).unwrap();
            assert_eq!(p.get(b"Alice"), Some(profile("after reload")));
            assert_eq!(
                bs.list(b"Alice"),
                [b"Bob".to_vec(), b"Carol".to_vec(), b"Later".to_vec()]
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn sighup_sets_a_reload_flag() {
        let flag = Arc::new(AtomicBool::new(false));
        signal_hook::flag::register(signal_hook::consts::SIGHUP, Arc::clone(&flag)).unwrap();
        // The handler only stores `true`. It does not stop the process.
        signal_hook::low_level::raise(signal_hook::consts::SIGHUP).unwrap();
        assert!(flag.load(Ordering::SeqCst));
    }
}
