use super::*;

const ID: &str = "fixture";

struct Fixture {
    root: tempfile::TempDir,
    settings: Settings,
    pm: ProcessManager,
    snapshot: VersionSnapshot,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let servers = root.path().join("servers");
        let settings = Settings {
            servers_dir: servers.to_string_lossy().into_owned(),
            ..Default::default()
        };
        let pm = ProcessManager::default();
        *pm.configuration.try_lock().unwrap() = Some(servers);
        let snapshot =
            VersionSnapshot::sample(&pm, &tokio::sync::Mutex::new(settings.clone())).unwrap();
        let fixture = Self {
            root,
            settings,
            pm,
            snapshot,
        };
        fs::create_dir_all(fixture.dir()).unwrap();
        fixture.write(&serde_json::json!({
            "id": ID, "name": "Fixture", "core": "fabric", "is_proxy": false,
            "mc_version": "1.20.4", "loader_version": "0.15.0", "java": 17,
            "jar": "server.jar", "created_at": "fixture", "min_ram": 512, "max_ram": 1024,
            "extension": {"nested": [1, true, null]}
        }));
        fixture
    }

    fn dir(&self) -> PathBuf {
        self.settings.server_folder(ID)
    }

    fn path(&self) -> PathBuf {
        manager::meta_path(&self.dir())
    }

    fn write(&self, value: &serde_json::Value) {
        fs::write(self.path(), serde_json::to_vec(value).unwrap()).unwrap();
    }

    fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&fs::read(self.path()).unwrap()).unwrap()
    }

    fn capture(&self) -> Result<VersionBaseline, String> {
        VersionBaseline::capture(&self.pm, &self.snapshot, ID)
    }

    fn proposal(&self) -> Arc<VersionIntent> {
        VersionIntent::new(self.capture().unwrap(), "1.21.1", Some("0.16.0".into())).unwrap()
    }
}

#[test]
fn read_only_snapshot_and_one_shot_target_survive_rechecks_without_writes() {
    let f = Fixture::new();
    for entry in [
        "server.jar",
        "world/level.dat",
        "plugins/fixture.jar",
        "mods/fixture.jar",
    ] {
        let path = f.dir().join(entry);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, entry.as_bytes()).unwrap();
    }
    fn snapshot(dir: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        let mut files = std::collections::BTreeMap::new();
        for item in fs::read_dir(dir).unwrap() {
            let path = item.unwrap().path();
            if path.is_dir() {
                files.extend(snapshot(&path));
            } else {
                let bytes = fs::read(&path).unwrap();
                files.insert(path, bytes);
            }
        }
        files
    }
    let before = snapshot(&f.dir());
    let proposal = f.proposal();
    let second = proposal.clone();
    let token = proposal.confirm().unwrap();
    assert!(second.confirm().is_err());
    drop(proposal);
    let source = token.intent().source().metadata();
    assert_eq!(source.core, "fabric");
    assert_eq!(source.mc_version, "1.20.4");
    assert_eq!(source.loader_version.as_deref(), Some("0.15.0"));
    assert_eq!(token.intent().target(), ("1.21.1", Some("0.16.0")));
    token.check_current(&f.pm, &f.settings).unwrap();
    token.check_current(&f.pm, &f.settings).unwrap();
    assert_eq!(snapshot(&f.dir()), before);
    assert!(!f.pm.has_operations());
}

#[test]
fn proposals_bind_the_same_core_and_exact_target_for_each_catalog_entry() {
    let f = Fixture::new();
    for core in provision::CORES {
        let mut value = f.json();
        let proxy = core == "velocity";
        let loader = catalog::needs_loader(core);
        value["core"] = core.into();
        value["is_proxy"] = proxy.into();
        value["mc_version"] = (if proxy { "3.3.0" } else { "1.20.4" }).into();
        value["loader_version"] = serde_json::json!(loader.then_some("old"));
        f.write(&value);
        let target = if proxy { "3.4.0" } else { "1.21.1" };
        let proposal =
            VersionIntent::new(f.capture().unwrap(), target, loader.then(|| "next".into()))
                .unwrap();
        let token = proposal.confirm().unwrap();
        token.check_current(&f.pm, &f.settings).unwrap();
        assert_eq!(token.intent().source().metadata().core, core);
        assert_eq!(token.intent().target(), (target, loader.then_some("next")));
        assert_eq!(f.json(), value);
    }
}

