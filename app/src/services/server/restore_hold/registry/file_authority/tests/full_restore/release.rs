use super::{outcome::Observation, *};
use crate::services::server::{
    manager::BACKUP_STORE,
    restore_hold::{
        hold_name,
        registry::{release::ReleaseEntry, ExpectedHold, INDEX_HEADER},
        DIGEST_LEN,
    },
};

pub(super) const CHANGED: &str =
    "Restore release approval no longer matches the verified assessment";

/// Test operator's affirmative decision for this exact witnessed assessment,
/// not a side effect of reading either journal or verifying the two trees.
pub(super) struct Approval(outcome::Assessment);

impl Approval {
    pub(super) fn approve(reviewed: outcome::Assessment) -> Self {
        Self(reviewed)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Location {
    Local,
    Witness(Part),
}

pub(super) fn record_at(
    scenario: &Scenario,
    approval: &Approval,
    mut before: impl FnMut(Location, Before) -> io::Result<()>,
) -> Observation<()> {
    outcome::with_journals(&scenario.fixture, |cwd, registry, authority| {
        let fresh = outcome::assess_held(cwd, registry, authority, &approval.0.intent.key)?;
        if fresh != approval.0 {
            return Err(CHANGED.into());
        }
        let entry = ReleaseEntry {
            previous_generation: fresh
                .attestation
                .pending_generation()
                .map_err(|e| e.to_string())?,
            hold: ExpectedHold {
                key: fresh.intent.key.clone(),
                intent_digest: Sha256::digest(fresh.intent.body().map_err(|e| e.to_string())?)
                    .into(),
            },
            observed: fresh.observed,
        };
        Registry::check_selection(authority).map_err(|e| e.to_string())?;
        // The same RootPin is still owned by authority. No witness write
        // before local exclusive creation, sync of file/name and readback.
        let next = registry
            .publish_release(authority, fresh.attestation, entry.clone(), |step| {
                before(Location::Local, step)
            })
            .map_err(|e| e.to_string())?;
        at(
            "acknowledge restore release",
            authority.transition_at(fresh.attestation, next, |p, s| {
                before(Location::Witness(p), s)
            }),
        )
        .map_err(|e| e.to_string())?;
        // Never reinterpret a failed transition as a successful release call.
        if registry
            .inspect_release(authority)
            .map_err(|e| e.to_string())?
            != Some((entry, fresh.intent))
        {
            return Err("Restore release confirmation differs".into());
        }
        Ok(())
    })
}

pub(super) fn admit(
    cwd: &File,
    registry: &Registry<'_>,
    authority: &FileAuthority<'_>,
    slot: &str,
) -> Observation<bool> {
    let read = || {
        registry
            .inspect_release(authority)
            .map_err(|e| e.to_string())
    };
    let Some((entry, intent)) = read()? else {
        return Ok(false); // Use ordinary HOLD inspection, which rejects orphan entries.
    };
    if entry.hold.key.slot != slot {
        return Err("Restore release does not cover the selected slot".into());
    }
    let (observed, _) = outcome::verify_locked(cwd, authority, &intent, || {
        Ok(read()?.is_some_and(|(next, selected)| next == entry && selected == intent))
    })?;
    if observed != entry.observed {
        return Err(CHANGED.into());
    }
    Ok(true)
}

#[tokio::test]
async fn explicit_release_reopens_both_outcomes_without_starting() {
    for (phase, code, observed) in [
        (BEFORE, EXITED_BEFORE, Observed::OriginalLive),
        (AFTER, EXITED_AFTER, Observed::RestoredLive),
    ] {
        let scenario = interrupted(phase, code);
        let f = &scenario.fixture;
        let index = f.base.path().join(INDEX_DIR);
        let witness = f.witness_path();
        let review = outcome::review(&scenario, &scenario.key).unwrap();
        assert_eq!(review.observed, observed);
        let approval = Approval::approve(review);
        start::assert_held(&scenario).await;

        let cwd = open_dir(f.base.path());
        let mut readbacks = Vec::new();
        let old_index = leaves(&index);
        let old_witness = leaves(&witness);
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
                Location::Witness(Part::Seal)
            ]
        );

        let history = leaves(&index);
        assert_eq!(history.len(), old_index.len() + 1);
        for (name, frame) in old_index {
            assert_eq!(history.get(&name), Some(&frame));
        }
        let sealed = leaves(&witness);
        assert_eq!(sealed.len(), old_witness.len() + 2);
        for (name, frame) in old_witness {
            assert_eq!(sealed.get(&name), Some(&frame));
        }

        outcome::with_journals(f, |cwd, registry, authority| {
            let (entry, intent) = registry.inspect_release(authority).unwrap().unwrap();
            assert_eq!(entry.previous_generation, 1);
            assert_eq!(entry.observed, observed);
            assert_eq!(intent, approval.0.intent);
            assert!(registry.inspect(authority).is_err());
            assert!(admit(cwd, registry, authority, "beta").is_err());
            assert!(registry
                .prepare(authority, &second_intent(&intent))
                .is_err());
            let terminal = authority.current().unwrap();
            assert!(authority
                .transition(terminal, Enrollment::Enrolled(3))
                .is_err());
            Ok(())
        })
        .unwrap();
        assert!(record_at(&scenario, &approval, |_, _| panic!("reused an approval")).is_err());
        // Both real entry points run separately, only after release returned.
        // Each rechecks the archived contents and retained placements twice.
        start::assert_released(&scenario).await;
        assert_eq!((leaves(&index), leaves(&witness)), (history, sealed));
    }
}

