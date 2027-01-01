use super::*;
use crate::services::server::{
    backups::{self, test_exchange, Entry, Kind},
    restore_hold::{registry::release::Observed, Key},
};

mod mutation;
mod outcome;
mod release;
mod retention;
mod start;

const SLOT: &str = "alpha";
// Both receipt-bound trees carry the same schedule from fixture creation.
const META: &[u8] = br#"{"id":"alpha","name":"Alpha","core":"vanilla","java":21,"mc_version":"1.20.4","jar":"server.jar","min_ram":512,"max_ram":1024,"created_at":"fixture","is_proxy":false,"auto_start_on_boot":true,"schedule":[{"day":"every","hour":12,"minute":34,"action":"start"},{"day":"every","hour":12,"minute":35,"action":"start"}]}"#;
const JAR: &[u8] = b"fixture jar path, never executed";
const REGION: &[u8] = b"nested world data";
const SNAPSHOT: &[u8] = b"in selected ZIP";
const CURRENT: &[u8] = b"live before restore";
const BEFORE: &str = "before-native-exchange";
const AFTER: &str = "after-native-exchange";
const EXITED_BEFORE: i32 = 90;
const EXITED_AFTER: i32 = 91;
const REGISTRATION: &str = "ZINCMC_TEST_FULL_RESTORE_REGISTRATION";
const FAILED_ACK: &str = "fixture HOLD readback not acknowledged";
const ARGS: [&str; 2] = [
    "--exact",
    "services::server::restore_hold::registry::file_authority::tests::full_restore::full_restore_hold_survives_exit_around_native_exchange",
];

fn object(dir: &File) -> Object {
    Object::from(&dir.metadata().unwrap())
}

fn open_target(cwd: &File, locked: &RootPin) -> (backups::Target, File) {
    let fixture = Store::new(cwd).unwrap();
    let root = pin_child(&fixture, ROOT_DIR).unwrap();
    assert_eq!(object(&root), locked.directory);
    let live = pin_child(&Store::new(&root).unwrap(), SLOT).unwrap();
    let target = backups::Target::open(&fixture.anchored_dir().join(ROOT_DIR), SLOT).unwrap();
    test_exchange::check_target(&target, &root, &live).unwrap();
    (target, live)
}

fn assert_locked(cwd: &File) {
    assert!(matches!(
        RootPin::open(cwd, ROOT_DIR),
        Err(HoldError::RootBusy)
    ));
}

fn assert_tree(tree: &File, state: &[u8]) {
    let store = Store::new(tree).unwrap();
    let root = store.anchored_dir();
    assert_eq!(fs::read_dir(&root).unwrap().count(), 4);
    assert_eq!(store.read_bytes(&root.join("server.json")).unwrap().0, META);
    assert_eq!(store.read_bytes(&root.join("server.jar")).unwrap().0, JAR);
    assert_eq!(store.read_bytes(&root.join("state")).unwrap().0, state);
    assert_eq!(
        fs::symlink_metadata(root.join("state"))
            .unwrap()
            .permissions()
            .mode()
            & 0o7777,
        0o600
    );
    let world = pin_child(&store, "world").unwrap();
    let world = Store::new(&world).unwrap();
    assert_eq!(fs::read_dir(world.anchored_dir()).unwrap().count(), 2);
    let region = world.anchored_dir().join("region.dat");
    assert_eq!(world.read_bytes(&region).unwrap().0, REGION);
    assert_eq!(
        fs::symlink_metadata(region).unwrap().permissions().mode() & 0o7777,
        0o700
    );
    let empty = pin_child(&world, "empty").unwrap();
    assert_eq!(
        fs::read_dir(Store::new(&empty).unwrap().anchored_dir())
            .unwrap()
            .count(),
        0
    );
}

fn fixture_receipt_digest(target: &backups::Target, entry: &Entry) -> [u8; 32] {
    // Independent bounded read of the raw synthetic receipt, not the archive
    // or the digest produced by the pre-exchange bridge.
    let bundle = test_exchange::receipt_bundle(target, entry).unwrap();
    let store = Store::new(&bundle).unwrap();
    let (raw, _) = store
        .read_bytes(&store.anchored_dir().join("receipt.json"))
        .unwrap();
    Sha256::digest(&raw).into()
}

fn intent_at(key: Key, evidence: test_exchange::Evidence) -> Intent {
    let object = |(device, inode)| Object { device, inode };
    Intent {
        key,
        live_before: object(evidence.live),
        staged_before: object(evidence.staged),
        source_receipt_sha256: evidence.source_receipt,
        recovery_receipt_sha256: evidence.recovery_receipt,
        retention: evidence.retention,
    }
}

struct Scenario {
    fixture: Fixture,
    key: Key,
    original: Object,
    source: [u8; 32],
}

