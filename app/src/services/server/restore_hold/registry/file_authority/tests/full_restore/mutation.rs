use super::*;
use crate::{
    app_core::{self, CoreState},
    services::{
        events::{ChannelSink, SharedSink},
        server::{
            manager,
            process::{self as server_process, ControlAction},
            restore_hold::registry::Pending,
            runtime::{
                self, ExactDirectory, RestoreMutationGuard, RestoreMutationProbe,
                RestoreProvisionGuard, RestoreProvisionRoot,
            },
            worlds,
        },
        settings::Settings,
    },
};
use std::{
    io::Read,
    result::Result,
    sync::{mpsc, Arc, Mutex},
    time::SystemTime,
};
use tokio::{sync::oneshot, time::timeout};

const UNKNOWN: &str = "Restore mutation HOLD storage cannot be verified: ";
const MISSING_INDEX: &str = "Restore HOLD: find expected record:";
const ENROLLMENT: &str = "Restore HOLD registry enrollment is not authorized";
const DEADLINE: Duration = Duration::from_secs(5);

mod provision;
mod selection;
mod startup;

fn unknown(error: HoldError) -> String {
    format!("{UNKNOWN}{error}")
}

struct Probe {
    base: PathBuf,
    index: Registration,
    witness: WitnessRegistration,
    selected_root: Arc<File>,
    attempts: Mutex<Vec<Option<String>>>,
}

impl Probe {
    fn new(fixture: &Fixture) -> Arc<Self> {
        Self::registered(
            fixture.base.path().into(),
            fixture.index,
            fixture.witness,
            fixture.selected_root.clone(),
        )
    }

    fn registered(
        base: PathBuf,
        index: Registration,
        witness: WitnessRegistration,
        selected_root: Arc<File>,
    ) -> Arc<Self> {
        Arc::new(Self {
            base,
            index,
            witness,
            selected_root,
            attempts: Mutex::default(),
        })
    }

    fn admit(
        &self,
        selected: &Path,
        id: &str,
        directory: &ExactDirectory,
    ) -> Result<RootPin, String> {
        self.with_registry(selected, |pending, root| {
            if let Some(held) = pending.iter().find(|hold| hold.key.slot == id) {
                return Err(start::held(id, held.key.operation));
            }
            for hold in pending {
                hold.verified.map_err(unknown)?;
            }
            root.check_operation_directory(id, directory)
                .map_err(unknown)
        })
    }

    fn with_registry(
        &self,
        selected: &Path,
        admit: impl FnOnce(Vec<Pending>, &RootPin) -> Result<(), String>,
    ) -> Result<RootPin, String> {
        if selected != self.base.join(ROOT_DIR).as_path() {
            return Err(unknown(HoldError::WrongBinding));
        }
        let cwd = try_open_dir(&self.base).map_err(|e| format!("{UNKNOWN}{e}"))?;
        let registered = Store::new(&self.selected_root).map_err(unknown)?;
        let metadata = self
            .selected_root
            .metadata()
            .map_err(|e| format!("{UNKNOWN}{e}"))?;
        let expected = (Object::from(&metadata), registered.mount);
        let root = RootPin::open_registered(&cwd, ROOT_DIR, expected).map_err(unknown)?;
        let (local, independent) =
            try_pin_namespaces(&cwd, self.index.binding).map_err(|e| format!("{UNKNOWN}{e}"))?;
        let authority =
            FileAuthority::open(&independent, self.witness, self.index, root).map_err(unknown)?;
        let registry = Registry::new(&local, self.index).map_err(unknown)?;
        // This increment does not authorize mutations after release. A
        // terminal witness fails the pending/empty scan, even when Start can
        // independently revalidate the release for this slot.
        let pending = registry.inspect(&authority).map_err(unknown)?;
        admit(pending, &authority.root)?;
        Ok(authority.root)
    }
}

