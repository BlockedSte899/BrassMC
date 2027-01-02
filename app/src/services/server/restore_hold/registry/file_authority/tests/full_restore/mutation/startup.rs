//! Headless pre-publication fixture, not the shipped settings loader.
use super::{selection::Routes, *};
use crate::services::server::restore_hold::MAX_RECORD;

const SETTINGS: &str = "settings.json";
const BAD_SETTINGS: &str = "Invalid startup fixture settings";

mod registered;

#[derive(serde::Deserialize)]
struct Selection {
    // Required even though Settings itself permits missing fields.
    servers_dir: String,
}

fn activate(
    config: &File,
    routes: Arc<Routes>,
) -> Result<(Arc<CoreState>, Arc<start::Probe>), String> {
    let store = Store::new(config).map_err(|e| format!("Startup fixture settings: {e}"))?;
    let (raw, _) = store
        .read_bytes(&store.anchored_dir().join(SETTINGS))
        .map_err(|e| format!("Startup fixture settings: {e}"))?;
    let selection: Selection = serde_json::from_slice(&raw).map_err(|_| BAD_SETTINGS)?;
    let settings = serde_json::from_slice::<Settings>(&raw)
        .map_err(|_| BAD_SETTINGS)?
        .validated()?;
    // Normal validation trims the path; it must not turn a different
    // spelling into a registered activation request.
    if settings.servers_dir != selection.servers_dir {
        return Err(unknown(HoldError::WrongBinding));
    }
    let selected = settings.servers_dir();
    let registered = routes.route(&selected)?;
    let pin = routes.check_provision(&selected)?;
    let start = start::Probe::registered(
        registered.base.clone(),
        registered.index,
        registered.witness,
        None,
    );
    let mut core = CoreState::new(settings);
    core.process.restore_start_probe = Some(start.clone());
    core.process.restore_mutation_probe = Some(routes);
    pin.check_root(&selected)?;
    // No boot or backup work has been scheduled. Later operations use the
    // registrations, not this pin or an in-memory clean verdict.
    Ok((Arc::new(core), start))
}

fn routes(probes: impl IntoIterator<Item = Arc<Probe>>) -> Arc<Routes> {
    Arc::new(Routes::new(probes))
}

fn config(f: &Fixture) -> File {
    let path = f.base.path().join("config");
    fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
    open_dir(&path)
}

fn config_path(config: &File) -> PathBuf {
    Store::new(config).unwrap().anchored_dir().join(SETTINGS)
}

fn startup_settings(f: &Fixture) -> Settings {
    let mut draft = settings(f);
    let absent = f.base.path().join(start::JAVA_STUB);
    assert!(!absent.exists());
    draft
        .java_overrides
        .insert(21, absent.to_str().unwrap().into());
    draft.ui_scale = 125;
    draft
}

fn rejected(config: &File, routes: &Arc<Routes>, expected: &str) {
    let error = activate(config, routes.clone())
        .err()
        .expect("startup must not publish a state");
    assert!(error.starts_with(expected), "{expected}: {error}");
}

#[tokio::test]
async fn activation_is_read_only_and_first_boot_and_mutation_rescan() {
    for lose_anchor in [false, true] {
        let a = Scenario::new();
        let b = Scenario::new();
        let f = &b.fixture;
        let config = config(&a.fixture); // The config does not select its own fixture root.
        let wanted = startup_settings(f);
        wanted.save_to(&config_path(&config)).unwrap();
        let mutation = Probe::new(f);
        let routes = routes([Probe::new(&a.fixture), mutation.clone()]);
        let snapshot = || (tree_image(a.fixture.base.path()), tree_image(f.base.path()));
        let before = snapshot();

        let (core, start_probe) = activate(&config, routes).unwrap();
        assert_eq!(snapshot(), before);
        assert!(start_probe.steps.lock().unwrap().is_empty());
        assert!(mutation.attempts.lock().unwrap().is_empty());
        let wanted_bytes = serde_json::to_vec_pretty(&wanted).unwrap();
        assert_eq!(
            serde_json::to_vec_pretty(&*core.settings.lock().await).unwrap(),
            wanted_bytes
        );
        assert_eq!(
            serde_json::to_vec_pretty(&*core.committed.read().unwrap()).unwrap(),
            wanted_bytes
        );
        assert_eq!(
            *core.process.configuration.lock().await,
            Some(wanted.servers_dir())
        );
        assert_eq!(
            core.directory_epoch
                .load(std::sync::atomic::Ordering::Acquire),
            0
        );
        drop(root(f.base.path()));

        if lose_anchor {
            fs::remove_file(f.base.path().join(INDEX_DIR).join(index_name(0))).unwrap();
        }
        let before = snapshot();
        let (sink, mut events) = ChannelSink::channel();
        assert!(
            manager::find_server(&wanted, SLOT)
                .unwrap()
                .auto_start_on_boot
        );
        app_core::boot_autostart(core.clone(), Arc::new(sink)).await;
        let end = if lose_anchor {
            start::End::BeforeJava(start::MISSING_INDEX)
        } else {
            start::End::BeforeSpawn(start::SPAWN_SENTINEL)
        };
        start::assert_steps(&start_probe.steps.lock().unwrap(), end);
        assert!(events.try_recv().is_err());
        assert!(core.process.running.lock().await.is_empty());

        let lease = runtime::reserve(&core.process, &wanted, SLOT, true).await;
        if lose_anchor {
            let expected = format!("{UNKNOWN}{MISSING_INDEX}");
            assert!(lease.err().unwrap().starts_with(&expected));
            assert!(matches!(mutation.attempts.lock().unwrap().as_slice(),
                [Some(error)] if error.starts_with(&expected)));
        } else {
            let lease = lease.unwrap();
            assert_locked(&open_dir(f.base.path()));
            assert_eq!(*mutation.attempts.lock().unwrap(), [None]);
            drop(lease);
        }
        assert!(!core.process.has_operations());
        assert!(core.jobs.is_empty());
        drop(root(f.base.path()));
        assert_eq!(snapshot(), before);
    }
}