fn write_tree(live: &Path, state: &[u8]) {
    fs::set_permissions(live, fs::Permissions::from_mode(0o700)).unwrap();
    for dir in ["world", "world/empty"] {
        fs::DirBuilder::new()
            .mode(0o700)
            .create(live.join(dir))
            .unwrap();
    }
    for (leaf, bytes, mode) in [
        ("server.json", META, 0o600),
        ("server.jar", JAR, 0o600),
        ("state", state, 0o600),
        ("world/region.dat", REGION, 0o700), // Inert payload; exercises the owner execute bit.
    ] {
        let path = live.join(leaf);
        fs::write(&path, bytes).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }
}

impl Scenario {
    fn new() -> Self {
        let fixture = Fixture::new();
        let p = fixture.base.path();
        let live = p.join(ROOT_DIR).join(SLOT);
        write_tree(&live, SNAPSHOT);
        let (original, source) = {
            let cwd = open_dir(p);
            let (local, independent) = pin_namespaces(&cwd, fixture.index.binding);
            let mut authority = fixture.witness(&independent);
            fixture.registry(&local).initialize(&mut authority).unwrap();
            let (target, live_pin) = open_target(&cwd, &authority.root);
            backups::create(&target, std::time::SystemTime::now(), || Ok(())).unwrap();
            let selected = selected(&target);
            let source = fixture_receipt_digest(&target, &selected);
            (object(&live_pin), source)
        };
        fs::write(live.join("state"), CURRENT).unwrap();
        let key = Key {
            profile: fixture.index.binding.profile,
            registered_root: fixture.index.binding.registered_root,
            slot: SLOT.into(),
            operation: Uuid::new_v4(),
        };
        Self {
            fixture,
            key,
            original,
            source,
        }
    }

    /// Reopen without the writer's handles. The witness confirms the index
    /// generation, and the index identifies the operation independently of either tree.
    fn assert_pending(&self, swapped: Option<bool>) -> Intent {
        let f = &self.fixture;
        let cwd = open_dir(f.base.path());
        let (local, independent) = pin_namespaces(&cwd, f.index.binding);
        let authority = f.witness(&independent);
        assert_eq!(
            authority.current().unwrap().enrollment,
            Enrollment::Enrolled(1)
        );
        let mut pending = f.registry(&local).inspect(&authority).unwrap();
        assert_eq!(pending.len(), 1);
        let pending = pending.remove(0);
        assert_eq!(pending.key, self.key);
        let intent = pending.verified.unwrap();
        assert_eq!(intent.live_before, self.original);
        assert_eq!(intent.source_receipt_sha256, self.source);

        let (target, live) = open_target(&cwd, &authority.root);
        let mut bundles = backups::load(&target).unwrap().1;
        assert_eq!(bundles.len(), 2);
        let recovery = bundles.remove(
            bundles
                .iter()
                .position(|e| e.kind() == Kind::Recovery)
                .unwrap(),
        );
        let selected = bundles.remove(0);
        assert_eq!(selected.kind(), Kind::Manual);
        assert_eq!(fixture_receipt_digest(&target, &selected), self.source);
        assert_ne!(intent.recovery_receipt_sha256, self.source);
        assert_eq!(
            fixture_receipt_digest(&target, &recovery),
            intent.recovery_receipt_sha256
        );

        let retained = test_exchange::retained_stage(&target).unwrap();
        if let Some(swapped) = swapped {
            let retained = retained.expect("both trees must survive abrupt exit");
            let (old, restored) = if swapped {
                (&retained, &live)
            } else {
                (&live, &retained)
            };
            assert_eq!(object(old), self.original);
            assert_eq!(object(restored), intent.staged_before);
            assert_tree(old, CURRENT);
            assert_tree(restored, SNAPSHOT);
        } else {
            assert!(
                retained.is_none(),
                "an ordinary error should clean the stage"
            );
            assert_eq!(object(&live), self.original);
            assert_tree(&live, CURRENT);
        }
        intent
    }
}

fn selected(target: &backups::Target) -> Entry {
    let mut entries = backups::load(target).unwrap().1;
    assert_eq!(entries.len(), 1);
    let only = entries.remove(0);
    assert_eq!(only.kind(), Kind::Manual);
    only
}

fn run_restore_child(scenario: &Scenario, args: [&str; 2], phase: &str, code: i32) {
    let f = &scenario.fixture;
    let p = f.base.path();
    let registration = serde_json::to_string(&(
        f.index.binding,
        f.index.directory,
        f.index.mount,
        f.witness.directory,
        f.witness.mount,
        &scenario.key,
    ))
    .unwrap();
    let mut command = Command::new(env::current_exe().unwrap());
    command
        .args(args)
        .current_dir(p)
        .env_clear()
        .env(CHILD_PHASE, phase)
        .env(CHILD_TOKEN, child_marker(p))
        .env(REGISTRATION, registration);
    let (status, output) = run_witness_child(&mut command, p);
    assert_eq!(status.code(), Some(code), "{phase}: {status}: {output}");
}