impl RestoreMutationProbe for Probe {
    fn check_mutation(
        &self,
        root: &Path,
        id: &str,
        directory: &ExactDirectory,
    ) -> Result<RestoreMutationGuard, String> {
        let checked = self.admit(root, id, directory);
        self.attempts
            .lock()
            .unwrap()
            .push(checked.as_ref().err().cloned());
        Ok(Box::new(checked?))
    }

    fn check_provision(&self, root: &Path) -> Result<RestoreProvisionGuard, String> {
        let pin = self.with_registry(root, |pending, pin| {
            // A future suffix is not a known slot. Even an unrelated HOLD
            // prevents publication until the whole namespace is proven empty.
            if let Some(held) = pending.first() {
                return Err(start::held(&held.key.slot, held.key.operation));
            }
            pin.check_configured_selection(root).map_err(unknown)
        })?;
        Ok(Box::new(pin))
    }
}

impl RestoreProvisionRoot for RootPin {
    fn check_root(&self, root: &Path) -> Result<(), String> {
        self.check_configured_selection(root).map_err(unknown)
    }

    fn pin_stage(&self, root: &Path, stage: &Path) -> Result<File, String> {
        self.pin_provision_stage(root, stage).map_err(unknown)
    }
}

fn settings(fixture: &Fixture) -> Settings {
    Settings {
        servers_dir: fixture.base.path().join(ROOT_DIR).to_str().unwrap().into(),
        notify_desktop: false,
        ..Settings::default()
    }
}

fn guarded(settings: &Settings, probe: &Arc<Probe>) -> CoreState {
    let mut core = CoreState::new(settings.clone());
    core.process.restore_mutation_probe = Some(probe.clone());
    core
}

fn sink() -> SharedSink {
    let (sink, _) = ChannelSink::channel();
    Arc::new(sink)
}

async fn control(
    core: &CoreState,
    settings: &Settings,
    action: ControlAction,
) -> Result<(), String> {
    let lease = runtime::reserve_control(&core.process, settings, SLOT).await?;
    assert!(lease.authorizes_control(&core.process, SLOT));
    server_process::control_reserved(
        sink(),
        core.ui_visible.clone(),
        &core.process,
        core.system.clone(),
        settings,
        SLOT,
        core.players.clone(),
        lease,
        action,
    )
    .await
}

