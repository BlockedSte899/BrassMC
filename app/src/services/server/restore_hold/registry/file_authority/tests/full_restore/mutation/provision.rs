use super::*;
use crate::services::{
    events::{EventSink, SinkEvent},
    importer::{
        pack::tests::{archive, FakePack},
        ImportRequest,
    },
    provision::{
        self as jobs,
        tests::{context, jar, request, FakeCore, Gate},
        Context, Dependencies,
    },
    server::metrics::ServerMetrics,
};
use std::sync::atomic::{AtomicBool, Ordering};

const PACK_FILE: &[u8] = b"offline pack payload";

fn pack() -> tempfile::NamedTempFile {
    archive(vec![
        (
            "modrinth.index.json",
            br#"{"formatVersion":1,"game":"minecraft","name":"Fixture","dependencies":{"minecraft":"1.21.1"},"files":[]}"#.to_vec(),
        ),
        ("server-overrides/mods/fixture.txt", PACK_FILE.to_vec()),
    ])
}

fn import_request(path: &Path) -> ImportRequest {
    ImportRequest {
        path: path.to_str().unwrap().into(),
        name: Some("Imported Fixture".into()),
        java: 21,
        min_ram: 512,
        max_ram: 1024,
        accept_eula: true,
    }
}

fn deps() -> (Arc<FakeCore>, Arc<FakePack>, Dependencies) {
    let core = Arc::new(FakeCore::default());
    let pack = Arc::new(FakePack::default());
    let deps = Dependencies {
        core: core.clone(),
        pack: pack.clone(),
    };
    (core, pack, deps)
}

fn channel_context() -> (Context, tokio::sync::mpsc::UnboundedReceiver<SinkEvent>) {
    let (sink, events) = ChannelSink::channel();
    let mut context = context();
    context.sink = Arc::new(sink);
    (context, events)
}

fn snapshot(f: &Fixture) -> impl PartialEq + std::fmt::Debug {
    (
        tree_image(&f.base.path().join(ROOT_DIR)),
        leaves(&f.base.path().join(INDEX_DIR)),
        leaves(&f.witness_path()),
    )
}

fn settled(core: &CoreState) {
    assert!(core.jobs.is_empty());
    assert!(!core.process.has_operations());
}

#[tokio::test]
async fn provisioning_refuses_unrelated_retained_pending_released_and_unknown_before_io() {
    let archive = pack();
    let archive_image = fs::read(archive.path()).unwrap();
    let (core_io, pack_io, deps) = deps();
    let scenario = retention::interrupted_retained(Observed::RestoredLive);
    let f = &scenario.fixture;
    let probe = Probe::new(f);
    let core = Arc::new(guarded(&settings(f), &probe));
    let mut create = request("vanilla");
    create.name = "Different future slot".into();
    let pending = start::held(SLOT, scenario.key.operation);
    let released = format!("{UNKNOWN}{ENROLLMENT}");
    let unknown_prefix = format!("{UNKNOWN}Restore HOLD: read trusted registry enrollment:");
    for (case, expected) in [pending, released, unknown_prefix].into_iter().enumerate() {
        if case == 1 {
            let approval =
                release::Approval::approve(outcome::review(&scenario, &scenario.key).unwrap());
            release::record_at(&scenario, &approval, |_, _| Ok(())).unwrap();
        }
        if case == 2 {
            let witness = f.witness_path();
            let enrollment = f.witness(&open_dir(&witness)).current().unwrap().enrollment;
            fs::remove_file(witness.join(seal_name(sequence(enrollment).unwrap()))).unwrap();
        }
        let before = snapshot(f);
        let revision = core.servers_revision.load(Ordering::Acquire);
        let (ctx, mut events) = channel_context();
        let errors = [
            jobs::create(core.clone(), create.clone(), deps.clone(), ctx.clone()).await,
            jobs::import(
                core.clone(),
                import_request(archive.path()),
                deps.clone(),
                ctx,
            )
            .await,
        ];
        for result in errors {
            let error = result.unwrap_err();
            assert!(error.starts_with(&expected), "{expected}: {error}");
        }
        assert!(
            events.try_recv().is_err(),
            "must not reach even inspecting-pack"
        );
        assert_eq!(core_io.calls.load(Ordering::Acquire), 0);
        assert_eq!(pack_io.calls.load(Ordering::Acquire), 0);
        assert_eq!(fs::read(archive.path()).unwrap(), archive_image);
        assert_eq!(snapshot(f), before);
        assert_eq!(core.servers_revision.load(Ordering::Acquire), revision);
        settled(&core);
        drop(root(f.base.path()));
    }
}

