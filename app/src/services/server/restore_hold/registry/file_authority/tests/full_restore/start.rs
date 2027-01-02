use super::*;
use crate::{
    app_core::{self, CoreState},
    services::{
        events::{ChannelSink, SharedSink},
        server::{
            manager,
            process::{self as server_process, RestoreBeforeSpawn, RestoreStartProbe},
        },
        settings::Settings,
    },
};
use std::{
    result::Result,
    sync::{Arc, Mutex},
};

mod scheduler;

const UNKNOWN: &str = "Restore HOLD storage cannot be verified: ";
pub(super) const MISSING_INDEX: &str =
    "Restore HOLD storage cannot be verified: Restore HOLD: find expected record:";
const MISSING_WITNESS: &str =
    "Restore HOLD storage cannot be verified: Restore HOLD: read trusted registry enrollment:";
pub(super) const SPAWN_SENTINEL: &str = "fixture stopped immediately before spawn";
pub(super) const JAVA_STUB: &str = "java-must-not-exist";

#[derive(Debug)]
pub(super) enum Step {
    BeforeJava(String, Option<String>),
    Java,
    BeforeSpawn(String),
}

#[derive(Clone)]
pub(super) struct Probe {
    base: PathBuf,
    index: Registration,
    witness: WitnessRegistration,
    pub(super) steps: Arc<Mutex<Vec<Step>>>,
    remove_at_lookup: Option<PathBuf>,
}

fn unknown(error: HoldError) -> String {
    format!("{UNKNOWN}{error}")
}

pub(super) fn held(slot: &str, operation: Uuid) -> String {
    format!("Restore HOLD blocks {slot} ({operation})")
}

impl Probe {
    pub(super) fn new(fixture: &Fixture, remove_at_lookup: Option<PathBuf>) -> Arc<Self> {
        Self::registered(
            fixture.base.path().into(),
            fixture.index,
            fixture.witness,
            remove_at_lookup,
        )
    }

    pub(super) fn registered(
        base: PathBuf,
        index: Registration,
        witness: WitnessRegistration,
        remove_at_lookup: Option<PathBuf>,
    ) -> Arc<Self> {
        Arc::new(Self {
            base,
            index,
            witness,
            steps: Default::default(),
            remove_at_lookup,
        })
    }

    fn check(
        &self,
        base: &File,
        local: &File,
        independent: &File,
        root: RootPin,
        id: &str,
    ) -> Result<RootPin, String> {
        let authority =
            FileAuthority::open(independent, self.witness, self.index, root).map_err(unknown)?;
        let registry = Registry::new(local, self.index).map_err(unknown)?;
        if release::admit(base, &registry, &authority, id).map_err(|e| format!("{UNKNOWN}{e}"))? {
            return Ok(authority.root);
        }
        for pending in registry.inspect(&authority).map_err(unknown)? {
            if pending.key.slot == id {
                // The independently expected key blocks even if its HOLD is unreadable.
                return Err(held(id, pending.key.operation));
            }
        }
        Ok(authority.root)
    }

    fn admit(&self, selected: &Path, id: &str) -> Result<RestoreBeforeSpawn, String> {
        if selected != self.base.join(ROOT_DIR).as_path() {
            return Err(unknown(HoldError::WrongBinding));
        }
        let base = open_dir(&self.base);
        let fixture = Store::new(&base).map_err(unknown)?;
        let root = RootPin::open(&base, ROOT_DIR).map_err(unknown)?;
        let local = pin_child(&fixture, INDEX_DIR).map_err(unknown)?;
        let parent = pin_child(&fixture, AUTHORITY_DIR).map_err(unknown)?;
        let parent = Store::new(&parent).map_err(unknown)?;
        let independent =
            pin_child(&parent, &namespace_name(self.witness.binding)).map_err(unknown)?;

        let root = self.check(&base, &local, &independent, root, id)?;
        let probe = self.clone();
        let id = id.to_owned();
        Ok(Box::new(move || {
            // Re-read under the very same lock, not from the earlier verdict.
            assert_locked(&base);
            let checked = probe.check(&base, &local, &independent, root, &id);
            let error = match &checked {
                Ok(_) => SPAWN_SENTINEL.to_owned(),
                Err(error) => error.clone(),
            };
            probe
                .steps
                .lock()
                .unwrap()
                .push(Step::BeforeSpawn(error.clone()));
            error
        }))
    }
}