#[tokio::test]
async fn retained_hold_refuses_runtime_save_but_not_control_reservation_or_shutdown() {
    let scenario = retention::interrupted_retained(Observed::RestoredLive);
    let f = &scenario.fixture;
    let mut settings = settings(f);
    let absent = f.base.path().join("never-execute-java");
    assert!(!absent.exists());
    // Even bypassing the Start probe must not reach system Java discovery.
    settings
        .java_overrides
        .insert(21, absent.to_str().unwrap().into());
    let probe = Probe::new(f);
    let mut core = guarded(&settings, &probe);
    start::install_control_probe(f, &mut core);
    let core = Arc::new(core);
    let file = manager::meta_path(&settings.server_folder(SLOT));
    let bytes = fs::read(&file).unwrap();
    let held = start::held(SLOT, scenario.key.operation);
    for stopped in [false, true] {
        let error = runtime::reserve(&core.process, &settings, SLOT, stopped)
            .await
            .err()
            .unwrap();
        assert_eq!(error, held);
        assert!(!core.process.has_operations());
    }
    let draft = runtime::RuntimeDraft {
        min_ram: "512".into(),
        max_ram: "2048".into(),
        preset: "custom".into(),
        args: "-Dfixture=true".into(),
        auto_start: false,
        watchdog: false,
        schedule: Vec::new(),
        java_path: None,
    };
    runtime::validate(&draft).unwrap();
    assert_eq!(
        runtime::save(&core.process, &settings, SLOT, &draft)
            .await
            .unwrap_err(),
        held
    );
    assert_eq!(fs::read(&file).unwrap(), bytes);
    assert!(!core.process.has_operations());
    assert_eq!(*probe.attempts.lock().unwrap(), vec![Some(held.clone()); 3]);

    assert_eq!(
        control(&core, &settings, ControlAction::Stop)
            .await
            .unwrap_err(),
        "Server is not running"
    );
    assert_eq!(
        control(&core, &settings, ControlAction::Start)
            .await
            .unwrap_err(),
        held
    );
    assert_eq!(
        probe.attempts.lock().unwrap().len(),
        3,
        "controls must not query mutation admission"
    );
    assert!(!core.process.has_operations());

    let approval = release::Approval::approve(outcome::review(&scenario, &scenario.key).unwrap());
    release::record_at(&scenario, &approval, |_, _| Ok(())).unwrap();
    // The existing Start verifier can use the released slot. The control
    // lease must not already hold RootPin when Start's own probe opens it.
    assert_eq!(
        control(&core, &settings, ControlAction::Start)
            .await
            .unwrap_err(),
        start::SPAWN_SENTINEL
    );
    let error = runtime::reserve(&core.process, &settings, SLOT, false)
        .await
        .err()
        .unwrap();
    assert_eq!(error, format!("{UNKNOWN}{ENROLLMENT}"));
    assert!(!core.process.has_operations());
    assert_eq!(fs::read(file).unwrap(), bytes);
    assert!(core.process.running.lock().await.is_empty());

    let locked = root(f.base.path());
    assert_eq!(
        control(&core, &settings, ControlAction::Stop)
            .await
            .unwrap_err(),
        "Server is not running"
    );
    timeout(DEADLINE, app_core::shutdown_all(core.clone(), sink()))
        .await
        .unwrap();
    assert!(!core.process.has_operations());
    assert_locked(&open_dir(f.base.path()));
    drop(locked);
}

#[tokio::test]
async fn clean_mutation_pin_stays_with_blocking_work_after_async_cancellation() {
    let scenario = Scenario::new();
    let f = &scenario.fixture;
    let cwd = open_dir(f.base.path());
    let settings = settings(f);
    let probe = Probe::new(f);
    let core = guarded(&settings, &probe);
    let other = guarded(&settings, &probe); // independent local reservation map
    let (started, ready) = oneshot::channel();
    let (finish, wait) = mpsc::channel();
    let (dropped, done) = oneshot::channel();
    let caller = tokio::spawn({
        let pm = core.process.clone();
        let settings = settings.clone();
        async move {
            let lease = runtime::reserve(&pm, &settings, SLOT, true).await.unwrap();
            tokio::task::spawn_blocking(move || {
                started.send(()).unwrap();
                wait.recv_timeout(DEADLINE).unwrap();
                drop(lease);
                dropped.send(()).unwrap();
            })
            .await
            .unwrap();
        }
    });
    timeout(DEADLINE, ready).await.unwrap().unwrap();
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());
    assert!(core.process.busy(SLOT));
    assert_locked(&cwd);
    let error = runtime::reserve(&other.process, &settings, SLOT, false)
        .await
        .err()
        .unwrap();
    assert_eq!(error, format!("{UNKNOWN}{}", HoldError::RootBusy));
    assert!(!other.process.has_operations());

    finish.send(()).unwrap();
    timeout(DEADLINE, done).await.unwrap().unwrap();
    assert!(!core.process.has_operations());
    let lease = runtime::reserve(&other.process, &settings, SLOT, false)
        .await
        .unwrap();
    assert_locked(&cwd);
    drop(lease);
    drop(RootPin::open(&cwd, ROOT_DIR).unwrap());
}