#[derive(Clone, Copy)]
enum Change {
    None,
    Stage,
    Root,
    Cancel,
}

struct TreeImage {
    path: PathBuf,
    identity: Object,
    bytes: BTreeMap<PathBuf, Option<Vec<u8>>>,
}

impl TreeImage {
    fn read(path: PathBuf) -> Self {
        Self {
            identity: object(&open_dir(&path)),
            bytes: tree_image(&path),
            path,
        }
    }

    fn assert_unchanged(&self) {
        assert_eq!(object(&open_dir(&self.path)), self.identity);
        assert_eq!(tree_image(&self.path), self.bytes);
    }
}

struct Publication {
    base: PathBuf,
    change: Change,
    stage: Mutex<Vec<String>>,
    occupants: Mutex<Option<[TreeImage; 2]>>,
    cancel: Arc<AtomicBool>,
}

impl Publication {
    fn substitute(&self) {
        let root = self.base.join(ROOT_DIR);
        let stages = fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap())
            .filter(|entry| {
                entry
                    .file_name()
                    .as_encoded_bytes()
                    .starts_with(b".new-job-")
            })
            .map(|entry| entry.path())
            .collect::<Vec<_>>();
        let [stage] = stages.as_slice() else {
            panic!("expected one staging directory");
        };
        assert!(stage.join("server.jar").is_file());
        assert!(stage.join("eula.txt").is_file());
        assert!(!stage.join("server.json").exists());

        let parked = match self.change {
            Change::Stage => {
                let parked = self.base.join("parked-stage");
                fs::rename(stage, &parked).unwrap();
                parked
            }
            Change::Root => {
                let parked = self.base.join("parked-root");
                fs::rename(&root, &parked).unwrap();
                fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
                parked.join(stage.file_name().unwrap())
            }
            Change::None | Change::Cancel => unreachable!(),
        };
        // A private, same-mount impostor at the ORIGINAL staging spelling.
        fs::DirBuilder::new().mode(0o700).create(stage).unwrap();
        fs::write(
            stage.join("server.json"),
            br#"{"id":"foreign","keep":true}"#,
        )
        .unwrap();
        fs::create_dir(stage.join("files")).unwrap();
        fs::write(stage.join("files/canary"), b"preserve me").unwrap();
        *self.occupants.lock().unwrap() =
            Some([TreeImage::read(parked), TreeImage::read(stage.clone())]);
    }
}

impl EventSink for Publication {
    fn stage(&self, _: &str, stage: &str) {
        if stage == "publishing" {
            assert_locked(&open_dir(&self.base));
            match self.change {
                Change::Stage | Change::Root => self.substitute(),
                Change::Cancel => self.cancel.store(true, Ordering::Release),
                Change::None => (),
            }
        }
        self.stage.lock().unwrap().push(stage.into());
    }
    fn status(&self, _: &str, _: &str, _: Option<i32>) {}
    fn console_line(&self, _: &str, _: String) {}
    fn players(&self, _: &str, _: Vec<String>, _: i32) {}
    fn exit(&self, _: &str, _: Option<i32>) {}
    fn metrics(&self, _: ServerMetrics) {}
    fn import_stage(&self, id: &str, stage: &str) {
        self.stage(id, stage);
    }
    fn progress(&self, _: &str, _: u64, _: u64, _: f64) {}
}

fn publication_context(f: &Fixture, change: Change) -> (Context, Arc<Publication>) {
    let mut ctx = context();
    let sink = Arc::new(Publication {
        base: f.base.path().into(),
        change,
        stage: Mutex::default(),
        occupants: Mutex::default(),
        cancel: ctx.cancel.clone(),
    });
    ctx.sink = sink.clone();
    (ctx, sink)
}