#[tokio::test]
async fn release_refuses_changed_assessment_without_writing() {
    let scenario = interrupted(AFTER, EXITED_AFTER);
    let f = &scenario.fixture;
    let base = f.base.path();
    let journals = || (leaves(&base.join(INDEX_DIR)), leaves(&f.witness_path()));
    let before = journals();
    let approval = Approval::approve(outcome::review(&scenario, &scenario.key).unwrap());
    let reject = |approval: &Approval, reason: &str| {
        let error = record_at(&scenario, approval, |_, _| {
            panic!("wrote on stale approval")
        })
        .unwrap_err();
        assert!(error.contains(reason), "expected {reason:?}: {error}");
        assert_eq!(journals(), before);
    };

    let mut stale = outcome::review(&scenario, &scenario.key).unwrap();
    stale.attestation.enrollment = Enrollment::Enrolled(0);
    reject(&Approval::approve(stale), CHANGED);

    let mut wrong_intent = outcome::review(&scenario, &scenario.key).unwrap();
    wrong_intent.intent.source_receipt_sha256[0] ^= 1;
    reject(&Approval::approve(wrong_intent), CHANGED);

    let live = base.join(ROOT_DIR).join(SLOT);
    let retained = fs::read_dir(base.join(ROOT_DIR).join(BACKUP_STORE).join(SLOT))
        .unwrap()
        .map(|e| e.unwrap())
        .find(|e| e.file_name().as_encoded_bytes().starts_with(b".restore-"))
        .unwrap()
        .path()
        .join("live");
    outcome::edit_in_place(
        &retained.join("world/region.dat"),
        |raw| raw[0] ^= 1,
        || reject(&approval, "tree differs"),
    );

    // The other placement can itself be verified, but it was not approved.
    let parked = base.join("role-swap");
    fs::rename(&live, &parked).unwrap();
    fs::rename(&retained, &live).unwrap();
    fs::rename(&parked, &retained).unwrap();
    assert_eq!(
        outcome::assess(&scenario, &scenario.key),
        Ok(Observed::OriginalLive)
    );
    reject(&approval, CHANGED);
    start::assert_held(&scenario).await;
}