#[test]
fn activation_rejects_missing_corrupt_invalid_and_unsafe_settings_without_fallback() {
    let scenario = Scenario::new();
    let f = &scenario.fixture;
    let config = config(f);
    let path = config_path(&config);
    let mutation = Probe::new(f);
    let routes = routes([mutation.clone()]);
    let before = tree_image(f.base.path());
    rejected(&config, &routes, "Startup fixture settings:");
    assert_eq!(tree_image(f.base.path()), before);
    assert!(!path.exists());

    let selected = settings(f).servers_dir;
    for (raw, expected) in [
        (b"{".to_vec(), BAD_SETTINGS),
        (b"{}".to_vec(), BAD_SETTINGS),
        (
            serde_json::to_vec(&serde_json::json!({"servers_dir":selected, "ui_scale":1})).unwrap(),
            "UI scale must be",
        ),
        (vec![b' '; MAX_RECORD + 1], "Startup fixture settings:"),
    ] {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        std::io::Write::write_all(&mut file, &raw).unwrap();
        drop(file);
        let before = tree_image(f.base.path());
        rejected(&config, &routes, expected);
        assert_eq!(tree_image(f.base.path()), before);
        fs::remove_file(&path).unwrap();
    }

    let real = f.base.path().join("config/ordinary");
    startup_settings(f).save_to(&real).unwrap();
    let real_bytes = fs::read(&real).unwrap();
    symlink(&real, &path).unwrap();
    rejected(&config, &routes, "Startup fixture settings:");
    assert_eq!(fs::read_link(&path).unwrap(), real);
    assert_eq!(fs::read(&real).unwrap(), real_bytes);
    fs::remove_file(path).unwrap();
    assert!(mutation.attempts.lock().unwrap().is_empty());
    drop(root(f.base.path()));
}

#[test]
fn activation_requires_an_independently_registered_available_empty_root() {
    let held = retention::interrupted_retained(Observed::RestoredLive);
    let clean = Scenario::new();
    let f = &clean.fixture;
    let config = config(f);
    let path = config_path(&config);
    let clean_probe = Probe::new(f);
    let held_probe = Probe::new(&held.fixture);
    let routes = routes([clean_probe.clone(), held_probe.clone()]);
    let verify_denial = |expected: &str| {
        let before = (
            tree_image(f.base.path()),
            tree_image(held.fixture.base.path()),
        );
        rejected(&config, &routes, expected);
        assert_eq!(
            (
                tree_image(f.base.path()),
                tree_image(held.fixture.base.path())
            ),
            before
        );
    };

    startup_settings(&held.fixture).save_to(&path).unwrap();
    verify_denial(&start::held(SLOT, held.key.operation));
    let reviewed = outcome::review(&held, &held.key).unwrap();
    release::record_at(&held, &release::Approval::approve(reviewed), |_, _| Ok(())).unwrap();
    verify_denial(&format!("{UNKNOWN}{ENROLLMENT}"));

    let draft = startup_settings(f);
    let selected = draft.servers_dir();
    let absent = f.base.path().join("unregistered");
    let wrong = unknown(HoldError::WrongBinding);
    for servers_dir in [
        absent.to_str().unwrap().to_owned(),
        format!("{}/.", draft.servers_dir),
        format!(" {}", draft.servers_dir),
    ] {
        Settings {
            servers_dir,
            ..draft.clone()
        }
        .save_to(&path)
        .unwrap();
        verify_denial(&wrong);
    }
    assert!(!absent.exists());
    draft.save_to(&path).unwrap();
    let busy = root(f.base.path());
    verify_denial(&unknown(HoldError::RootBusy));
    drop(busy);

    let anchor = f.base.path().join(INDEX_DIR).join(index_name(0));
    let saved_anchor = f.base.path().join("saved-anchor");
    fs::rename(&anchor, &saved_anchor).unwrap();
    verify_denial(&format!("{UNKNOWN}{MISSING_INDEX}"));
    fs::rename(saved_anchor, anchor).unwrap();

    let witness = f.witness_path();
    let seal = witness.join(seal_name(sequence(Enrollment::Enrolled(0)).unwrap()));
    fs::remove_file(&seal).unwrap();
    verify_denial(&format!(
        "{UNKNOWN}Restore HOLD: read trusted registry enrollment:"
    ));

    let parked = f.base.path().join("parked-root");
    fs::rename(&selected, &parked).unwrap();
    verify_denial(&format!(
        "{UNKNOWN}Restore HOLD: pin private restore directory:"
    ));
    assert!(!selected.exists());
    fs::DirBuilder::new().mode(0o700).create(&selected).unwrap();
    let substitute = root(f.base.path());
    verify_denial(&wrong); // Reject before flock on the substitute.
    drop(substitute);
    assert!(clean_probe.attempts.lock().unwrap().is_empty());
    assert!(held_probe.attempts.lock().unwrap().is_empty());
}
