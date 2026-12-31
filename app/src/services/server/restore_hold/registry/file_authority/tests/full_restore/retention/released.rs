use super::super::release::{admit, assert_release_errors, record_at, Approval, Location, CHANGED};
use super::*;

const UNKNOWN_WITNESS: &str = "Restore HOLD: read trusted registry enrollment:";
const CONFLICT: &str = "Conflicting restore HOLD operation or slot";
const MISSING_RECORD: &str = "Restore HOLD: find expected record:";

fn applied() -> Scenario {
    let scenario = Scenario::new();
    assert_eq!(
        run(&scenario, Fault::None, false).0,
        Ok(RestoreOutcome::Applied)
    );
    scenario
}

fn approve(scenario: &Scenario) -> Approval {
    Approval::approve(outcome::review(scenario, &scenario.key).unwrap())
}

fn swap_roles(live: &Path, retained: &Path, parked: &Path) {
    fs::rename(live, parked).unwrap();
    fs::rename(retained, live).unwrap();
    fs::rename(parked, retained).unwrap();
}

#[tokio::test]
async fn retained_release_approves_each_authenticated_crash_placement() {
    for observed in [Observed::OriginalLive, Observed::RestoredLive] {
        let scenario = crash::interrupted(observed);
        let cwd = open_dir(scenario.fixture.base.path());
        let review = outcome::review(&scenario, &scenario.key).unwrap();
        assert_eq!(review.observed, observed);
        let Enrollment::RetainedPending { intent_digest } = review.attestation.enrollment else {
            panic!("expected retained pending witness");
        };
        let prepared = Prepared {
            intent: review.intent.clone(),
            journals: journals(&scenario),
        };
        let swapped = observed == Observed::RestoredLive;
        assert_retained(&scenario, &prepared, swapped);
        start::assert_held(&scenario).await;

        let approval = Approval::approve(review);
        let mut readbacks = Vec::new();
        record_at(&scenario, &approval, |location, step| {
            assert_locked(&cwd);
            if step == Before::Readback {
                readbacks.push(location);
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(
            readbacks,
            [
                Location::Local,
                Location::Witness(Part::State),
                Location::Witness(Part::Seal),
            ]
        );
        let released = journals(&scenario);
        assert_eq!(released.hold, prepared.journals.hold);
        assert_eq!(released.index.len(), prepared.journals.index.len() + 1);
        assert_eq!(released.witness.len(), prepared.journals.witness.len() + 2);
        for (name, frame) in &prepared.journals.index {
            assert_eq!(released.index.get(name), Some(frame));
        }
        for (name, frame) in &prepared.journals.witness {
            assert_eq!(released.witness.get(name), Some(frame));
        }

        start::assert_released(&scenario).await;
        with_journals(&scenario.fixture, |cwd, registry, authority| {
            let (entry, intent) = registry.inspect_release(authority).unwrap().unwrap();
            let terminal = authority.current().unwrap();
            assert!(matches!(terminal.enrollment, Enrollment::RetainedReleased {
                intent_digest: released, reference,
            } if released == intent_digest && reference.generation == 2));
            assert!(registry.inspect(authority).is_err());
            assert!(admit(cwd, registry, authority, "beta").is_err());
            assert!(authority
                .transition(terminal, Enrollment::Enrolled(3))
                .is_err());
            assert_eq!(entry.observed, observed);
            assert_eq!(intent, prepared.intent);
            let (target, live) = open_target(cwd, &authority.root);
            let retained =
                Pinned::open(&target, scenario.key.operation, intent.retention.unwrap())?;
            let (old, restored) = if swapped {
                (retained.tree(), &live)
            } else {
                (&live, retained.tree())
            };
            assert_eq!(object(old), intent.live_before);
            assert_eq!(object(restored), intent.staged_before);
            assert_tree(old, CURRENT);
            assert_tree(restored, SNAPSHOT);
            Ok(())
        })
        .unwrap();
        assert!(record_at(&scenario, &approval, |_, _| panic!(
            "reused retained approval"
        ))
        .is_err());
        assert_eq!(journals(&scenario), released);
    }
}

#[tokio::test]
async fn retained_release_refuses_stale_tree_placement_and_container_approval() {
    let scenario = applied();
    let approval = approve(&scenario);
    let before = journals(&scenario);
    let reject = |reason: &str| {
        let error =
            record_at(&scenario, &approval, |_, _| panic!("wrote stale release")).unwrap_err();
        assert!(error.contains(reason), "expected {reason:?}: {error}");
        assert_eq!(journals(&scenario), before);
    };
    let base = scenario.fixture.base.path();
    let live = selected_root(&scenario).join(SLOT);
    let container = container(&scenario);
    let retained = container.join("live");
    let parked = base.join("parked-approval");
    edit_in_place(
        &retained.join("world/region.dat"),
        |raw| raw[0] ^= 1,
        || reject("tree differs"),
    );

    swap_roles(&live, &retained, &parked);
    assert_eq!(
        outcome::assess(&scenario, &scenario.key),
        Ok(Observed::OriginalLive)
    );
    reject(CHANGED);
    swap_roles(&live, &retained, &parked);

    fs::rename(&container, &parked).unwrap();
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&container)
        .unwrap();
    fs::rename(parked.join("live"), &retained).unwrap();
    reject("Backup or server folder changed");
    assert_tree(&open_dir(&retained), CURRENT);
    start::assert_held(&scenario).await;
}

#[tokio::test]
async fn retained_release_requires_the_sealed_predecessor_and_same_digest() {
    let scenario = applied();
    record_at(&scenario, &approve(&scenario), |_, _| Ok(())).unwrap();
    let released = journals(&scenario);
    let enrollment = with_journals(&scenario.fixture, |_, _, authority| {
        Ok(authority.current().unwrap().enrollment)
    })
    .unwrap();
    let Enrollment::RetainedReleased {
        intent_digest,
        reference,
    } = enrollment
    else {
        panic!("expected retained terminal witness");
    };
    let mut different = intent_digest;
    different[0] ^= 1;
    let witness = scenario.fixture.witness_path();
    let base = scenario.fixture.base.path();
    let seq = sequence(enrollment).unwrap();
    let names = [state_name(seq), seal_name(seq)];
    for name in &names {
        fs::rename(witness.join(name), base.join(name)).unwrap();
    }
    start::assert_unknown(&scenario, "Unexpected object").await; // Local release is orphaned.

    for invalid in [
        Enrollment::Released(reference),
        Enrollment::RetainedReleased {
            intent_digest: different,
            reference,
        },
    ] {
        with_journals(&scenario.fixture, |_, registry, authority| {
            let pending = authority.current().unwrap();
            assert_eq!(
                pending.enrollment,
                Enrollment::RetainedPending { intent_digest }
            );
            assert!(authority.transition(pending, invalid).is_err());
            assert_eq!(authority.current().unwrap(), pending);
            // Deliberately bypass the transition in this fixture: even valid
            // state/seal bytes with this predecessor must fail on reopen.
            let physical = authority.root.observe(authority.binding).unwrap();
            authority
                .publish_step(invalid, physical, |_, _| Ok(()))
                .unwrap();
            assert!(matches!(
                authority.observe(),
                Err(HoldError::EnrollmentState)
            ));
            assert!(registry.inspect_release(authority).is_err());
            Ok(())
        })
        .unwrap();
        start::assert_unknown(&scenario, UNKNOWN_WITNESS).await;
        for name in &names {
            fs::remove_file(witness.join(name)).unwrap();
        }
    }
    // Also reject the genuine terminal pair after a valid but ordinary
    // predecessor is substituted at the same sequence number.
    let pending_seq = sequence(Enrollment::RetainedPending { intent_digest }).unwrap();
    let preceding = [state_name(pending_seq), seal_name(pending_seq)];
    for name in &preceding {
        fs::rename(witness.join(name), base.join(name)).unwrap();
    }
    with_journals(&scenario.fixture, |_, _, authority| {
        let anchor = authority.current().unwrap();
        assert_eq!(anchor.enrollment, Enrollment::Enrolled(0));
        authority
            .transition(anchor, Enrollment::Enrolled(1))
            .unwrap();
        Ok(())
    })
    .unwrap();
    for name in &names {
        fs::rename(base.join(name), witness.join(name)).unwrap();
    }
    start::assert_unknown(&scenario, UNKNOWN_WITNESS).await;
    for name in &preceding {
        fs::rename(base.join(name), witness.join(name)).unwrap();
    }
    start::assert_released(&scenario).await;
    assert_eq!(journals(&scenario), released);
}

#[tokio::test]
async fn retained_release_stays_blocked_when_required_evidence_is_lost() {
    let scenario = applied();
    let review = outcome::review(&scenario, &scenario.key).unwrap();
    let mut stripped = review.intent.clone();
    stripped.retention = None;
    record_at(&scenario, &Approval::approve(review), |_, _| Ok(())).unwrap();
    let released = journals(&scenario);
    let base = scenario.fixture.base.path();
    let index = base.join(INDEX_DIR);
    let park = base.join("parked-release-evidence");
    let release_path = index.join(index_name(2));
    for path in [&index.join(hold_name(&scenario.key)), &release_path] {
        fs::rename(path, &park).unwrap();
        start::assert_unknown(&scenario, MISSING_RECORD).await;
        assert!(!path.exists());
        fs::rename(&park, path).unwrap();
    }
    fs::rename(&release_path, &park).unwrap();
    fs::copy(&park, &release_path).unwrap(); // Same frame, not the sealed object.
    start::assert_unknown(&scenario, CONFLICT).await;
    fs::rename(&park, &release_path).unwrap();

    witness::rewrite_local_pair(&scenario, &stripped);
    start::assert_unknown(&scenario, CONFLICT).await;
    for (name, bytes) in &released.index {
        fs::write(index.join(name), bytes).unwrap();
    }

    let retained = container(&scenario).join("live");
    fs::rename(&retained, &park).unwrap();
    start::assert_unknown(&scenario, "Backup or server folder changed").await;
    fs::rename(&park, &retained).unwrap();

    let live = selected_root(&scenario).join(SLOT);
    swap_roles(&live, &retained, &park);
    start::assert_unknown(&scenario, CHANGED).await;
    swap_roles(&live, &retained, &park);

    let region = retained.join("world/region.dat");
    fs::set_permissions(&region, fs::Permissions::from_mode(0o600)).unwrap();
    start::assert_unknown(&scenario, "tree differs").await;
    fs::set_permissions(&region, fs::Permissions::from_mode(0o700)).unwrap();

    let store = selected_root(&scenario)
        .join(manager::BACKUP_STORE)
        .join(SLOT);
    let receipts: Vec<_> = fs::read_dir(store)
        .unwrap()
        .map(|entry| entry.unwrap().path().join("receipt.json"))
        .filter(|path| path.is_file())
        .collect();
    assert_eq!(receipts.len(), 2);
    for receipt in receipts {
        fs::rename(&receipt, &park).unwrap();
        start::assert_unknown(
            &scenario,
            "no unique registered source and recovery bundles",
        )
        .await;
        fs::rename(&park, receipt).unwrap();
    }
    assert_eq!(journals(&scenario), released);
    start::assert_released(&scenario).await;
    for boot in [false, true] {
        start::assert_evidence_lost_at_lookup(&scenario, boot, region.clone(), "tree differs")
            .await;
        assert!(!region.exists());
        fs::write(&region, REGION).unwrap();
        fs::set_permissions(&region, fs::Permissions::from_mode(0o700)).unwrap();
    }
    assert_eq!(journals(&scenario), released);
}

#[tokio::test]
async fn retained_release_errors_require_fresh_complete_confirmation() {
    assert_release_errors(applied).await;
}