pub(super) fn install_control_probe(fixture: &Fixture, core: &mut CoreState) {
    core.process.restore_start_probe = Some(Probe::new(fixture, None));
}

impl RestoreStartProbe for Probe {
    fn check_before_java(&self, selected: &Path, id: &str) -> Result<RestoreBeforeSpawn, String> {
        let result = self.admit(selected, id);
        self.steps
            .lock()
            .unwrap()
            .push(Step::BeforeJava(id.into(), result.as_ref().err().cloned()));
        result
    }

    fn substitute_java(&self) -> PathBuf {
        self.steps.lock().unwrap().push(Step::Java);
        assert_locked(&open_dir(&self.base));
        if let Some(path) = &self.remove_at_lookup {
            // Model external evidence loss, not another cooperating writer.
            fs::remove_file(path).unwrap();
        }
        self.base.join(JAVA_STUB)
    }
}

#[derive(Clone, Copy)]
pub(super) enum End<'a> {
    BeforeJava(&'a str),
    BeforeSpawn(&'a str),
}

async fn assert_attempt(f: &Fixture, boot: bool, end: End<'_>, remove_at_lookup: Option<PathBuf>) {
    let (core, probe) = fixture_core(f, remove_at_lookup);
    let settings = core.settings.lock().await.clone();
    let listed = manager::list_servers(&settings);
    let [meta] = listed.as_slice() else {
        panic!("expected exactly the registered fixture server, got {listed:?}");
    };
    assert!(meta.auto_start_on_boot);
    let (sink, mut events) = ChannelSink::channel();
    let sink: SharedSink = Arc::new(sink);
    let manual_error = if boot {
        app_core::boot_autostart(core.clone(), sink).await;
        None
    } else {
        Some(
            server_process::start(
                sink,
                core.ui_visible.clone(),
                &core.process,
                core.system.clone(),
                &settings,
                meta,
                core.players.clone(),
            )
            .await
            .unwrap_err(),
        )
    };
    assert!(core.process.running.lock().await.is_empty());
    assert!(!core.process.has_operations());
    assert!(events.try_recv().is_err());
    // A fresh lock can be acquired after refusal; there is no permanent lease.
    drop(root(f.base.path()));
    let steps = probe.steps.lock().unwrap();
    let error = assert_steps(&steps, end);
    if let Some(error_from_start) = manual_error {
        assert_eq!(error_from_start, error);
    }
}

fn fixture_core(f: &Fixture, remove_at_lookup: Option<PathBuf>) -> (Arc<CoreState>, Arc<Probe>) {
    let mut settings = Settings {
        servers_dir: f.base.path().join(ROOT_DIR).to_str().unwrap().into(),
        notify_desktop: false,
        ..Default::default()
    };
    let listed = manager::list_servers(&settings);
    let [meta] = listed.as_slice() else {
        panic!("expected exactly the registered fixture server, got {listed:?}");
    };
    assert_eq!(meta.id, SLOT);
    assert!(settings.server_folder(SLOT).join(&meta.jar).is_file());
    // A broken/missing test seam must not fall back to system Java discovery.
    let absent = f.base.path().join(JAVA_STUB);
    assert!(meta.java_path.is_none() && !absent.exists());
    settings
        .java_overrides
        .insert(meta.java, absent.to_str().unwrap().into());

    let probe = Probe::new(f, remove_at_lookup);
    let mut core = CoreState::new(settings);
    core.process.restore_start_probe = Some(probe.clone());
    (Arc::new(core), probe)
}

pub(super) fn assert_steps<'a>(steps: &'a [Step], end: End<'_>) -> &'a str {
    let (id, error, expected) = match (end, steps) {
        (End::BeforeJava(expected), [Step::BeforeJava(id, Some(error))])
        | (
            End::BeforeSpawn(expected),
            [Step::BeforeJava(id, None), Step::Java, Step::BeforeSpawn(error)],
        ) => (id, error, expected),
        _ => panic!("unexpected Start checkpoints: {steps:?}"),
    };
    assert_eq!(id.as_str(), SLOT);
    assert!(
        error.starts_with(expected),
        "expected {expected:?}, got {error:?}"
    );
    error
}

async fn assert_both(f: &Fixture, end: End<'_>) {
    let index = f.base.path().join(INDEX_DIR);
    let witness = f.witness_path();
    let snapshot = || (leaves(&index), leaves(&witness));
    let before = snapshot();
    for boot in [false, true] {
        assert_attempt(f, boot, end, None).await;
        assert_eq!(snapshot(), before);
    }
}

pub(super) async fn assert_held(scenario: &Scenario) {
    let expected = held(SLOT, scenario.key.operation);
    assert_both(&scenario.fixture, End::BeforeJava(&expected)).await;
}

pub(super) async fn assert_released(scenario: &Scenario) {
    assert_both(&scenario.fixture, End::BeforeSpawn(SPAWN_SENTINEL)).await;
}

pub(super) async fn assert_unknown(scenario: &Scenario, reason: &str) {
    let expected = format!("{UNKNOWN}{reason}");
    assert_both(&scenario.fixture, End::BeforeJava(&expected)).await;
}

pub(super) async fn assert_release_lost_at_lookup(scenario: &Scenario, path: PathBuf) {
    assert_attempt(
        &scenario.fixture,
        false,
        End::BeforeSpawn(MISSING_INDEX),
        Some(path),
    )
    .await;
}

pub(super) async fn assert_evidence_lost_at_lookup(
    scenario: &Scenario,
    boot: bool,
    path: PathBuf,
    reason: &str,
) {
    let expected = format!("{UNKNOWN}{reason}");
    assert_attempt(
        &scenario.fixture,
        boot,
        End::BeforeSpawn(&expected),
        Some(path),
    )
    .await;
}

#[tokio::test]
async fn full_restore_start_requires_registered_disk_evidence() {
    let scenario = Scenario::new();
    let f = &scenario.fixture;
    assert_both(f, End::BeforeSpawn(SPAWN_SENTINEL)).await;

    let missing = f.base.path().join(INDEX_DIR).join(index_name(0));
    let saved = f.base.path().join("saved-anchor");
    fs::rename(&missing, &saved).unwrap();
    assert_both(f, End::BeforeJava(MISSING_INDEX)).await;
    assert!(!missing.exists());
    fs::rename(&saved, &missing).unwrap();

    let seal = f
        .witness_path()
        .join(seal_name(sequence(Enrollment::Enrolled(0)).unwrap()));
    fs::remove_file(&seal).unwrap();
    assert_both(f, End::BeforeJava(MISSING_WITNESS)).await;
    assert!(!seal.exists());
}

#[tokio::test]
async fn full_restore_start_rechecks_disk_evidence_before_spawn() {
    for boot in [false, true] {
        let scenario = Scenario::new();
        let f = &scenario.fixture;
        let index = f.base.path().join(INDEX_DIR);
        let mut expected = leaves(&index);
        let anchor = index_name(0);
        assert!(expected.remove(std::ffi::OsStr::new(&anchor)).is_some());
        let witness = leaves(&f.witness_path());
        assert_attempt(
            f,
            boot,
            End::BeforeSpawn(MISSING_INDEX),
            Some(index.join(anchor)),
        )
        .await;
        assert_eq!(leaves(&index), expected);
        assert_eq!(leaves(&f.witness_path()), witness);
    }
}