#[test]
fn drift_including_unknown_fields_retires_consent_even_after_bytes_return() {
    for (field, value) in [
        ("id", serde_json::json!("other")),
        ("core", serde_json::json!("quilt")),
        ("mc_version", serde_json::json!("1.20.6")),
        ("loader_version", serde_json::json!("0.15.1")),
        ("java", serde_json::json!(21)),
        ("extension", serde_json::json!({"nested": [1, false, null]})),
    ] {
        let f = Fixture::new();
        let token = f.proposal().confirm().unwrap();
        let before = fs::read(f.path()).unwrap();
        let mut changed = f.json();
        changed[field] = value;
        f.write(&changed);
        assert!(token.check_current(&f.pm, &f.settings).is_err(), "{field}");
        fs::write(f.path(), before).unwrap();
        assert_eq!(
            token.check_current(&f.pm, &f.settings).unwrap_err(),
            EXPIRED
        );
    }
}

#[test]
fn raw_fingerprint_includes_whitespace_and_nested_extensions() {
    let f = Fixture::new();
    let original = f.capture().unwrap();
    let mut raw = fs::read(f.path()).unwrap();
    raw.push(b'\n');
    fs::write(f.path(), &raw).unwrap();
    let formatted = f.capture().unwrap();
    assert_ne!(original.digest, formatted.digest);
    assert!(original.check_current(&f.pm, &f.settings).is_err());
    let mut edited = f.json();
    edited["extension"]["nested"][1] = false.into();
    f.write(&edited);
    assert_ne!(original.digest, f.capture().unwrap().digest);
}

#[test]
fn same_bytes_in_another_metadata_file_are_not_the_same_source() {
    let f = Fixture::new();
    let token = f.proposal().confirm().unwrap();
    let old = f.root.path().join("old.json");
    fs::rename(f.path(), &old).unwrap();
    fs::copy(&old, f.path()).unwrap();
    let fresh = f.capture().unwrap();
    let source = token.intent().source();
    assert_eq!(fresh.digest, source.digest);
    assert!(fresh.directory == source.directory);
    assert_ne!(fresh.pin.key, source.pin.key);
    assert!(token.check_current(&f.pm, &f.settings).is_err());
}

#[cfg(windows)]
#[test]
fn windows_same_bytes_hardlink_swap_checks_object_not_link_count() {
    let f = Fixture::new();
    let token = f.proposal().confirm().unwrap();
    let old = f.root.path().join("old.json");
    let replacement = f.root.path().join("replacement.json");
    fs::rename(f.path(), &old).unwrap();
    fs::copy(&old, &replacement).unwrap();
    // A real hard link needs no symlink privilege. A failed setup must fail
    // this test rather than being counted as a stale-identity rejection.
    fs::hard_link(&replacement, f.path()).unwrap();
    let fresh = f.capture().unwrap();
    let source = token.intent().source();
    assert_eq!(fresh.digest, source.digest);
    assert_eq!(source.pin.key, MetadataPin::open(&old).unwrap().key);
    assert_eq!(fresh.pin.key, MetadataPin::open(&replacement).unwrap().key);
    assert_ne!(source.pin.key, fresh.pin.key);
    assert_eq!(token.check_current(&f.pm, &f.settings).unwrap_err(), STALE);
    fresh.check_current(&f.pm, &f.settings).unwrap();
}

#[test]
fn replacing_only_the_leaf_or_parent_invalidates_the_directory_pin() {
    for parent in [false, true] {
        let f = Fixture::new();
        let token = f.proposal().confirm().unwrap();
        // Keep the original metadata file, and in the parent case the original
        // leaf too. Move the children out first so only empty dirs are renamed.
        let saved = f.root.path().join("saved.json");
        fs::rename(f.path(), &saved).unwrap();
        let moved = f.root.path().join("moved");
        fs::rename(f.dir(), &moved).unwrap();
        if parent {
            let servers = f.settings.servers_dir();
            fs::rename(&servers, f.root.path().join("retired")).unwrap();
            fs::create_dir(&servers).unwrap();
            fs::rename(moved, f.dir()).unwrap();
        } else {
            fs::create_dir(f.dir()).unwrap();
        }
        fs::rename(saved, f.path()).unwrap();
        let fresh = f.capture().unwrap();
        let source = token.intent().source();
        assert_eq!(fresh.digest, source.digest);
        assert!(source.directory != fresh.directory);
        assert!(source.directory.recheck(&f.settings, ID).is_err());
        assert!(token.check_current(&f.pm, &f.settings).is_err());
    }
}