#[tokio::test]
async fn reserve_refuses_unknown_journals_and_unregistered_or_substituted_directories() {
    let scenario = Scenario::new();
    let f = &scenario.fixture;
    let settings = settings(f);
    let probe = Probe::new(f);
    let core = guarded(&settings, &probe);
    let cwd = open_dir(f.base.path());
    let lease = runtime::reserve(&core.process, &settings, SLOT, true)
        .await
        .unwrap();
    assert_locked(&cwd);
    drop(lease);

    // A prior successful reservation must not cache admission.
    let anchor = f.base.path().join(INDEX_DIR).join(index_name(0));
    let parked = f.base.path().join("parked");
    fs::rename(&anchor, &parked).unwrap();
    let error = runtime::reserve(&core.process, &settings, SLOT, false)
        .await
        .err()
        .unwrap();
    assert!(error.starts_with(&format!("{UNKNOWN}{MISSING_INDEX}")));
    assert!(!core.process.has_operations());
    assert!(!anchor.exists());
    drop(RootPin::open(&cwd, ROOT_DIR).unwrap());
    fs::rename(&parked, &anchor).unwrap();

    let live = settings.server_folder(SLOT);
    let stale = ExactDirectory::open(&settings, SLOT).unwrap();
    fs::rename(&live, &parked).unwrap();
    fs::DirBuilder::new().mode(0o700).create(&live).unwrap();
    // The enrolled root is genuine and the scan clean, but the earlier leaf
    // pin is no longer the object at its exact name.
    let wrong = format!("{UNKNOWN}{}", HoldError::WrongBinding);
    assert_eq!(
        probe
            .admit(&settings.servers_dir(), SLOT, &stale)
            .err()
            .unwrap(),
        wrong
    );
    fs::remove_dir(&live).unwrap();
    fs::rename(&parked, &live).unwrap();

    let alternate = f.base.path().join("unregistered");
    fs::create_dir_all(alternate.join(SLOT)).unwrap();
    let other = Settings {
        servers_dir: alternate.to_str().unwrap().into(),
        ..settings.clone()
    };
    let other_core = guarded(&other, &probe);
    let error = runtime::reserve(&other_core.process, &other, SLOT, false)
        .await
        .err()
        .unwrap();
    assert_eq!(error, wrong);
    assert!(!other_core.process.has_operations());
    drop(
        runtime::reserve(&core.process, &settings, SLOT, true)
            .await
            .unwrap(),
    );
}

fn tree_image(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    worlds::tree(root)
        .unwrap()
        .into_iter()
        .map(|path| {
            let bytes = path.is_file().then(|| fs::read(&path).unwrap());
            (path.strip_prefix(root).unwrap().to_owned(), bytes)
        })
        .collect()
}

