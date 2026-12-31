use super::{
    outcome::{edit_in_place, exact_intent, id, registered_pair, with_journals, Observation},
    *,
};
use crate::services::{
    server::{
        backups::{test_retention, RestoreOutcome},
        manager,
        restore_hold::hold_name,
        worlds,
    },
    settings::Settings,
};
use std::ffi::OsString;
use test_retention::{Fault, Pinned, EXCHANGE_UNKNOWN, SYNC_UNKNOWN};

mod crash;
mod witness;

const WRONG_ROLES: &str = "retention tree identities/placement do not match HOLD";
const NO_RETENTION: &str = "no independently confirmed retained Restore binding";

#[derive(Debug, PartialEq, Eq)]
struct RetainedOld {
    absolute_path: PathBuf,
    logical_bytes: u64,
}

fn observe(scenario: &Scenario, key: &Key) -> Observation<(Observed, Option<RetainedOld>)> {
    with_journals(&scenario.fixture, |cwd, registry, authority| {
        let (attestation, intent) = exact_retention(registry, authority, key)?;
        let binding = intent.retention.ok_or(NO_RETENTION)?;
        let fixture = Store::new(cwd).map_err(|e| e.to_string())?;
        let target = backups::Target::open(&fixture.anchored_dir().join(ROOT_DIR), &key.slot)?;
        let live = authority.root.pin_live_for(&target)?;
        let retained = Pinned::open(&target, key.operation, binding)?;
        let positions = (id(&live)?, id(retained.tree())?);
        let roles = (intent.live_before, intent.staged_before);
        let (observed, original, restored) = if positions == roles {
            (Observed::OriginalLive, &live, retained.tree())
        } else if positions == (roles.1, roles.0) {
            (Observed::RestoredLive, retained.tree(), &live)
        } else {
            return Err(WRONG_ROLES.into());
        };
        let (_, bundles) = backups::load(&target)?;
        let (source, recovery) = registered_pair(&bundles)?;
        test_exchange::verify_tree(&target, source, intent.source_receipt_sha256, restored)?;
        let logical_bytes = test_exchange::verify_tree(
            &target,
            recovery,
            intent.recovery_receipt_sha256,
            original,
        )?;
        if exact_retention(registry, authority, key)? != (attestation, intent)
            || id(&authority.root.pin_live_for(&target)?)? != positions.0
        {
            return Err(WRONG_ROLES.into());
        }
        let absolute_path = retained.checked_path(&target)?;
        Ok((
            observed,
            (observed == Observed::RestoredLive).then_some(RetainedOld {
                absolute_path,
                logical_bytes,
            }),
        ))
    })
}

fn exact_retention(
    registry: &Registry<'_>,
    authority: &FileAuthority<'_>,
    key: &Key,
) -> Observation<(Attestation, Intent)> {
    let (attestation, intent) = exact_intent(registry, authority, key)?;
    if !matches!(attestation.enrollment, Enrollment::RetainedPending { .. }) {
        return Err(NO_RETENTION.into());
    }
    Ok((attestation, intent))
}

#[derive(Debug, PartialEq, Eq)]
struct Journals {
    hold: Object,
    index: BTreeMap<OsString, Vec<u8>>,
    witness: BTreeMap<OsString, Vec<u8>>,
}

fn journals(scenario: &Scenario) -> Journals {
    let index = scenario.fixture.base.path().join(INDEX_DIR);
    let hold = fs::symlink_metadata(index.join(hold_name(&scenario.key))).unwrap();
    Journals {
        hold: Object::from(&hold),
        index: leaves(&index),
        witness: leaves(&scenario.fixture.witness_path()),
    }
}

struct Prepared {
    intent: Intent,
    journals: Journals,
}