#[tokio::test]
async fn clean_creation_owns_root_through_caller_abort_and_native_suffix_publication() {
    let scenario = Scenario::new();
    let f = &scenario.fixture;
    let probe = Probe::new(f);
    let settings = settings(f);
    let core = Arc::new(guarded(&settings, &probe));
    let other = Arc::new(guarded(&settings, &probe));
    let (core_io, pack_io, deps) = deps();
    let gate = Gate::new();
    *core_io.gate.lock().unwrap() = Some(gate.clone());
    let (ctx, publication) = publication_context(f, Change::None);
    let mut req = request("vanilla");
    req.name = "Alpha".into(); // Occupied by the original fixture server.
    let original = tree_image(&settings.server_folder(SLOT));
    let task = tokio::spawn(jobs::create(core.clone(), req, deps.clone(), ctx));
    timeout(DEADLINE, gate.entered.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    assert!(core.process.has_operations());
    assert_locked(&open_dir(f.base.path()));
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert!(core.process.has_operations());
    assert_locked(&open_dir(f.base.path()));

    let archive = pack();
    let (ctx, mut events) = channel_context();
    let busy = timeout(
        DEADLINE,
        jobs::import(other.clone(), import_request(archive.path()), deps, ctx),
    )
    .await
    .unwrap()
    .unwrap_err();
    assert_eq!(busy, unknown(HoldError::RootBusy));
    assert!(events.try_recv().is_err());
    settled(&other);
    assert_eq!(core_io.calls.load(Ordering::Acquire), 1);
    assert_eq!(pack_io.calls.load(Ordering::Acquire), 0);

    gate.release.add_permits(1);
    timeout(DEADLINE, async {
        while !core.jobs.is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    settled(&core);
    assert!(publication
        .stage
        .lock()
        .unwrap()
        .ends_with(&["publishing".into(), "done".into()]));
    let disk = manager::find_server(&settings, "alpha-1").unwrap();
    assert_eq!(disk.id, "alpha-1");
    assert_eq!(
        fs::read(settings.server_folder(&disk.id).join(&disk.jar)).unwrap(),
        jar()
    );
    assert_eq!(tree_image(&settings.server_folder(SLOT)), original);
    drop(root(f.base.path()));
}

#[tokio::test]
async fn clean_import_inspects_materializes_and_publishes_the_fixture_pack() {
    let scenario = Scenario::new();
    let f = &scenario.fixture;
    let settings = settings(f);
    let core = Arc::new(guarded(&settings, &Probe::new(f)));
    let (core_io, pack_io, deps) = deps();
    let archive = pack();
    let (ctx, publication) = publication_context(f, Change::None);
    let meta = jobs::import(core.clone(), import_request(archive.path()), deps, ctx)
        .await
        .unwrap();
    assert_eq!(meta.id, "imported-fixture");
    let target = settings.server_folder(&meta.id);
    assert_eq!(
        fs::read(target.join("mods/fixture.txt")).unwrap(),
        PACK_FILE
    );
    assert_eq!(fs::read(target.join(&meta.jar)).unwrap(), jar());
    let stages = publication.stage.lock().unwrap();
    assert_eq!(stages.first().map(String::as_str), Some("inspecting-pack"));
    assert!(stages.ends_with(&["publishing".into(), "done".into()]));
    assert_eq!(core_io.calls.load(Ordering::Acquire), 1);
    assert_eq!(pack_io.calls.load(Ordering::Acquire), 0); // Embedded bytes only.
    settled(&core);
    drop(root(f.base.path()));
}

async fn refuse_changed_publication(change: Change, expected: &str) {
    let scenario = Scenario::new();
    let f = &scenario.fixture;
    let settings = settings(f);
    let core = Arc::new(guarded(&settings, &Probe::new(f)));
    let (core_io, _, deps) = deps();
    let (ctx, publication) = publication_context(f, change);
    let mut req = request("vanilla");
    req.name = "Never Published".into();
    assert_eq!(
        jobs::create(core.clone(), req.clone(), deps.clone(), ctx)
            .await
            .unwrap_err(),
        expected
    );
    assert_eq!(
        publication.stage.lock().unwrap().last().map(String::as_str),
        Some("publishing")
    );
    assert_eq!(core.servers_revision.load(Ordering::Acquire), 0);
    settled(&core);
    let servers = settings.servers_dir();
    assert!(!servers.join("never-published").exists());
    for occupant in publication.occupants.lock().unwrap().as_ref().unwrap() {
        occupant.assert_unchanged();
    }
    assert_eq!(core_io.calls.load(Ordering::Acquire), 1);

    if !matches!(change, Change::Root) {
        drop(root(f.base.path()));
        return;
    }
    assert!(!f.base.path().join("parked-root/never-published").exists());
    // An independently locked substitute is a binding failure, not a busy
    // enrolled root: the candidate must be refused before trying to flock it.
    let before = tree_image(&servers);
    let substitute = root(f.base.path());
    let (ctx, mut events) = channel_context();
    assert_eq!(
        jobs::create(core.clone(), req, deps, ctx)
            .await
            .unwrap_err(),
        expected
    );
    assert!(events.try_recv().is_err());
    assert_eq!(core_io.calls.load(Ordering::Acquire), 1);
    assert_eq!(tree_image(&servers), before);
    settled(&core);
    drop(substitute);
}

#[tokio::test]
async fn provisioning_refuses_a_same_mount_stage_substitute_without_touching_either_tree() {
    refuse_changed_publication(Change::Stage, "Provision staging directory changed").await;
}

#[tokio::test]
async fn provisioning_refuses_a_root_substitute_with_a_foreign_same_name_stage() {
    refuse_changed_publication(Change::Root, &unknown(HoldError::WrongBinding)).await;
}

struct CleanupProbe {
    probe: Arc<Probe>,
    cleaned: Arc<AtomicBool>,
}

struct CheckCleanup {
    pin: RestoreProvisionGuard,
    base: PathBuf,
    cleaned: Arc<AtomicBool>,
}

impl RestoreMutationProbe for CleanupProbe {
    fn check_mutation(
        &self,
        root: &Path,
        id: &str,
        directory: &ExactDirectory,
    ) -> Result<RestoreMutationGuard, String> {
        self.probe.check_mutation(root, id, directory)
    }

    fn check_provision(&self, root: &Path) -> Result<RestoreProvisionGuard, String> {
        Ok(Box::new(CheckCleanup {
            pin: self.probe.check_provision(root)?,
            base: self.probe.base.clone(),
            cleaned: self.cleaned.clone(),
        }))
    }
}

impl RestoreProvisionRoot for CheckCleanup {
    fn check_root(&self, root: &Path) -> Result<(), String> {
        self.pin.check_root(root)
    }

    fn pin_stage(&self, root: &Path, stage: &Path) -> Result<File, String> {
        self.pin.pin_stage(root, stage)
    }
}

impl Drop for CheckCleanup {
    fn drop(&mut self) {
        assert_locked(&open_dir(&self.base));
        let root = self.base.join(ROOT_DIR);
        self.cleaned.store(
            fs::read_dir(root).unwrap().all(|entry| {
                !entry
                    .unwrap()
                    .file_name()
                    .as_encoded_bytes()
                    .starts_with(b".new-job-")
            }),
            Ordering::Release,
        );
    }
}

#[tokio::test]
async fn known_staging_cleans_before_unlock_on_async_finalization_and_publication_errors() {
    for (download_error, runtime_mode, change, expected) in [
        (true, 0, Change::None, "Injected core transfer failure"),
        (
            false,
            1,
            Change::None,
            "Installed server runtime is missing",
        ),
        (false, 0, Change::Cancel, "Job cancelled"),
    ] {
        let scenario = Scenario::new();
        let f = &scenario.fixture;
        let cleaned = Arc::new(AtomicBool::new(false));
        let mut core = CoreState::new(settings(f));
        core.process.restore_mutation_probe = Some(Arc::new(CleanupProbe {
            probe: Probe::new(f),
            cleaned: cleaned.clone(),
        }));
        let core = Arc::new(core);
        let (core_io, _, deps) = deps();
        core_io.fail.store(download_error, Ordering::Release);
        core_io.runtime_mode.store(runtime_mode, Ordering::Release);
        let (ctx, _) = publication_context(f, change);
        assert_eq!(
            jobs::create(core.clone(), request("vanilla"), deps, ctx)
                .await
                .unwrap_err(),
            expected,
        );
        assert!(
            cleaned.load(Ordering::Acquire),
            "staging must be gone before root unlock"
        );
        settled(&core);
        assert_eq!(core.servers_revision.load(Ordering::Acquire), 0);
        drop(root(f.base.path()));
    }
}