#[test]
fn settings_aba_and_wrong_epoch_owner_reject_identical_paths() {
    let f = Fixture::new();
    let token = f.proposal().confirm().unwrap();
    let other = ProcessManager::default();
    *other.configuration.try_lock().unwrap() = Some(f.settings.servers_dir());
    assert!(VersionBaseline::capture(&other, &f.snapshot, ID).is_err());
    assert!(token
        .intent()
        .source()
        .check_current(&other, &f.settings)
        .is_err());
    for path in [f.root.path().join("elsewhere"), f.settings.servers_dir()] {
        let mut configured = f.pm.configuration.try_lock().unwrap();
        *configured = Some(path);
        f.pm.directory_epoch.fetch_add(1, Ordering::AcqRel);
    }
    assert!(f.capture().is_err());
    assert!(token.check_current(&f.pm, &f.settings).is_err());
    let fresh =
        VersionSnapshot::sample(&f.pm, &tokio::sync::Mutex::new(f.settings.clone())).unwrap();
    VersionBaseline::capture(&f.pm, &fresh, ID).unwrap();
}

#[test]
fn sampling_needs_both_committed_settings_and_configuration_at_once() {
    let f = Fixture::new();
    let committed = tokio::sync::Mutex::new(f.settings.clone());
    {
        let _settings = committed.try_lock().unwrap();
        assert!(VersionSnapshot::sample(&f.pm, &committed).is_err());
    }
    {
        let _configuration = f.pm.configuration.try_lock().unwrap();
        assert!(VersionSnapshot::sample(&f.pm, &committed).is_err());
    }
    let current = VersionSnapshot::sample(&f.pm, &committed).unwrap();
    committed.try_lock().unwrap().servers_dir =
        f.root.path().join("other").to_string_lossy().into();
    assert!(VersionSnapshot::sample(&f.pm, &committed).is_err());
    assert_eq!(current.settings.servers_dir(), f.settings.servers_dir());
}

#[test]
fn configuration_must_be_available_and_match_the_captured_root() {
    let f = Fixture::new();
    let token = f.proposal().confirm().unwrap();
    {
        let mut guard = f.pm.configuration.try_lock().unwrap();
        assert!(f.capture().is_err());
        *guard = None;
    }
    assert!(f.capture().is_err());
    *f.pm.configuration.try_lock().unwrap() = Some(f.root.path().join("other"));
    assert!(token.check_current(&f.pm, &f.settings).is_err());
    *f.pm.configuration.try_lock().unwrap() = Some(f.settings.servers_dir());
    assert_eq!(
        token.check_current(&f.pm, &f.settings).unwrap_err(),
        EXPIRED
    );
}

#[test]
fn cancellation_before_and_after_confirmation_and_quit_fail_closed() {
    let f = Fixture::new();
    let first = f.proposal();
    first.cancel();
    assert!(first.confirm().is_err());
    let next = f.proposal();
    let token = next.confirm().unwrap();
    next.cancel();
    assert!(token.check_current(&f.pm, &f.settings).is_err());
    assert!(next.confirm().is_err());
    let last = f.proposal().confirm().unwrap();
    f.pm.quitting.store(true, Ordering::Release);
    assert!(last.check_current(&f.pm, &f.settings).is_err());
    assert!(f.capture().is_err());
}