fn run(
    scenario: &Scenario,
    fault: Fault,
    fail_readback: bool,
) -> (Observation<RestoreOutcome>, Option<Prepared>) {
    with_journals(&scenario.fixture, |cwd, registry, authority| {
        let (target, _) = open_target(cwd, &authority.root);
        authority.root.pin_live_for(&target)?;
        let mut prepared = None;
        let result = test_retention::run(
            &target,
            &selected(&target),
            scenario.key.operation,
            fault,
            |evidence| {
                assert_locked(cwd);
                let intent = intent_at(scenario.key.clone(), evidence);
                assert!(intent.retention.is_some(), "retention binding at boundary");
                let write = registry.prepare_at(authority, &intent, |target, step| {
                    if fail_readback && (target, step) == (Target::Hold, Before::Readback) {
                        return Err(io::Error::other(FAILED_ACK));
                    }
                    Ok(())
                });
                prepared = Some(Prepared {
                    intent,
                    journals: journals(scenario),
                });
                if fail_readback {
                    assert!(
                        matches!(write, Err(HoldError::Io("verify published record", e)) if e.to_string() == FAILED_ACK)
                    );
                    return Err(FAILED_ACK.into());
                }
                write.map_err(|e| e.to_string())?;
                authority.root.pin_live_for(&target)?;
                Ok(())
            },
            || assert_locked(cwd),
        );
        Ok((result, prepared))
    })
    .unwrap()
}

fn selected_root(scenario: &Scenario) -> PathBuf {
    scenario.fixture.base.path().join(ROOT_DIR)
}

fn container(scenario: &Scenario) -> PathBuf {
    selected_root(scenario).join(format!(
        ".new-job-retained-{}",
        scenario.key.operation.simple()
    ))
}

fn assert_pending(scenario: &Scenario, prepared: &Prepared) {
    with_journals(&scenario.fixture, |_, registry, authority| {
        let (_, intent) = exact_retention(registry, authority, &scenario.key)?;
        assert_eq!(intent, prepared.intent);
        assert_eq!(intent.live_before, scenario.original);
        assert_eq!(intent.source_receipt_sha256, scenario.source);
        Ok(())
    })
    .unwrap();
    assert_eq!(journals(scenario), prepared.journals);
}

fn assert_retained(scenario: &Scenario, prepared: &Prepared, swapped: bool) {
    let observed = observe(scenario, &scenario.key).unwrap();
    let live_path = selected_root(scenario).join(SLOT);
    let retained_path = container(scenario).join("live");
    let live = open_dir(&live_path);
    let retained = open_dir(&retained_path);
    let (original, restored) = if swapped {
        let expected_path = selected_root(scenario)
            .canonicalize()
            .unwrap()
            .join(container(scenario).file_name().unwrap())
            .join("live");
        let report = RetainedOld {
            absolute_path: expected_path,
            logical_bytes: (META.len() + JAR.len() + CURRENT.len() + REGION.len()) as u64,
        };
        assert_eq!(observed, (Observed::RestoredLive, Some(report)));
        (&retained, &live)
    } else {
        assert_eq!(observed, (Observed::OriginalLive, None));
        (&live, &retained)
    };
    assert_eq!(object(original), scenario.original);
    assert_eq!(object(restored), prepared.intent.staged_before);
    assert_tree(original, CURRENT);
    assert_tree(restored, SNAPSHOT);

    let root = selected_root(scenario);
    let settings = Settings {
        servers_dir: root.to_str().unwrap().into(),
        ..Settings::default()
    };
    let discovered = manager::list_servers(&settings);
    assert_eq!(discovered.len(), 1);
    assert_eq!(discovered[0].id, SLOT);
    assert!(worlds::list_backups_checked(&live_path).unwrap().is_empty());
    let backup_store = root.join(manager::BACKUP_STORE).join(SLOT);
    // Exactly two registered bundles and their store marker, no hidden stage.
    assert_eq!(fs::read_dir(backup_store).unwrap().count(), 3);
    assert_pending(scenario, prepared);
}

#[test]
fn full_restore_retention_keeps_both_roles_after_success_and_uncertain_exchange() {
    for (fault, result, swapped) in [
        (Fault::None, Ok(RestoreOutcome::Applied), true),
        (Fault::ExchangeError, Err(EXCHANGE_UNKNOWN.into()), false),
        (Fault::ExchangeThenError, Err(EXCHANGE_UNKNOWN.into()), true),
        (Fault::RootSync, Err(SYNC_UNKNOWN.into()), true),
        (Fault::ContainerSync, Err(SYNC_UNKNOWN.into()), true),
    ] {
        let scenario = Scenario::new();
        let (call, prepared) = run(&scenario, fault, false);
        assert_eq!(call, result, "{fault:?}");
        assert_retained(&scenario, &prepared.unwrap(), swapped);
    }
}

