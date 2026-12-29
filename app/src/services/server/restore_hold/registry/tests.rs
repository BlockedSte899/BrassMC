use super::super::{
    tests::{fixture, intent, intent_object, profile, uuid},
    MAX_RECORD,
};
use super::*;
use std::{os::unix::fs::symlink, path::Path};

fn registration(p: &Path) -> Registration {
    let dir = profile(p);
    Registration {
        binding: Binding {
            profile: uuid(1),
            registered_root: uuid(2),
            enrollment: uuid(90),
        },
        directory: Object::from(&dir.metadata().unwrap()),
        mount: Store::new(&dir).unwrap().mount,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Fault {
    BeforeCommit,
    AfterCommit,
}

// Independent fixture state, deliberately not persisted in or reconstructed
// from the profile. This models the contract, not a durable implementation.
struct FixtureAuthority {
    committed: Attestation,
    stale_read: Option<Attestation>,
    unavailable: bool,
    fault: Option<(Enrollment, Fault)>,
}

impl FixtureAuthority {
    fn new(binding: Binding, enrollment: Enrollment) -> Self {
        Self {
            committed: Attestation {
                binding,
                enrollment,
            },
            stale_read: None,
            unavailable: false,
            fault: None,
        }
    }
}

impl Authority for FixtureAuthority {
    fn current(&self) -> io::Result<Attestation> {
        if self.unavailable {
            return Err(io::Error::other("fixture authority unavailable"));
        }
        Ok(self.stale_read.unwrap_or(self.committed))
    }

    fn transition(&mut self, expected: Attestation, next: Enrollment) -> io::Result<()> {
        if expected != self.committed {
            return Err(io::Error::other("stale fixture witness"));
        }
        match (expected.enrollment, next) {
            (Enrollment::UnusedGrant, Enrollment::Provisioning)
            | (Enrollment::Provisioning, Enrollment::Enrolled(0)) => {}
            (Enrollment::Enrolled(from), Enrollment::Enrolled(to)) if from + 1 == to => {}
            _ => panic!("unexpected fixture transition"),
        }
        if self.fault == Some((next, Fault::BeforeCommit)) {
            return Err(io::Error::other("fixture transition did not commit"));
        }
        self.committed.enrollment = next;
        if self.fault == Some((next, Fault::AfterCommit)) {
            return Err(io::Error::other("lost fixture transition acknowledgment"));
        }
        Ok(())
    }

    fn check_selection(&self) -> io::Result<()> {
        // This abstract fixture has no physical root or external selection.
        Ok(())
    }
}

fn initialized(registry: &Registry<'_>, registered: Registration) -> FixtureAuthority {
    let mut authority = FixtureAuthority::new(registered.binding, Enrollment::UnusedGrant);
    registry.initialize(&mut authority).unwrap();
    assert_eq!(authority.committed.enrollment, Enrollment::Enrolled(0));
    authority
}

fn second_intent(first: &Intent) -> Intent {
    let mut second = first.clone();
    second.key.slot = "beta".into();
    second.key.operation = uuid(4);
    second
}

#[test]
fn validated_empty_is_explicit_and_a_lost_index_cannot_reinitialize() {
    let base = fixture();
    let p = base.path();
    let registered = registration(p);
    let mut authority = {
        let dir = profile(p);
        let registry = Registry::new(&dir, registered).unwrap();
        let authority = FixtureAuthority::new(registered.binding, Enrollment::UnusedGrant);
        assert!(matches!(
            registry.inspect(&authority),
            Err(HoldError::EnrollmentState)
        ));
        assert_eq!(fs::read_dir(p.join("profile")).unwrap().count(), 0);
        initialized(&registry, registered)
    };
    let dir = profile(p);
    let registry = Registry::new(&dir, registered).unwrap();
    assert!(registry.inspect(&authority).unwrap().is_empty());
    fs::remove_file(p.join("profile").join(index_name(0))).unwrap();
    assert!(matches!(
        registry.inspect(&authority),
        Err(HoldError::Io(_, e)) if e.kind() == io::ErrorKind::NotFound
    ));
    assert!(registry.initialize(&mut authority).is_err());
    assert_eq!(authority.committed.enrollment, Enrollment::Enrolled(0));
    assert_eq!(fs::read_dir(p.join("profile")).unwrap().count(), 0);
}

fn assert_readable_anchor(registry: &Registry<'_>, registered: Registration) {
    let name = registry.store.anchored_dir().join(index_name(0));
    let (raw, _) = registry.store.read_bytes(&name).unwrap();
    let body = checked_body(&raw, INDEX_HEADER).unwrap();
    let entry: IndexEntry = serde_json::from_slice(body).unwrap();
    assert_eq!(entry.binding, registered.binding);
    assert_eq!(entry.generation, 0);
    assert!(matches!(entry.content, IndexContent::Empty));
}

#[test]
fn readable_anchor_after_local_ack_failure_is_not_enrolled() {
    for fault in [Before::FileSync, Before::DirectorySync, Before::Readback] {
        let base = fixture();
        let p = base.path();
        let registered = registration(p);
        let mut authority = FixtureAuthority::new(registered.binding, Enrollment::UnusedGrant);
        {
            let dir = profile(p);
            let registry = Registry::new(&dir, registered).unwrap();
            assert!(registry
                .initialize_at(&mut authority, |step| {
                    if step == fault {
                        return Err(io::Error::other("interrupted fixture anchor publication"));
                    }
                    Ok(())
                })
                .is_err());
        }
        let dir = profile(p);
        let registry = Registry::new(&dir, registered).unwrap();
        assert_eq!(authority.committed.enrollment, Enrollment::Provisioning);
        assert_readable_anchor(&registry, registered);
        assert!(matches!(
            registry.inspect(&authority),
            Err(HoldError::EnrollmentState)
        ));
        assert!(matches!(
            registry.prepare(&mut authority, &intent(p)),
            Err(HoldError::EnrollmentState)
        ));
        assert!(matches!(
            registry.initialize(&mut authority),
            Err(HoldError::EnrollmentState)
        ));
        // Even simulated loss of the interrupted anchor cannot restore the
        // one-time grant. The registry must not re-create it.
        let anchor = p.join("profile").join(index_name(0));
        fs::remove_file(&anchor).unwrap();
        assert!(matches!(
            registry.initialize(&mut authority),
            Err(HoldError::EnrollmentState)
        ));
        assert!(!anchor.exists());
    }
}

#[test]
fn enrollment_ack_loss_requires_independent_confirmation_not_anchor_bytes() {
    for fault in [Fault::BeforeCommit, Fault::AfterCommit] {
        let base = fixture();
        let p = base.path();
        let registered = registration(p);
        let mut authority = FixtureAuthority::new(registered.binding, Enrollment::UnusedGrant);
        authority.fault = Some((Enrollment::Enrolled(0), fault));
        {
            let dir = profile(p);
            let registry = Registry::new(&dir, registered).unwrap();
            assert!(matches!(
                registry.initialize(&mut authority),
                Err(HoldError::Io("acknowledge trusted registry enrollment", _))
            ));
        }
        let dir = profile(p);
        let registry = Registry::new(&dir, registered).unwrap();
        assert_readable_anchor(&registry, registered);
        authority.unavailable = true;
        assert!(matches!(
            registry.inspect(&authority),
            Err(HoldError::Io("read trusted registry enrollment", _))
        ));
        authority.unavailable = false;
        match fault {
            Fault::BeforeCommit => {
                assert_eq!(authority.committed.enrollment, Enrollment::Provisioning);
                assert!(matches!(
                    registry.inspect(&authority),
                    Err(HoldError::EnrollmentState)
                ));
            }
            Fault::AfterCommit => {
                assert_eq!(authority.committed.enrollment, Enrollment::Enrolled(0));
                assert!(registry.inspect(&authority).unwrap().is_empty());
            }
        }
        assert!(matches!(
            registry.initialize(&mut authority),
            Err(HoldError::EnrollmentState)
        ));
    }
}

#[test]
fn foreign_authority_and_stale_provisioning_grant_do_not_write() {
    let base = fixture();
    let p = base.path();
    let dir = profile(p);
    let registered = registration(p);
    let registry = Registry::new(&dir, registered).unwrap();
    for binding in [
        Binding {
            profile: uuid(8),
            ..registered.binding
        },
        Binding {
            registered_root: uuid(8),
            ..registered.binding
        },
        Binding {
            enrollment: uuid(8),
            ..registered.binding
        },
    ] {
        let mut foreign_grant = FixtureAuthority::new(binding, Enrollment::UnusedGrant);
        assert!(matches!(
            registry.initialize(&mut foreign_grant),
            Err(HoldError::WrongBinding)
        ));
        assert_eq!(foreign_grant.committed.enrollment, Enrollment::UnusedGrant);
        let mut foreign_enrolled = FixtureAuthority::new(binding, Enrollment::Enrolled(0));
        assert!(matches!(
            registry.inspect(&foreign_enrolled),
            Err(HoldError::WrongBinding)
        ));
        assert!(matches!(
            registry.prepare(&mut foreign_enrolled, &intent(p)),
            Err(HoldError::WrongBinding)
        ));
        assert_eq!(
            foreign_enrolled.committed.enrollment,
            Enrollment::Enrolled(0)
        );
    }

    let mut authority = FixtureAuthority::new(registered.binding, Enrollment::UnusedGrant);
    let old_grant = authority.committed;
    authority.fault = Some((Enrollment::Provisioning, Fault::AfterCommit));
    assert!(matches!(
        registry.initialize_at(&mut authority, |_| panic!("unacknowledged grant")),
        Err(HoldError::Io("reserve trusted registry enrollment", _))
    ));
    authority.stale_read = Some(old_grant);
    assert!(matches!(
        registry.initialize_at(&mut authority, |_| panic!("stale grant")),
        Err(HoldError::Io("reserve trusted registry enrollment", _))
    ));
    authority.stale_read = None;
    assert!(matches!(
        registry.inspect(&authority),
        Err(HoldError::EnrollmentState)
    ));
    assert_eq!(authority.committed.enrollment, Enrollment::Provisioning);
    assert_eq!(fs::read_dir(p.join("profile")).unwrap().count(), 0);
}

#[test]
fn reopened_registry_enumerates_verified_holds_without_live_inode_or_metadata() {
    let base = fixture();
    let p = base.path();
    let registered = registration(p);
    let first = intent(p);
    let second = second_intent(&first);
    let mut authority = {
        let dir = profile(p);
        let registry = Registry::new(&dir, registered).unwrap();
        let mut authority = initialized(&registry, registered);
        registry.prepare(&mut authority, &first).unwrap();
        registry.prepare(&mut authority, &second).unwrap();
        authority
    };
    fs::rename(p.join("servers/alpha"), p.join("old")).unwrap();
    fs::rename(p.join("staged"), p.join("servers/alpha")).unwrap();
    fs::write(p.join("servers/alpha/server.json"), b"no longer JSON").unwrap();
    assert_ne!(intent_object(p), first.live_before);

    let dir = profile(p);
    let registry = Registry::new(&dir, registered).unwrap();
    let pending = registry.inspect(&authority).unwrap();
    assert_eq!(pending.len(), 2);
    for (observed, expected) in pending.into_iter().zip([&first, &second]) {
        assert_eq!(observed.key, expected.key);
        assert_eq!(&observed.verified.unwrap(), expected);
    }
    let mut same_slot = first.clone();
    same_slot.key.operation = uuid(5);
    let mut same_operation = first.clone();
    same_operation.key.slot = "gamma".into();
    for conflict in [&first, &same_slot, &same_operation] {
        assert!(matches!(
            registry.prepare(&mut authority, conflict),
            Err(HoldError::OperationConflict)
        ));
    }
    assert_eq!(authority.committed.enrollment, Enrollment::Enrolled(2));
    assert!(!p.join("profile").join(index_name(3)).exists());
}

#[test]
fn absent_corrupt_and_conflicting_hold_still_leave_the_slot_expected() {
    let base = fixture();
    let p = base.path();
    let dir = profile(p);
    let registered = registration(p);
    let registry = Registry::new(&dir, registered).unwrap();
    let mut authority = initialized(&registry, registered);
    let first = intent(p);
    registry.prepare(&mut authority, &first).unwrap();
    let name = registry.store.path(&first.key);
    fs::write(&name, HEADER).unwrap();
    let observed = registry.inspect(&authority).unwrap();
    assert_eq!(observed.len(), 1);
    assert_eq!(observed[0].key, first.key);
    assert!(matches!(
        &observed[0].verified,
        Err(HoldError::InvalidRecord)
    ));

    fs::remove_file(&name).unwrap();
    let observed = registry.inspect(&authority).unwrap();
    assert_eq!(observed.len(), 1);
    assert_eq!(observed[0].key, first.key);
    assert!(matches!(
        &observed[0].verified,
        Err(HoldError::Io(_, e)) if e.kind() == io::ErrorKind::NotFound
    ));
    assert!(registry
        .prepare(&mut authority, &second_intent(&first))
        .is_err());
    assert_eq!(authority.committed.enrollment, Enrollment::Enrolled(1));
    assert!(!name.exists());

    symlink(p.join("source.receipt"), &name).unwrap();
    let observed = registry.inspect(&authority).unwrap();
    assert_eq!(observed[0].key, first.key);
    assert!(matches!(
        &observed[0].verified,
        Err(HoldError::UntrustedStorage)
    ));
    fs::remove_file(&name).unwrap();

    let mut conflict = first.clone();
    conflict.recovery_receipt_sha256 = [42; DIGEST_LEN];
    registry.store.persist(&conflict).unwrap();
    assert_eq!(registry.store.read(&first.key).unwrap(), conflict);
    let observed = registry.inspect(&authority).unwrap();
    assert_eq!(observed[0].key, first.key);
    assert!(matches!(
        &observed[0].verified,
        Err(HoldError::OperationConflict)
    ));
}

#[test]
fn orphan_or_unknown_object_is_never_treated_as_a_clean_profile() {
    let base = fixture();
    let p = base.path();
    let dir = profile(p);
    let registered = registration(p);
    let registry = Registry::new(&dir, registered).unwrap();
    let mut authority = FixtureAuthority::new(registered.binding, Enrollment::UnusedGrant);
    let orphan = intent(p);
    registry.store.persist(&orphan).unwrap();
    assert!(matches!(
        registry.initialize(&mut authority),
        Err(HoldError::UnexpectedEntry)
    ));
    assert_eq!(authority.committed.enrollment, Enrollment::UnusedGrant);
    let name = registry.store.path(&orphan.key);
    fs::remove_file(&name).unwrap();
    registry.initialize(&mut authority).unwrap();
    registry.store.persist(&orphan).unwrap();
    assert!(matches!(
        registry.inspect(&authority),
        Err(HoldError::UnexpectedEntry)
    ));
    assert!(matches!(
        registry.prepare(&mut authority, &second_intent(&orphan)),
        Err(HoldError::UnexpectedEntry)
    ));
    assert_eq!(authority.committed.enrollment, Enrollment::Enrolled(0));
    assert_eq!(registry.store.read(&orphan.key).unwrap(), orphan);
    fs::remove_file(&name).unwrap();
    let unknown = p.join("profile").join(index_name(7));
    symlink(p.join("source.receipt"), &unknown).unwrap();
    assert!(matches!(
        registry.inspect(&authority),
        Err(HoldError::UnexpectedEntry)
    ));
    assert!(fs::symlink_metadata(unknown).unwrap().is_symlink());
}

#[test]
fn stale_replayed_and_missing_generations_are_unknown() {
    let base = fixture();
    let p = base.path();
    let dir = profile(p);
    let registered = registration(p);
    let registry = Registry::new(&dir, registered).unwrap();
    let mut authority = initialized(&registry, registered);
    let first = intent(p);
    let second = second_intent(&first);
    registry.prepare(&mut authority, &first).unwrap();
    let previous = authority.committed;
    registry.prepare(&mut authority, &second).unwrap();
    authority.stale_read = Some(previous);
    assert!(matches!(
        registry.inspect(&authority),
        Err(HoldError::UnexpectedEntry)
    ));
    authority.stale_read = None;
    let one = p.join("profile").join(index_name(1));
    let two = p.join("profile").join(index_name(2));
    let good = fs::read(&two).unwrap();
    fs::copy(&one, &two).unwrap();
    assert!(matches!(
        registry.inspect(&authority),
        Err(HoldError::InvalidIndex)
    ));
    fs::write(&two, good).unwrap();
    let past = fs::read(&one).unwrap();
    fs::remove_file(&one).unwrap();
    assert!(matches!(
        registry.inspect(&authority),
        Err(HoldError::Io(_, e)) if e.kind() == io::ErrorKind::NotFound
    ));
    // Roll back to the old prefix. The fixture witness still requires 2.
    fs::rename(&two, &one).unwrap();
    fs::write(&one, past).unwrap();
    fs::remove_file(registry.store.path(&second.key)).unwrap();
    assert!(registry.inspect(&authority).is_err());
    let oversized =
        FixtureAuthority::new(registered.binding, Enrollment::Enrolled(MAX_GENERATION + 1));
    assert!(matches!(
        registry.inspect(&oversized),
        Err(HoldError::InvalidIndex)
    ));
    let mut full = FixtureAuthority::new(registered.binding, Enrollment::Enrolled(MAX_GENERATION));
    assert!(matches!(
        registry.prepare(&mut full, &first),
        Err(HoldError::IndexFull)
    ));
}

#[test]
fn malformed_or_substituted_index_is_never_empty_evidence() {
    let base = fixture();
    let p = base.path();
    let dir = profile(p);
    let registered = registration(p);
    let registry = Registry::new(&dir, registered).unwrap();
    let authority = initialized(&registry, registered);
    let index = p.join("profile").join(index_name(0));
    let good = fs::read(&index).unwrap();
    let mut corrupt = good.clone();
    corrupt[INDEX_HEADER.len() + DIGEST_LEN] ^= 1;
    let malformed = format!(
        r#"{{"binding":{},"generation":0}}"#,
        serde_json::to_string(&registry.binding).unwrap()
    );
    let digest: [u8; DIGEST_LEN] = Sha256::digest(malformed.as_bytes()).into();
    for image in [
        good[..INDEX_HEADER.len() + DIGEST_LEN].to_vec(),
        corrupt,
        [INDEX_HEADER, digest.as_slice(), malformed.as_bytes()].concat(),
    ] {
        fs::write(&index, image).unwrap();
        assert!(matches!(
            registry.inspect(&authority),
            Err(HoldError::InvalidIndex)
        ));
    }
    fs::write(&index, vec![0; MAX_RECORD + 1]).unwrap();
    assert!(registry.inspect(&authority).is_err());
    let outside = p.join("outside");
    fs::rename(&index, &outside).unwrap();
    fs::write(&outside, &good).unwrap();
    symlink(&outside, &index).unwrap();
    assert!(matches!(
        registry.inspect(&authority),
        Err(HoldError::UntrustedStorage)
    ));
    fs::remove_file(&index).unwrap();
    fs::hard_link(&outside, &index).unwrap();
    assert!(matches!(
        registry.inspect(&authority),
        Err(HoldError::UntrustedStorage)
    ));
    assert_eq!(fs::read(outside).unwrap(), good);
}

#[test]
fn copied_index_does_not_register_a_wrong_parent_profile_root_or_enrollment() {
    let base = fixture();
    let p = base.path();
    let registered = registration(p);
    let dir = profile(p);
    let registry = Registry::new(&dir, registered).unwrap();
    let authority = initialized(&registry, registered);
    for binding in [
        Binding {
            profile: uuid(8),
            ..registered.binding
        },
        Binding {
            registered_root: uuid(8),
            ..registered.binding
        },
        Binding {
            enrollment: uuid(8),
            ..registered.binding
        },
    ] {
        // Simulate a correctly enrolled authority for another registration,
        // presented with the wrong on-disk index.
        let wrong = Registry::new(
            &dir,
            Registration {
                binding,
                ..registered
            },
        )
        .unwrap();
        let foreign = FixtureAuthority::new(binding, authority.committed.enrollment);
        assert!(matches!(
            wrong.inspect(&foreign),
            Err(HoldError::WrongBinding)
        ));
    }
    let other = fixture();
    let leaf = Path::new("profile").join(index_name(0));
    fs::copy(p.join(&leaf), other.path().join(&leaf)).unwrap();
    let wrong_parent = profile(other.path());
    assert!(matches!(
        Registry::new(&wrong_parent, registered),
        Err(HoldError::WrongBinding)
    ));
    assert!(matches!(
        Registry::new(
            &dir,
            Registration {
                mount: registered.mount ^ 1,
                ..registered
            }
        ),
        Err(HoldError::WrongBinding)
    ));
}

#[test]
fn index_acknowledgment_precedes_hold_and_both_precede_any_permission() {
    let phases = [
        (Target::Index, Before::WriteBody),
        (Target::Index, Before::FileSync),
        (Target::Index, Before::DirectorySync),
        (Target::Index, Before::Readback),
        (Target::Hold, Before::WriteBody),
        (Target::Hold, Before::FileSync),
        (Target::Hold, Before::DirectorySync),
        (Target::Hold, Before::Readback),
    ];
    for (idx, fault) in phases.into_iter().enumerate() {
        let base = fixture();
        let p = base.path();
        let first = intent(p);
        let registered = registration(p);
        let (mut authority, observed) = {
            let dir = profile(p);
            let registry = Registry::new(&dir, registered).unwrap();
            let mut authority = initialized(&registry, registered);
            let mut observed = Vec::new();
            let prepared = registry.prepare_at(&mut authority, &first, |target, step| {
                observed.push((target, step));
                if (target, step) == fault {
                    return Err(io::Error::other("interrupted fixture write"));
                }
                Ok(())
            });
            assert!(prepared.is_err(), "{fault:?}");
            (authority, observed)
        };
        assert_eq!(observed.as_slice(), &phases[..=idx], "{fault:?}");
        assert_eq!(authority.committed.enrollment, Enrollment::Enrolled(1));
        let dir = profile(p);
        let registry = Registry::new(&dir, registered).unwrap();
        let observed = registry.inspect(&authority);
        if fault == (Target::Index, Before::WriteBody) {
            assert!(matches!(observed, Err(HoldError::InvalidIndex)));
        } else {
            let pending = observed.unwrap();
            assert_eq!(pending.len(), 1);
            assert_eq!(pending[0].key, first.key);
            if fault.0 == Target::Hold && fault.1 != Before::WriteBody {
                assert_eq!(pending[0].verified.as_ref().unwrap(), &first);
            } else {
                assert!(pending[0].verified.is_err());
            }
        }
        if fault.0 == Target::Index {
            assert!(!registry.store.path(&first.key).exists());
        }
        assert!(registry.prepare(&mut authority, &first).is_err());
        authority.stale_read = Some(Attestation {
            binding: registered.binding,
            enrollment: Enrollment::Enrolled(0),
        });
        assert!(registry.prepare(&mut authority, &first).is_err());
        assert_eq!(authority.committed.enrollment, Enrollment::Enrolled(1));
        assert_eq!(intent_object(p), first.live_before);
    }
}

#[test]
fn same_bytes_at_another_index_inode_do_not_acknowledge_publication() {
    let base = fixture();
    let p = base.path();
    let dir = profile(p);
    let registered = registration(p);
    let registry = Registry::new(&dir, registered).unwrap();
    let mut authority = initialized(&registry, registered);
    let first = intent(p);
    let index = p.join("profile").join(index_name(1));
    let replacement = p.join("profile/synthetic-replacement");
    assert!(matches!(
        registry.prepare_at(&mut authority, &first, |target, step| {
            assert_eq!(target, Target::Index);
            if step == Before::Readback {
                fs::copy(&index, &replacement)?;
                fs::rename(&replacement, &index)?;
            }
            Ok(())
        }),
        Err(HoldError::UntrustedStorage)
    ));
    assert!(!registry.store.path(&first.key).exists());
    let pending = registry.inspect(&authority).unwrap();
    assert_eq!(pending[0].key, first.key);
    assert!(pending[0].verified.is_err());
}

#[test]
fn lost_witness_acknowledgment_leaves_even_an_unchanged_directory_unknown() {
    let base = fixture();
    let p = base.path();
    let registered = registration(p);
    let first = intent(p);
    let mut authority = {
        let dir = profile(p);
        let registry = Registry::new(&dir, registered).unwrap();
        let mut authority = initialized(&registry, registered);
        authority.fault = Some((Enrollment::Enrolled(1), Fault::AfterCommit));
        assert!(registry
            .prepare_at(&mut authority, &first, |_, _| panic!(
                "must not write without the witness acknowledgment"
            ))
            .is_err());
        authority
    };
    let dir = profile(p);
    let registry = Registry::new(&dir, registered).unwrap();
    assert_eq!(authority.committed.enrollment, Enrollment::Enrolled(1));
    assert!(matches!(
        registry.inspect(&authority),
        Err(HoldError::Io(_, e)) if e.kind() == io::ErrorKind::NotFound
    ));
    // A snapshot obtained before the append can pass disk preflight,
    // but compare-and-advance must reject it without any local write.
    authority.stale_read = Some(Attestation {
        binding: registered.binding,
        enrollment: Enrollment::Enrolled(0),
    });
    assert!(matches!(
        registry.prepare_at(&mut authority, &first, |_, _| panic!("stale write")),
        Err(HoldError::Io("advance trusted registry generation", _))
    ));
    authority.stale_read = None;
    assert!(registry.prepare(&mut authority, &first).is_err());
    assert_eq!(authority.committed.enrollment, Enrollment::Enrolled(1));
    assert_eq!(fs::read_dir(p.join("profile")).unwrap().count(), 1);
}