#[tokio::test]
async fn start_requires_exact_release_and_retained_evidence() {
    let scenario = interrupted(AFTER, EXITED_AFTER);
    let f = &scenario.fixture;
    let base = f.base.path();
    let approval = Approval::approve(outcome::review(&scenario, &scenario.key).unwrap());
    record_at(&scenario, &approval, |_, _| Ok(())).unwrap();

    let index = base.join(INDEX_DIR);
    let entry = index.join(index_name(2));
    let park = base.join("parked-evidence");
    for path in [&entry, &index.join(hold_name(&scenario.key))] {
        fs::rename(path, &park).unwrap();
        start::assert_unknown(&scenario, "Restore HOLD: find expected record:").await;
        assert!(!path.exists());
        fs::rename(&park, path).unwrap();
    }

    // An older, otherwise sealed witness prefix cannot bless the orphan entry.
    let witness = f.witness_path();
    let seq = sequence(Enrollment::Enrolled(2)).unwrap();
    let tail = [state_name(seq), seal_name(seq)];
    for leaf in &tail {
        fs::rename(witness.join(leaf), base.join(leaf)).unwrap();
    }
    start::assert_unknown(&scenario, "Unexpected object").await;
    for leaf in &tail {
        fs::rename(base.join(leaf), witness.join(leaf)).unwrap();
    }

    // A valid local checksum on the same inode cannot change the witnessed decision.
    let frame = fs::read(&entry).unwrap();
    let mut conflicting = frame.clone();
    let (checksum, body) = conflicting[INDEX_HEADER.len()..].split_at_mut(DIGEST_LEN);
    let offset = body.windows(12).position(|s| s == b"RestoredLive").unwrap();
    body[offset..offset + 12].copy_from_slice(b"OriginalLive");
    checksum.copy_from_slice(&Sha256::digest(body));
    fs::write(&entry, conflicting).unwrap();
    start::assert_unknown(&scenario, "Conflicting restore HOLD").await;
    fs::write(&entry, frame).unwrap();

    fs::rename(&entry, &park).unwrap();
    fs::copy(&park, &entry).unwrap(); // Same bytes, not the witnessed object.
    start::assert_unknown(&scenario, "Conflicting restore HOLD").await;
    fs::remove_file(&entry).unwrap();
    fs::rename(&park, &entry).unwrap();
    start::assert_released(&scenario).await;

    // Confirmation alone is not enough on a fresh Start: both roles must
    // still match the approved evidence.
    let root = base.join(ROOT_DIR);
    let state = root.join(SLOT).join("state");
    fs::write(&state, b"changed").unwrap();
    start::assert_unknown(&scenario, "tree differs").await;
    fs::write(&state, SNAPSHOT).unwrap();

    let backup_store = root.join(BACKUP_STORE).join(SLOT);
    let children = fs::read_dir(backup_store)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect::<Vec<_>>();
    let stage = children
        .iter()
        .find(|path| {
            path.file_name()
                .unwrap()
                .as_encoded_bytes()
                .starts_with(b".restore-")
        })
        .unwrap();
    fs::rename(stage, &park).unwrap();
    start::assert_unknown(&scenario, outcome::NO_RETAINED_TREE).await;
    assert!(!stage.exists());
    fs::rename(&park, stage).unwrap();

    let receipts = children
        .iter()
        .map(|path| path.join("receipt.json"))
        .filter(|path| path.is_file())
        .collect::<Vec<_>>();
    assert_eq!(receipts.len(), 2);
    for receipt in receipts {
        fs::rename(&receipt, &park).unwrap();
        start::assert_unknown(
            &scenario,
            "no unique registered source and recovery bundles",
        )
        .await;
        assert!(!receipt.exists());
        fs::rename(&park, &receipt).unwrap();
    }

    start::assert_release_lost_at_lookup(&scenario, entry.clone()).await;
    assert!(!entry.exists());
}

pub(super) async fn assert_release_errors(fixture: impl Fn() -> Scenario) {
    const FAILED: &str = "fixture lost release acknowledgment";
    for (location, step) in [
        (Location::Local, Before::WriteBody),
        (Location::Local, Before::Readback),
        (Location::Witness(Part::State), Before::Readback),
        (Location::Witness(Part::Seal), Before::Readback),
    ] {
        let scenario = fixture();
        let f = &scenario.fixture;
        let witness = f.witness_path();
        let old_witness = leaves(&witness);
        let approval = Approval::approve(outcome::review(&scenario, &scenario.key).unwrap());
        let error = record_at(&scenario, &approval, |loc, checkpoint| {
            if (loc, checkpoint) == (location, step) {
                return Err(io::Error::other(FAILED));
            }
            Ok(())
        })
        .unwrap_err();
        assert!(error.contains(FAILED), "{location:?} {step:?}: {error}");
        assert!(record_at(&scenario, &approval, |_, _| panic!("resumed release")).is_err());
        match location {
            Location::Local => {
                assert_eq!(leaves(&witness), old_witness);
                start::assert_unknown(&scenario, "Unexpected object").await;
            }
            Location::Witness(part) => {
                let blocked = "Restore HOLD: read trusted registry enrollment:";
                if part == Part::Seal {
                    // Both files currently corroborate the reference; only a
                    // fresh inspection and assessment can use that evidence.
                    start::assert_released(&scenario).await;
                    let confirmed = f.witness(&open_dir(&witness)).current().unwrap();
                    assert!(confirmed.enrollment.terminal());
                    let seq = sequence(confirmed.enrollment).unwrap();
                    fs::remove_file(witness.join(seal_name(seq))).unwrap();
                }
                start::assert_unknown(&scenario, blocked).await;
            }
        }
    }
}

#[tokio::test]
async fn release_errors_do_not_acknowledge_or_resume_publication() {
    assert_release_errors(|| interrupted(BEFORE, EXITED_BEFORE)).await;
}
