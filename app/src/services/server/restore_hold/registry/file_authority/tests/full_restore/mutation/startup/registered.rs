//! Independently selected, same-boot fixture registration. Never consult
//! settings or either journal to discover the registration namespace.
use super::*;
use crate::services::server::restore_hold::{tests::CHILD_MARKER, Result as HoldResult};
use serde::{Deserialize, Serialize};
use std::io::Write;

const DIRECTORY: &str = "bootstrap";
const CONFIG: &str = "config";
const LEAF: &str = "registration";
const HEADER: &[u8] = b"ZMCRB\x01";
const EXPECTED_STORE: &str = "ZINCMC_TEST_BOOTSTRAP_STORE";
const PHASE: &str = "reopen-startup-registration";
const ACTIVE: i32 = 95;
const DENIED: i32 = 96;
const ARGS: [&str; 2] = [
    "--exact",
    "services::server::restore_hold::registry::file_authority::tests::full_restore::mutation::startup::registered::fresh_child_uses_only_independent_disk_registration",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Physical {
    object: Object,
    mount: u64,
}

impl Physical {
    fn of(store: &Store<'_>) -> HoldResult<Self> {
        Ok(Self {
            object: Object::from(&at(
                "stat startup registration directory",
                store.dir.metadata(),
            )?),
            mount: store.mount,
        })
    }

    fn from_file(file: &File) -> HoldResult<Self> {
        Self::of(&Store::new(file)?)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    namespace: Physical,
    binding: Binding,
    root: Physical,
    index: Physical,
    witness: Physical,
}

impl Record {
    fn validate(&self, parent: Physical, expected: Physical) -> HoldResult<()> {
        if self.namespace != expected || !self.binding.is_valid() {
            return Err(HoldError::WrongBinding);
        }
        let identities = [parent, self.namespace, self.root, self.index, self.witness];
        for (offset, dir) in identities.iter().enumerate() {
            if dir.object.inode == 0
                || dir.mount == 0
                || dir.mount != parent.mount
                || dir.object.device != parent.object.device
                || identities[..offset]
                    .iter()
                    .any(|prior| prior.object == dir.object)
            {
                return Err(HoldError::WrongBinding);
            }
        }
        Ok(())
    }
}

// Explicit parent fixture setup. All identities came from fixture enrollment,
// not from the bootstrap namespace being created or the current settings.
fn enroll(fixture: &Fixture) -> HoldResult<Physical> {
    let parent = at(
        "open fixture registration parent",
        try_open_dir(fixture.base.path()),
    )?;
    let parent = Store::new(&parent)?;
    at(
        "create fixture registration namespace",
        fs::DirBuilder::new()
            .mode(0o700)
            .create(parent.anchored_dir().join(DIRECTORY)),
    )?;
    let namespace = pin_child(&parent, DIRECTORY)?;
    let store = Store::new(&namespace)?;
    let independent = Physical::of(&store)?;
    let record = Record {
        namespace: independent,
        binding: fixture.index.binding,
        root: Physical::from_file(&fixture.selected_root)?,
        index: Physical {
            object: fixture.index.directory,
            mount: fixture.index.mount,
        },
        witness: Physical {
            object: fixture.witness.directory,
            mount: fixture.witness.mount,
        },
    };
    record.validate(Physical::of(&parent)?, independent)?;
    // Exclusive leaf create, file sync, directory sync, exact readback.
    store.publish(
        &store.anchored_dir().join(LEAF),
        HEADER,
        &encode(&record)?,
        |_| Ok(()),
    )?;
    at(
        "sync fixture registration namespace parent",
        parent.dir.sync_all(),
    )?;
    Ok(independent)
}

fn reopen(cwd: &File, expected: Physical) -> HoldResult<(File, Arc<Routes>)> {
    let parent = Store::new(cwd)?;
    let namespace = pin_child(&parent, DIRECTORY)?;
    let store = Store::new(&namespace)?;
    if Physical::of(&store)? != expected {
        return Err(HoldError::WrongBinding);
    }
    let (raw, _) = store.read_bytes(&store.anchored_dir().join(LEAF))?;
    let record: Record = decode(&raw, HEADER)?;
    record.validate(Physical::of(&parent)?, expected)?;

    // Fixed components only. Check the root before any flock and keep the
    // reopened reference alive. Probe will still check the journals and lock
    // the exact selection; this is not a clean-registry decision.
    let selected = pin_child(&parent, ROOT_DIR)?;
    if Physical::from_file(&selected)? != record.root {
        return Err(HoldError::WrongBinding);
    }
    let base = at("resolve authenticated fixture cwd", env::current_dir())?;
    let named = at("reopen authenticated fixture cwd", try_open_dir(&base))?;
    if Physical::from_file(&named)? != Physical::of(&parent)? {
        return Err(HoldError::WrongBinding);
    }
    let config = pin_child(&parent, CONFIG)?;
    let probe = Probe::registered(
        base,
        Registration {
            binding: record.binding,
            directory: record.index.object,
            mount: record.index.mount,
        },
        WitnessRegistration {
            binding: record.binding,
            directory: record.witness.object,
            mount: record.witness.mount,
        },
        Arc::new(selected),
    );
    Ok((config, routes([probe])))
}

async fn child(cwd: &File) -> ! {
    let expected = serde_json::from_str(&env::var(EXPECTED_STORE).unwrap()).unwrap();
    let activated = reopen(cwd, expected)
        .map_err(|e| format!("Startup registration: {e}"))
        .and_then(|(config, routes)| activate(&config, routes));
    match activated {
        Ok((core, start)) => {
            assert!(start.steps.lock().unwrap().is_empty());
            assert!(core.process.running.lock().await.is_empty());
            let settings = core.settings.lock().await.clone();
            assert_eq!(
                settings.servers_dir(),
                env::current_dir().unwrap().join(ROOT_DIR)
            );
            assert_eq!(
                *core.process.configuration.lock().await,
                Some(settings.servers_dir())
            );
            let lease = runtime::reserve(&core.process, &settings, SLOT, true)
                .await
                .unwrap();
            assert_locked(cwd);
            drop(lease);
            assert!(!core.process.has_operations());
            drop(RootPin::open(cwd, ROOT_DIR).unwrap());
            process::exit(ACTIVE);
        }
        Err(error) => {
            // Use the redirected diagnostic file, never a registration
            // handoff. Start a new line even after libtest's progress prefix.
            let mut stderr = io::stderr().lock();
            writeln!(stderr, "\n{error}").unwrap();
            stderr.flush().unwrap();
            process::exit(DENIED);
        }
    }
}

fn launch(fixture: &Fixture, expected: Physical, denial: Option<&str>) {
    let path = fixture.base.path();
    let marker = path.join(CHILD_MARKER);
    // Prior Restore children may have used this fixture. Select a new token
    // for this invocation, before taking the read-only comparison.
    if marker.exists() {
        fs::remove_file(&marker).unwrap();
    }
    let token = child_marker(path);
    let before = tree_image(path);
    let mut command = Command::new(env::current_exe().unwrap());
    command
        .args(ARGS)
        .current_dir(path)
        .env_clear()
        .env(CHILD_PHASE, PHASE)
        .env(CHILD_TOKEN, token)
        .env(EXPECTED_STORE, serde_json::to_string(&expected).unwrap());
    let (status, log) = run_witness_child(&mut command, path);
    assert_eq!(
        status.code(),
        Some(if denial.is_some() { DENIED } else { ACTIVE }),
        "{log}"
    );
    if let Some(reason) = denial {
        assert!(
            log.lines().any(|line| line.starts_with(reason)),
            "expected {reason:?}: {log}"
        );
    }
    assert_eq!(tree_image(path), before);
}

fn write_settings(fixture: &Fixture) -> File {
    let config = config(fixture);
    let mut settings = startup_settings(fixture);
    settings.servers_dir = fixture
        .base
        .path()
        .canonicalize()
        .unwrap()
        .join(ROOT_DIR)
        .to_str()
        .unwrap()
        .into();
    settings.save_to(&config_path(&config)).unwrap();
    config
}

#[tokio::test]
async fn fresh_child_uses_only_independent_disk_registration() {
    if let Some((_, cwd)) = child_fixture(ARGS, &[PHASE]) {
        child(&cwd).await;
    }

    let clean = Scenario::new();
    let f = &clean.fixture;
    let config = write_settings(f);
    let registered = enroll(f).unwrap();
    assert!(matches!(
        enroll(f),
        Err(HoldError::Io("create fixture registration namespace", e))
            if e.kind() == io::ErrorKind::AlreadyExists
    ));
    launch(f, registered, None);

    let settings = config_path(&config);
    let parked = f.base.path().join("parked");
    fs::rename(&settings, &parked).unwrap();
    launch(f, registered, Some("Startup fixture settings:"));
    fs::rename(&parked, &settings).unwrap();

    let record = f.base.path().join(DIRECTORY).join(LEAF);
    fs::rename(&record, &parked).unwrap();
    launch(
        f,
        registered,
        Some("Startup registration: Restore HOLD: find expected record:"),
    );
    fs::rename(&parked, &record).unwrap();
    let good = fs::read(&record).unwrap();
    let mut invalid = good.clone();
    invalid[HEADER.len() - 1] ^= 1; // Unknown version, body still intact.
    fs::write(&record, invalid).unwrap();
    launch(
        f,
        registered,
        Some("Startup registration: Damaged or unsupported"),
    );

    let held = retention::interrupted_retained(Observed::RestoredLive);
    let _held_settings = write_settings(&held.fixture);
    let held_registration = enroll(&held.fixture).unwrap();
    launch(
        &held.fixture,
        held_registration,
        Some(&start::held(SLOT, held.key.operation)),
    );
    let foreign = held.fixture.base.path().join(DIRECTORY).join(LEAF);
    fs::write(&record, fs::read(foreign).unwrap()).unwrap();
    const BAD_BINDING: &str =
        "Startup registration: Restore HOLD does not match the expected binding";
    launch(f, registered, Some(BAD_BINDING));
    fs::write(&record, &good).unwrap();

    let namespace = f.base.path().join(DIRECTORY);
    fs::rename(&namespace, &parked).unwrap();
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&namespace)
        .unwrap();
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&record)
        .unwrap()
        .write_all(&good)
        .unwrap();
    assert_eq!(fs::read(&record).unwrap(), good);
    launch(f, registered, Some(BAD_BINDING));
    fs::remove_file(&record).unwrap();
    fs::remove_dir(&namespace).unwrap();
    fs::rename(&parked, &namespace).unwrap();
    assert_eq!(
        Physical::from_file(&open_dir(&namespace)).unwrap(),
        registered
    );

    let selected = f.base.path().join(ROOT_DIR);
    fs::rename(&selected, &parked).unwrap();
    fs::DirBuilder::new().mode(0o700).create(&selected).unwrap();
    let substitute = root(f.base.path());
    launch(f, registered, Some(BAD_BINDING));
    drop(substitute);
}
