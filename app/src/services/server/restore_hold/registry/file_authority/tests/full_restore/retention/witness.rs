use super::*;
use crate::services::server::restore_hold::{
    registry::{release::ReleaseEntry, ExpectedHold, IndexContent, INDEX_HEADER},
    RetentionBinding, HEADER,
};

const CONFLICT: &str = "Conflicting restore HOLD operation or slot";

fn binding_at(scenario: &Scenario, container: &Path) -> RetentionBinding {
    let dir = open_dir(container);
    let object = object(&dir);
    RetentionBinding {
        operation: scenario.key.operation,
        device: object.device,
        inode: object.inode,
        mount: Store::new(&dir).unwrap().mount,
    }
}

fn expected_hold(intent: &Intent) -> ExpectedHold {
    ExpectedHold {
        key: intent.key.clone(),
        intent_digest: Sha256::digest(intent.body().unwrap()).into(),
    }
}

fn rewrite_frame(path: &Path, header: &[u8], body: &[u8]) {
    let digest: [u8; 32] = Sha256::digest(body).into();
    fs::write(path, [header, digest.as_slice(), body].concat()).unwrap();
}

// Deliberate fixture corruption: change both local records coherently, without
// access to the sealed witness. These are still valid files and checksums.
pub(super) fn rewrite_local_pair(scenario: &Scenario, intent: &Intent) {
    with_journals(&scenario.fixture, |_, registry, _| {
        let body = intent.body().unwrap();
        let index = registry
            .index_body(1, IndexContent::Pending(expected_hold(intent)))
            .unwrap();
        rewrite_frame(&registry.store.path(&intent.key), HEADER, &body);
        rewrite_frame(
            &registry.store.anchored_dir().join(index_name(1)),
            INDEX_HEADER,
            &index,
        );
        assert_eq!(registry.store.read(&intent.key).unwrap(), *intent);
        Ok(())
    })
    .unwrap();
}

async fn assert_conflict(scenario: &Scenario) {
    assert_eq!(observe(scenario, &scenario.key).unwrap_err(), CONFLICT);
    with_journals(&scenario.fixture, |_, registry, authority| {
        assert!(matches!(
            registry.inspect(authority),
            Err(HoldError::OperationConflict)
        ));
        assert!(registry.inspect_release(authority).unwrap().is_none());
        Ok(())
    })
    .unwrap();
    start::assert_unknown(scenario, CONFLICT).await;
}