fn interrupted(phase: &str, code: i32) -> Scenario {
    let scenario = Scenario::new();
    run_restore_child(&scenario, ARGS, phase, code);
    scenario
}

fn with_child_registration(
    cwd: &File,
    run: impl FnOnce(Key, &Registry<'_>, &mut FileAuthority<'_>),
) {
    let (binding, index_dir, index_mount, witness_dir, witness_mount, key) =
        serde_json::from_str(&env::var(REGISTRATION).expect("missing fixture registration"))
            .unwrap();
    let key: Key = key;
    assert_eq!(key.slot, SLOT);
    let index = Registration {
        binding,
        directory: index_dir,
        mount: index_mount,
    };
    let witness = WitnessRegistration {
        binding,
        directory: witness_dir,
        mount: witness_mount,
    };
    let (local, independent) = pin_namespaces(cwd, binding);
    let root = RootPin::open(cwd, ROOT_DIR).unwrap();
    let mut authority = FileAuthority::open(&independent, witness, index, root).unwrap();
    let registry = Registry::new(&local, index).unwrap();
    assert!(registry.inspect(&authority).unwrap().is_empty());
    run(key, &registry, &mut authority);
}

#[test]
fn full_restore_hold_survives_exit_around_native_exchange() {
    if let Some((phase, cwd)) = child_fixture(ARGS, &[BEFORE, AFTER]) {
        with_child_registration(&cwd, |key, registry, authority| {
            let (target, _) = open_target(&cwd, &authority.root);
            let result = test_exchange::run(
                &target,
                &selected(&target),
                |evidence| {
                    let intent = intent_at(key, evidence);
                    registry.prepare(authority, &intent).unwrap();
                    assert_locked(&cwd);
                    if phase == BEFORE {
                        process::exit(EXITED_BEFORE);
                    }
                    Ok(())
                },
                || {
                    assert_eq!(phase, AFTER);
                    assert_locked(&cwd);
                    // Native exchange returned success; neither exchange parent
                    // has had its post-exchange sync, nor has cleanup begun.
                    process::exit(EXITED_AFTER);
                },
                &backups::RestoreOps::NATIVE,
            );
            panic!("expected abrupt exit around the native exchange, got {result:?}");
        });
    }

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    for (phase, code) in [(BEFORE, EXITED_BEFORE), (AFTER, EXITED_AFTER)] {
        let scenario = interrupted(phase, code);
        let intent = scenario.assert_pending(Some(phase == AFTER));
        let f = &scenario.fixture;
        let journals = || {
            (
                leaves(&f.base.path().join(INDEX_DIR)),
                leaves(&f.witness_path()),
            )
        };
        let before = journals();
        let observed = if phase == AFTER {
            Observed::RestoredLive
        } else {
            Observed::OriginalLive
        };
        assert_eq!(outcome::assess(&scenario, &scenario.key), Ok(observed));
        runtime.block_on(start::assert_held(&scenario));
        assert_eq!(scenario.assert_pending(Some(phase == AFTER)), intent);
        assert_eq!(journals(), before);
    }
}

#[test]
fn full_restore_does_not_exchange_after_failed_hold_readback() {
    let scenario = Scenario::new();
    let f = &scenario.fixture;
    let expected = {
        let cwd = open_dir(f.base.path());
        let (local, independent) = pin_namespaces(&cwd, f.index.binding);
        let mut authority = f.witness(&independent);
        let registry = f.registry(&local);
        let (target, _) = open_target(&cwd, &authority.root);
        let mut expected = None;
        let result = test_exchange::run(
            &target,
            &selected(&target),
            |evidence| {
                assert_locked(&cwd);
                let intent = intent_at(scenario.key.clone(), evidence);
                let failed = registry.prepare_at(&mut authority, &intent, |target, step| {
                    if (target, step) == (Target::Hold, Before::Readback) {
                        return Err(io::Error::other(FAILED_ACK));
                    }
                    Ok(())
                });
                assert!(
                    matches!(failed, Err(HoldError::Io("verify published record", e)) if e.to_string() == FAILED_ACK)
                );
                expected = Some(intent);
                Err(FAILED_ACK.into())
            },
            || panic!("native exchange ran without the original HOLD acknowledgment"),
            &test_exchange::REJECT_LIVE_EXCHANGE_ATTEMPT,
        );
        assert_eq!(result.unwrap_err(), FAILED_ACK);
        expected.unwrap()
    };
    // Readable bytes after the failed acknowledgment still block that slot.
    assert_eq!(scenario.assert_pending(None), expected);
    assert_eq!(
        outcome::assess(&scenario, &scenario.key).unwrap_err(),
        outcome::NO_RETAINED_TREE
    );
}