#[test]
fn full_restore_retention_pre_boundary_failure_only_cleans_owned_stage() {
    let scenario = Scenario::new();
    let expected = container(&scenario);
    let (call, prepared) = run(&scenario, Fault::RejectExchange, true);
    assert_eq!(call.unwrap_err(), FAILED_ACK);
    assert!(!expected.exists());
    let live = open_dir(&selected_root(&scenario).join(SLOT));
    assert_eq!(object(&live), scenario.original);
    assert_tree(&live, CURRENT);
    let prepared = prepared.unwrap();
    assert_pending(&scenario, &prepared);
    assert!(observe(&scenario, &scenario.key).is_err());

    let scenario = Scenario::new();
    let colliding = container(&scenario);
    fs::create_dir(&colliding).unwrap();
    let original = object(&open_dir(&colliding));
    fs::write(colliding.join("keep"), b"foreign contents").unwrap();
    let (call, prepared) = run(&scenario, Fault::RejectExchange, false);
    assert!(call.is_err() && prepared.is_none());
    assert_eq!(object(&open_dir(&colliding)), original);
    assert_eq!(
        fs::read(colliding.join("keep")).unwrap(),
        b"foreign contents"
    );
    let live = open_dir(&selected_root(&scenario).join(SLOT));
    assert_eq!(object(&live), scenario.original);
    assert_tree(&live, CURRENT);
    with_journals(&scenario.fixture, |cwd, registry, authority| {
        assert!(registry.inspect(authority).unwrap().is_empty());
        let (target, _) = open_target(cwd, &authority.root);
        selected(&target); // No Recovery publication or HOLD on a name collision.
        Ok(())
    })
    .unwrap();
}

#[test]
fn full_restore_retention_report_rejects_substitution_and_payload_damage() {
    let scenario = Scenario::new();
    let (call, prepared) = run(&scenario, Fault::None, false);
    assert_eq!(call, Ok(RestoreOutcome::Applied));
    let prepared = prepared.unwrap();
    assert_retained(&scenario, &prepared, true);
    let report = || observe(&scenario, &scenario.key);
    let different_key = Key {
        operation: Uuid::new_v4(),
        ..scenario.key.clone()
    };
    assert!(observe(&scenario, &different_key).is_err());

    let root = selected_root(&scenario);
    let container = container(&scenario);
    let retained = container.join("live");
    let parked = scenario.fixture.base.path().join("parked-retention");
    fs::rename(&container, &parked).unwrap();
    assert!(report().is_err());
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&container)
        .unwrap();
    fs::rename(parked.join("live"), &retained).unwrap();
    assert!(
        report().is_err(),
        "genuine old tree but substituted container"
    );
    fs::rename(&retained, parked.join("live")).unwrap();
    fs::remove_dir(&container).unwrap();
    fs::rename(&parked, &container).unwrap();

    fs::rename(&retained, &parked).unwrap();
    fs::create_dir(&retained).unwrap();
    write_tree(&retained, CURRENT);
    assert_eq!(report().unwrap_err(), WRONG_ROLES);
    fs::rename(&retained, scenario.fixture.base.path().join("substitute")).unwrap();
    symlink(&parked, &retained).unwrap();
    assert!(report().is_err());
    fs::remove_file(&retained).unwrap();
    fs::rename(&parked, &retained).unwrap();

    for path in [
        retained.join("world/region.dat"),
        root.join(SLOT).join("state"),
    ] {
        edit_in_place(
            &path,
            |raw| raw[0] ^= 1,
            || {
                assert_eq!(
                    report().unwrap_err(),
                    "tree differs from registered Restore payload"
                );
            },
        );
    }
    assert_retained(&scenario, &prepared, true);
}