#[test]
fn competing_confirmations_issue_one_token_and_never_revive_cancelled_consent() {
    use std::sync::mpsc;

    let f = Fixture::new();
    for (cancel_first, race_cancel) in [(false, false), (true, false), (false, true)] {
        let proposal = f.proposal();
        let (ready, waiting) = mpsc::channel();
        let mut release = Vec::new();
        let mut workers = Vec::new();
        // Two real confirm callers, plus an optional racing canceller. Each
        // waits for its own release; nobody runs before all report ready.
        for cancel in [false, false]
            .into_iter()
            .chain(race_cancel.then_some(true))
        {
            let (start, go) = mpsc::channel();
            release.push(start);
            let ready = ready.clone();
            let proposal = proposal.clone();
            workers.push(std::thread::spawn(move || {
                ready.send(()).unwrap();
                go.recv().unwrap();
                if cancel {
                    proposal.cancel();
                    None
                } else {
                    proposal.confirm().ok()
                }
            }));
        }
        drop(ready);
        for _ in &workers {
            waiting.recv().unwrap();
        }
        if cancel_first {
            proposal.cancel();
        }
        for start in release {
            start.send(()).unwrap();
        }
        let tokens: Vec<_> = workers
            .into_iter()
            .filter_map(|w| w.join().unwrap())
            .collect();
        if cancel_first {
            assert!(tokens.is_empty());
        } else if race_cancel {
            // Both atomic orderings are legal; cancellation is terminal.
            assert!(tokens.len() <= 1);
            for token in tokens {
                assert_eq!(
                    token.check_current(&f.pm, &f.settings).unwrap_err(),
                    EXPIRED
                );
            }
        } else {
            assert_eq!(tokens.len(), 1);
            tokens[0].check_current(&f.pm, &f.settings).unwrap();
        }
        assert!(proposal.confirm().is_err());
    }
}

#[test]
fn cancellation_after_successful_file_observation_wins_before_final_state_check() {
    use std::sync::mpsc;

    let f = Fixture::new();
    let proposal = f.proposal();
    let token = proposal.confirm().unwrap();
    let (observed, ready) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    let pm = f.pm.clone();
    let settings = f.settings.clone();
    let worker = std::thread::spawn(move || {
        token.check_with(&pm, &settings, || {
            observed.send(()).unwrap();
            resume.recv().unwrap();
        })
    });
    ready.recv().unwrap();
    proposal.cancel();
    release.send(()).unwrap();
    assert_eq!(worker.join().unwrap().unwrap_err(), EXPIRED);
    assert!(proposal.confirm().is_err());
}

#[test]
fn invalid_targets_ambiguous_metadata_and_oversized_input_are_rejected() {
    let f = Fixture::new();
    assert!(VersionIntent::new(f.capture().unwrap(), "1.21.1", None).is_err());
    assert!(VersionIntent::new(f.capture().unwrap(), "../bad", Some("0.16.0".into())).is_err());
    let mut proxy = f.json();
    proxy["core"] = "velocity".into();
    proxy["loader_version"] = serde_json::Value::Null;
    f.write(&proxy);
    assert!(f.capture().is_err());
    proxy["is_proxy"] = true.into();
    proxy["mc_version"] = "3.3.0".into();
    f.write(&proxy);
    assert!(VersionIntent::new(f.capture().unwrap(), "3.4.0", Some("bad".into())).is_err());
    let velocity = VersionIntent::new(f.capture().unwrap(), "3.4.0", None).unwrap();
    assert_eq!(velocity.target(), ("3.4.0", None));
    let raw = serde_json::to_string(&proxy).unwrap();
    let duplicate = raw.replace("\"nested\":", "\"nested\":0,\"nested\":");
    assert_ne!(duplicate, raw);
    fs::write(f.path(), duplicate).unwrap();
    assert!(f.capture().is_err());
    let mut oversized = raw.into_bytes();
    oversized.resize(METADATA_LIMIT as usize + 1, b' ');
    fs::write(f.path(), oversized).unwrap();
    assert!(f.capture().is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn metadata_symlinks_and_hardlinks_are_not_accepted() {
    let f = Fixture::new();
    let token = f.proposal().confirm().unwrap();
    let real = f.root.path().join("real.json");
    fs::rename(f.path(), &real).unwrap();
    std::os::unix::fs::symlink(&real, f.path()).unwrap();
    assert!(f.capture().is_err());
    assert!(token.check_current(&f.pm, &f.settings).is_err());
    fs::remove_file(f.path()).unwrap();
    fs::hard_link(real, f.path()).unwrap();
    assert!(f.capture().is_err());
}