#[tokio::test]
async fn full_restore_retention_witness_refuses_local_rewrite_and_lost_evidence() {
    let scenario = Scenario::new();
    let (call, prepared) = run(&scenario, Fault::None, false);
    assert_eq!(call, Ok(RestoreOutcome::Applied));
    let prepared = prepared.unwrap();
    assert_retained(&scenario, &prepared, true);
    start::assert_held(&scenario).await;
    with_journals(&scenario.fixture, |_, registry, authority| {
        let next = Intent {
            retention: None,
            ..second_intent(&prepared.intent)
        };
        assert!(matches!(
            registry.prepare(authority, &next),
            Err(HoldError::EnrollmentState)
        ));
        let pending = authority.current().unwrap();
        assert!(authority
            .transition(pending, Enrollment::Enrolled(2))
            .is_err());
        let mut different = expected_hold(&prepared.intent);
        different.intent_digest[0] ^= 1;
        let entry = ReleaseEntry {
            previous_generation: 1,
            hold: different,
            observed: Observed::RestoredLive,
        };
        assert!(matches!(
            registry.publish_release(authority, pending, entry, |_| panic!(
                "wrote mismatched release"
            )),
            Err(HoldError::OperationConflict)
        ));
        assert!(registry.inspect_release(authority).unwrap().is_none());
        Ok(())
    })
    .unwrap();
    assert_eq!(journals(&scenario), prepared.journals);

    let base = scenario.fixture.base.path();
    let container = container(&scenario);
    let parked = base.join("parked-container");
    fs::rename(&container, &parked).unwrap();
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&container)
        .unwrap();
    fs::rename(parked.join("live"), container.join("live")).unwrap();
    let forged = Intent {
        retention: Some(binding_at(&scenario, &container)),
        ..prepared.intent.clone()
    };
    assert_ne!(forged.retention, prepared.intent.retention);
    with_journals(&scenario.fixture, |cwd, _, authority| {
        let (target, _) = open_target(cwd, &authority.root);
        let candidate = Pinned::open(&target, scenario.key.operation, forged.retention.unwrap())?;
        assert_eq!(object(candidate.tree()), scenario.original);
        assert_tree(candidate.tree(), CURRENT);
        Ok(())
    })
    .unwrap();
    rewrite_local_pair(&scenario, &forged);
    assert_conflict(&scenario).await;
    rewrite_local_pair(
        &scenario,
        &Intent {
            retention: None,
            ..forged
        },
    );
    assert_conflict(&scenario).await;

    fs::rename(container.join("live"), parked.join("live")).unwrap();
    fs::remove_dir(&container).unwrap();
    fs::rename(&parked, &container).unwrap();
    for (name, bytes) in &prepared.journals.index {
        fs::write(base.join(INDEX_DIR).join(name), bytes).unwrap();
    }

    // Preserve the witnessed digest and HOLD filename but inject another
    // logical slot in the local index. It must not unblock the original slot.
    let index = base.join(INDEX_DIR).join(index_name(1));
    let index_bytes = fs::read(&index).unwrap();
    with_journals(&scenario.fixture, |_, registry, _| {
        let mut wrong_slot = expected_hold(&prepared.intent);
        wrong_slot.key.slot = "beta".into();
        let body = registry
            .index_body(1, IndexContent::Pending(wrong_slot))
            .unwrap();
        rewrite_frame(&index, INDEX_HEADER, &body);
        Ok(())
    })
    .unwrap();
    let wrong_binding = "Restore HOLD does not match the expected binding";
    assert_eq!(
        observe(&scenario, &scenario.key).unwrap_err(),
        wrong_binding
    );
    start::assert_unknown(&scenario, wrong_binding).await;
    fs::write(&index, index_bytes).unwrap();

    let hold = base.join(INDEX_DIR).join(hold_name(&scenario.key));
    fs::rename(&hold, &parked).unwrap();
    assert!(observe(&scenario, &scenario.key).is_err());
    start::assert_unknown(&scenario, "Restore HOLD: find expected record:").await;
    fs::rename(&parked, &hold).unwrap();

    let witness = scenario.fixture.witness_path();
    let enrollment = Enrollment::RetainedPending {
        intent_digest: expected_hold(&prepared.intent).intent_digest,
    };
    let seq = sequence(enrollment).unwrap();
    let seal = seal_name(seq);
    let state = state_name(seq);
    let state_path = witness.join(&state);
    let state_bytes = fs::read(&state_path).unwrap();
    let mut damaged = state_bytes.clone();
    damaged[0] ^= 1;
    fs::write(&state_path, damaged).unwrap();
    assert!(observe(&scenario, &scenario.key).is_err());
    start::assert_unknown(&scenario, "Restore HOLD: read trusted registry enrollment:").await;
    fs::write(&state_path, state_bytes).unwrap();

    fs::rename(witness.join(&seal), base.join(&seal)).unwrap();
    assert!(observe(&scenario, &scenario.key).is_err());
    start::assert_unknown(&scenario, "Restore HOLD: read trusted registry enrollment:").await;
    // Even a now-complete but older witness prefix cannot bless the retained local pair.
    fs::rename(witness.join(&state), base.join(&state)).unwrap();
    assert!(observe(&scenario, &scenario.key).is_err());
    start::assert_unknown(&scenario, "Unexpected object").await;
    for leaf in [state, seal] {
        fs::rename(base.join(&leaf), witness.join(&leaf)).unwrap();
    }
    assert_retained(&scenario, &prepared, true);
    start::assert_held(&scenario).await;
}

#[tokio::test]
async fn full_restore_ordinary_witness_does_not_authorize_local_retention_binding() {
    let scenario = interrupted(AFTER, EXITED_AFTER);
    let legacy = scenario.assert_pending(Some(true));
    assert_eq!(observe(&scenario, &scenario.key).unwrap_err(), NO_RETENTION);
    start::assert_held(&scenario).await;

    let container = container(&scenario);
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&container)
        .unwrap();
    let injected = Intent {
        retention: Some(binding_at(&scenario, &container)),
        ..legacy
    };
    let before = journals(&scenario);
    with_journals(&scenario.fixture, |_, registry, authority| {
        assert!(matches!(
            registry.prepare(authority, &injected),
            Err(HoldError::EnrollmentState)
        ));
        Ok(())
    })
    .unwrap();
    assert_eq!(journals(&scenario), before);
    rewrite_local_pair(&scenario, &injected);
    assert_conflict(&scenario).await;
}
