use super::*;
use crate::services::autostart::Autostart;
use std::{ffi::OsString, sync::atomic::Ordering};

pub(super) struct Routes(BTreeMap<OsString, Arc<Probe>>);

impl Routes {
    pub(super) fn new(probes: impl IntoIterator<Item = Arc<Probe>>) -> Self {
        Self(
            probes
                .into_iter()
                .map(|probe| (probe.base.join(ROOT_DIR).into_os_string(), probe))
                .collect(),
        )
    }

    pub(super) fn route(&self, root: &Path) -> Result<&Probe, String> {
        // Do not normalize aliases or open an unregistered destination.
        self.0
            .get(root.as_os_str())
            .map(Arc::as_ref)
            .ok_or_else(|| unknown(HoldError::WrongBinding))
    }
}

impl RestoreMutationProbe for Routes {
    fn check_mutation(
        &self,
        root: &Path,
        id: &str,
        directory: &ExactDirectory,
    ) -> Result<RestoreMutationGuard, String> {
        self.route(root)?.check_mutation(root, id, directory)
    }

    fn check_provision(&self, root: &Path) -> Result<RestoreProvisionGuard, String> {
        self.route(root)?.check_provision(root)
    }
}

#[derive(Default)]
struct Login {
    changes: Mutex<Vec<bool>>,
    locked_root: Option<PathBuf>,
    replace_on_enable: bool,
}

impl Autostart for Login {
    fn is_enabled(&self) -> Result<bool, String> {
        panic!("fixture passes the known old login preference")
    }

    fn set_enabled(&self, enabled: bool) -> Result<(), String> {
        self.changes.lock().unwrap().push(enabled);
        if let Some(base) = &self.locked_root {
            if enabled {
                assert_locked(&open_dir(base));
                if self.replace_on_enable {
                    fs::rename(base.join(ROOT_DIR), base.join("parked")).unwrap();
                    fs::DirBuilder::new()
                        .mode(0o700)
                        .create(base.join(ROOT_DIR))
                        .unwrap();
                    fs::write(base.join(ROOT_DIR).join("foreign"), b"preserve").unwrap();
                }
            } else if self.replace_on_enable {
                // The substitute is independently lockable. Confirm the
                // original pin still spans rollback on the parked root.
                assert!(matches!(
                    RootPin::open(&open_dir(base), "parked"),
                    Err(HoldError::RootBusy)
                ));
            }
        }
        Ok(())
    }
}

struct Selection {
    core: CoreState,
    path: PathBuf,
}

impl Selection {
    fn new(a: &Fixture, b: &Fixture) -> Self {
        let current = settings(a);
        let path = a.base.path().join("settings.json");
        current.save_to(&path).unwrap();
        let mut core = CoreState::new(current);
        core.process.restore_mutation_probe =
            Some(Arc::new(Routes::new([Probe::new(a), Probe::new(b)])));
        Self { core, path }
    }

    async fn save(&self, draft: Settings, login: Arc<Login>) -> Result<Settings, String> {
        app_core::save_settings(
            &self.core,
            self.path.clone(),
            login,
            draft,
            Some(false),
            true,
        )
        .await
    }

    async fn assert_state(&self, expected: &Settings, epoch: u64) {
        let json = serde_json::to_vec_pretty(expected).unwrap();
        assert_eq!(fs::read(&self.path).unwrap(), json);
        assert_eq!(
            serde_json::to_vec_pretty(&*self.core.settings.lock().await).unwrap(),
            json
        );
        assert_eq!(
            serde_json::to_vec_pretty(&*self.core.committed.read().unwrap()).unwrap(),
            json
        );
        assert_eq!(
            *self.core.process.configuration.lock().await,
            Some(expected.servers_dir())
        );
        assert_eq!(self.core.directory_epoch.load(Ordering::Acquire), epoch);
        assert_eq!(self.core.servers_revision.load(Ordering::Acquire), 0);
    }
}

fn journals_and_tree(f: &Fixture) -> impl PartialEq + std::fmt::Debug {
    (
        tree_image(&f.base.path().join(ROOT_DIR)),
        leaves(&f.base.path().join(INDEX_DIR)),
        leaves(&f.witness_path()),
    )
}

#[tokio::test]
async fn guarded_settings_switch_clean_a_b_a_without_recreating_roots() {
    let a = Scenario::new();
    let b = Scenario::new();
    let selection = Selection::new(&a.fixture, &b.fixture);
    let before = (journals_and_tree(&a.fixture), journals_and_tree(&b.fixture));
    for (epoch, destination) in [(1, &b.fixture), (2, &a.fixture)] {
        let draft = settings(destination);
        let login = Arc::new(Login {
            locked_root: Some(destination.base.path().into()),
            ..Login::default()
        });
        let saved = selection.save(draft.clone(), login.clone()).await.unwrap();
        assert_eq!(saved.servers_dir, draft.servers_dir);
        assert_eq!(*login.changes.lock().unwrap(), [true]);
        selection.assert_state(&draft, epoch).await;
        drop(root(destination.base.path()));
    }
    assert_eq!(
        (journals_and_tree(&a.fixture), journals_and_tree(&b.fixture)),
        before
    );
}