#[tokio::test]
async fn both_real_backup_ticks_refuse_held_and_unknown_but_create_and_prune_when_clean() {
    enum Mode {
        Clean,
        Held,
        Unknown,
    }
    const OLDER_ZIP: &str = "prunable-fixture.zip";
    for mode in [Mode::Clean, Mode::Held, Mode::Unknown] {
        let f = Fixture::new();
        let settings = settings(&f);
        let servers = settings.servers_dir();
        let live = settings.server_folder(SLOT);
        write_tree(&live, CURRENT);
        fs::write(live.join("world/level.dat"), b"synthetic world marker").unwrap();
        worlds::save_auto(&live, 1, 1, worlds::BackupScope::All).unwrap();

        let now = SystemTime::now();
        let day = Duration::from_secs(86_400);
        let older = now - day * 4;
        let backup_dir = worlds::backup_dir(&live);
        let seed = worlds::backup(&live, "world").unwrap();
        let obsolete_zip = backup_dir.join(OLDER_ZIP);
        fs::rename(backup_dir.join(seed), &obsolete_zip).unwrap();
        File::open(&obsolete_zip)
            .unwrap()
            .set_modified(older)
            .unwrap();

        let target = backups::Target::open(&servers, SLOT).unwrap();
        backups::create(&target, older, || Ok(())).unwrap();
        backups::create(&target, older + day, || Ok(())).unwrap();
        backups::save_policy(
            &target,
            backups::Policy::default(),
            backups::Policy { days: 1, keep: 1 },
            || Ok(()),
        )
        .unwrap();
        let (_, initial) = backups::load(&target).unwrap();
        assert_eq!(initial.len(), 2);
        let full_store = servers.join(manager::BACKUP_STORE).join(SLOT);
        let oldest_name = initial[1].name();
        let prunable_bundle = fs::read_dir(&full_store)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.join(&oldest_name).is_file())
            .expect("prunable registered full bundle");

        let refusal = match mode {
            Mode::Held => Some(start::held(SLOT, f.prepare_first().key.operation)),
            Mode::Clean | Mode::Unknown => {
                outcome::with_journals(&f, |_, registry, authority| {
                    registry.initialize(authority).map_err(|e| e.to_string())
                })
                .unwrap();
                if matches!(mode, Mode::Unknown) {
                    let seal = seal_name(sequence(Enrollment::Enrolled(0)).unwrap());
                    fs::remove_file(f.witness_path().join(seal)).unwrap();
                    Some(format!(
                        "{UNKNOWN}Restore HOLD: read trusted registry enrollment:"
                    ))
                } else {
                    None
                }
            }
        };
        let snapshot = || {
            (
                tree_image(&servers),
                leaves(&f.base.path().join(INDEX_DIR)),
                leaves(&f.witness_path()),
            )
        };
        let before = snapshot();
        let probe = Probe::new(&f);
        let core = Arc::new(guarded(&settings, &probe));
        let check_attempt = || {
            let attempts = std::mem::take(&mut *probe.attempts.lock().unwrap());
            let [entry] = <[_; 1]>::try_from(attempts).expect("exactly one real tick reservation");
            match (&refusal, entry) {
                (None, None) => (),
                (Some(prefix), Some(error)) => assert!(error.starts_with(prefix), "{error}"),
                result => panic!("unexpected mutation admission: {result:?}"),
            }
            assert!(!core.process.has_operations());
        };

        app_core::auto_backup_tick(core.clone(), sink())
            .await
            .unwrap();
        check_attempt();
        if refusal.is_some() {
            assert_eq!(snapshot(), before);
        } else {
            assert!(!obsolete_zip.exists());
            let names = worlds::list_backups_checked(&live).unwrap();
            let [new_zip] = names.as_slice() else {
                panic!("expected one new Worlds ZIP: {names:?}")
            };
            let mut archive =
                zip::ZipArchive::new(File::open(backup_dir.join(new_zip)).unwrap()).unwrap();
            let mut payload = Vec::new();
            archive
                .by_name("region.dat")
                .unwrap()
                .read_to_end(&mut payload)
                .unwrap();
            assert_eq!(payload.as_slice(), REGION);
            assert_eq!(backups::load(&target).unwrap().1, initial);
        }

        let world_history = tree_image(&backup_dir);
        app_core::test_full_backup_tick(core.clone(), now)
            .await
            .unwrap();
        check_attempt();
        assert_eq!(tree_image(&backup_dir), world_history);
        if refusal.is_some() {
            assert_eq!(snapshot(), before);
        } else {
            let (_, current) = backups::load(&target).unwrap();
            assert_eq!(current.len(), 2);
            let automatic = current
                .iter()
                .find(|e| e.kind() == Kind::Automatic)
                .unwrap();
            assert!(test_exchange::receipt_bundle(&target, automatic).is_ok());
            assert!(
                current.contains(&initial[0]),
                "retain the preceding newest full copy"
            );
            assert!(!current.contains(&initial[1]), "prune the older full copy");
            assert!(!prunable_bundle.exists(), "remove the older full bundle");
            assert_eq!(
                (
                    leaves(&f.base.path().join(INDEX_DIR)),
                    leaves(&f.witness_path())
                ),
                (before.1, before.2)
            );
        }
        drop(root(f.base.path()));
    }
}