#[tokio::test]
async fn leave_held_root_but_refuse_return_and_preserve_hold_on_preference_save() {
    let a = retention::interrupted_retained(Observed::RestoredLive);
    let b = Scenario::new();
    let selection = Selection::new(&a.fixture, &b.fixture);
    let a_before = journals_and_tree(&a.fixture);
    let mut preferences = settings(&a.fixture);
    preferences.ui_scale = 125;
    let login = Arc::new(Login::default());
    selection
        .save(preferences.clone(), login.clone())
        .await
        .unwrap();
    selection.assert_state(&preferences, 0).await;
    start::assert_held(&a).await;

    let clean = settings(&b.fixture);
    let source_pin = root(a.fixture.base.path());
    selection.save(clean.clone(), login.clone()).await.unwrap();
    assert_locked(&open_dir(a.fixture.base.path()));
    drop(source_pin);
    selection.assert_state(&clean, 1).await;
    assert_eq!(
        selection
            .save(preferences.clone(), login.clone())
            .await
            .unwrap_err(),
        start::held(SLOT, a.key.operation),
    );
    assert_eq!(journals_and_tree(&a.fixture), a_before);
    start::assert_held(&a).await;

    let witness = a.fixture.witness_path();
    let enrollment = a
        .fixture
        .witness(&open_dir(&witness))
        .current()
        .unwrap()
        .enrollment;
    let seal = witness.join(seal_name(sequence(enrollment).unwrap()));
    let parked = a.fixture.base.path().join("saved-seal");
    fs::rename(&seal, &parked).unwrap();
    let unreadable = journals_and_tree(&a.fixture);
    assert!(selection
        .save(preferences.clone(), login.clone())
        .await
        .unwrap_err()
        .starts_with(&format!(
            "{UNKNOWN}Restore HOLD: read trusted registry enrollment:"
        )));
    assert_eq!(journals_and_tree(&a.fixture), unreadable);
    fs::rename(parked, seal).unwrap();

    let approval = release::Approval::approve(outcome::review(&a, &a.key).unwrap());
    release::record_at(&a, &approval, |_, _| Ok(())).unwrap();
    let released = journals_and_tree(&a.fixture);
    assert_eq!(
        selection
            .save(preferences, login.clone())
            .await
            .unwrap_err(),
        format!("{UNKNOWN}{ENROLLMENT}"),
    );
    selection.assert_state(&clean, 1).await;
    assert_eq!(journals_and_tree(&a.fixture), released);
    assert_eq!(*login.changes.lock().unwrap(), [true, true]);
}

#[tokio::test]
async fn guarded_settings_refuse_unknown_missing_alias_substitute_busy_and_active_lease() {
    let a = Scenario::new();
    let b = Scenario::new();
    let selection = Selection::new(&a.fixture, &b.fixture);
    let current = settings(&a.fixture);
    let destination = settings(&b.fixture);
    let login = Arc::new(Login::default());
    let reject = |draft| selection.save(draft, login.clone());

    let anchor = b.fixture.base.path().join(INDEX_DIR).join(index_name(0));
    let saved_anchor = b.fixture.base.path().join("saved-anchor");
    fs::rename(&anchor, &saved_anchor).unwrap();
    assert!(reject(destination.clone())
        .await
        .unwrap_err()
        .starts_with(&format!("{UNKNOWN}{MISSING_INDEX}")));
    assert!(!anchor.exists());
    let parked = b.fixture.base.path().join("parked");
    let path = destination.servers_dir();
    fs::rename(&path, &parked).unwrap();
    assert!(reject(destination.clone())
        .await
        .unwrap_err()
        .contains("pin private restore directory"));
    assert!(!path.exists());
    fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
    let substitute = root(b.fixture.base.path());
    assert_eq!(
        reject(destination.clone()).await.unwrap_err(),
        unknown(HoldError::WrongBinding)
    );
    assert_locked(&open_dir(b.fixture.base.path()));
    assert!(leaves(&path).is_empty());
    drop(substitute);
    fs::remove_dir(&path).unwrap();
    fs::rename(&parked, &path).unwrap();
    fs::rename(saved_anchor, anchor).unwrap();

    let absent = b.fixture.base.path().join("unregistered");
    for name in [
        absent.to_str().unwrap().to_owned(),
        format!("{}/.", destination.servers_dir),
    ] {
        let alias = Settings {
            servers_dir: name,
            ..destination.clone()
        };
        assert_eq!(
            reject(alias).await.unwrap_err(),
            unknown(HoldError::WrongBinding)
        );
    }
    assert!(!absent.exists());
    let pin = root(b.fixture.base.path());
    assert_eq!(
        reject(destination.clone()).await.unwrap_err(),
        unknown(HoldError::RootBusy)
    );
    drop(pin);
    let lease = runtime::reserve(&selection.core.process, &current, SLOT, true)
        .await
        .unwrap();
    assert!(reject(destination)
        .await
        .unwrap_err()
        .contains("Wait for server configuration changes"));
    drop(lease);
    selection.assert_state(&current, 0).await;
    assert!(login.changes.lock().unwrap().is_empty());
}

#[tokio::test]
async fn recheck_after_login_rolls_back_and_same_root_save_never_recreates_missing_root() {
    let a = Scenario::new();
    let b = Scenario::new();
    let selection = Selection::new(&a.fixture, &b.fixture);
    let current = settings(&a.fixture);
    let login = Arc::new(Login {
        locked_root: Some(b.fixture.base.path().into()),
        replace_on_enable: true,
        ..Login::default()
    });
    assert_eq!(
        selection
            .save(settings(&b.fixture), login.clone())
            .await
            .unwrap_err(),
        unknown(HoldError::WrongBinding),
    );
    assert_eq!(*login.changes.lock().unwrap(), [true, false]);
    assert_eq!(
        leaves(&settings(&b.fixture).servers_dir()),
        BTreeMap::from([("foreign".into(), b"preserve".to_vec())])
    );
    selection.assert_state(&current, 0).await;

    let path = current.servers_dir();
    fs::rename(&path, a.fixture.base.path().join("parked")).unwrap();
    let next = Settings {
        ui_scale: 125,
        ..current
    };
    selection
        .save(next.clone(), Arc::new(Login::default()))
        .await
        .unwrap();
    assert!(!path.exists());
    selection.assert_state(&next, 0).await;
}
