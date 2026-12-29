use super::super::super::tests::{
    child_fixture, child_marker, fixture, intent, intent_object, profile, uuid, CHILD_PHASE,
    CHILD_TOKEN,
};
use super::super::{index_name, Intent, Registry, Target};
use super::*;
use std::{
    env,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::{self, Command},
};

const AUTHORITY_DIR: &str = "authority";
const INDEX_DIR: &str = "profile";

struct Fixture {
    base: tempfile::TempDir,
    index: Registration,
    witness: WitnessRegistration,
}

impl Fixture {
    fn new() -> Self {
        let base = fixture();
        let parent = base.path().join(AUTHORITY_DIR);
        fs::DirBuilder::new().mode(0o700).create(&parent).unwrap();
        File::open(base.path()).unwrap().sync_all().unwrap();
        let witness = FileAuthority::provision(&open_dir(&parent), uuid(1), uuid(2)).unwrap();
        let dir = profile(base.path());
        let index = Registration {
            binding: witness.binding,
            directory: Object::from(&dir.metadata().unwrap()),
            mount: Store::new(&dir).unwrap().mount,
        };
        Self {
            base,
            index,
            witness,
        }
    }

    fn witness_path(&self) -> PathBuf {
        witness_path(self.base.path(), self.witness.binding)
    }

    fn witness<'a>(&self, dir: &'a File) -> FileAuthority<'a> {
        FileAuthority::open(dir, self.witness, self.index).unwrap()
    }

    fn registry<'a>(&self, dir: &'a File) -> Registry<'a> {
        Registry::new(dir, self.index).unwrap()
    }

    fn assert_live_unchanged(&self, expected: &Intent) {
        assert_eq!(intent_object(self.base.path()), expected.live_before);
        assert_eq!(
            fs::read(self.base.path().join("servers/alpha/server.json")).unwrap(),
            br#"{"id":"alpha"}"#
        );
    }
}

fn witness_path(base: &Path, binding: Binding) -> PathBuf {
    base.join(AUTHORITY_DIR).join(namespace_name(binding))
}

fn open_dir(path: &Path) -> File {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
        .unwrap()
}

/// Only walk single fixture-owned components, relative to a verified pin.
fn pin_fixture_child(parent: &Store<'_>, leaf: &str) -> Result<File> {
    if leaf.is_empty()
        || !leaf
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(HoldError::UntrustedStorage);
    }
    parent.check_dir()?;
    let dir = at(
        "pin restore witness fixture directory",
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(parent.anchored_dir().join(leaf)),
    )?;
    if Store::new(&dir)?.mount != parent.mount {
        return Err(HoldError::UntrustedStorage);
    }
    Ok(dir)
}

fn second_intent(first: &Intent) -> Intent {
    let mut second = first.clone();
    second.key.slot = "beta".into();
    second.key.operation = uuid(4);
    second
}

struct Interrupted<'a, 'dir> {
    authority: &'a mut FileAuthority<'dir>,
    next: Enrollment,
    fault: (Part, Before),
}

impl Authority for Interrupted<'_, '_> {
    fn current(&self) -> io::Result<Attestation> {
        self.authority.current()
    }

    fn transition(&mut self, expected: Attestation, next: Enrollment) -> io::Result<()> {
        let interrupt = next == self.next;
        let fault = self.fault;
        self.authority.transition_at(expected, next, |part, step| {
            if interrupt && (part, step) == fault {
                return Err(io::Error::other("interrupted witness publication"));
            }
            Ok(())
        })
    }
}

#[test]
fn witness_survives_writer_process_exit() {
    const ARGS: [&str; 2] = [
        "--exact",
        "services::server::restore_hold::registry::file_authority::tests::witness_survives_writer_process_exit",
    ];
    const WRITE: &str = "write-witness";
    const REGISTRATION: &str = "ZINCMC_TEST_RESTORE_WITNESS_REGISTRATION";
    const EXITED: i32 = 88;

    if let Some((_, cwd)) = child_fixture(ARGS, &[WRITE]) {
        // Parents choose and supply the pinned identities. The child does not
        // discover registrations or read live/staged paths to make an intent.
        let (binding, index_dir, index_mount, witness_dir, witness_mount, first) =
            serde_json::from_str(
                &env::var(REGISTRATION).expect("missing restore witness fixture registration"),
            )
            .unwrap();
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
        let fixture = Store::new(&cwd).expect("restore witness fixture root rejected");
        let local =
            pin_fixture_child(&fixture, INDEX_DIR).expect("restore witness fixture index rejected");
        let parent = pin_fixture_child(&fixture, AUTHORITY_DIR)
            .expect("restore witness fixture authority parent rejected");
        let parent =
            Store::new(&parent).expect("restore witness fixture authority parent rejected");
        let independent = pin_fixture_child(&parent, &namespace_name(binding))
            .expect("restore witness fixture namespace rejected");
        let registry = Registry::new(&local, index)
            .expect("restore witness fixture index registration rejected");
        let mut authority = FileAuthority::open(&independent, witness, index)
            .expect("restore witness fixture registration rejected");
        registry.initialize(&mut authority).unwrap();
        registry.prepare(&mut authority, &first).unwrap();
        registry
            .prepare(&mut authority, &second_intent(&first))
            .unwrap();
        process::exit(EXITED);
    }

    let f = Fixture::new();
    let p = f.base.path();
    let first = intent(p);
    let registration = |witness: WitnessRegistration| {
        serde_json::to_string(&(
            f.index.binding,
            f.index.directory,
            f.index.mount,
            witness.directory,
            witness.mount,
            &first,
        ))
        .unwrap()
    };
    let mut command = Command::new(env::current_exe().unwrap());
    command
        .args(ARGS)
        .current_dir(p)
        .env_clear()
        .env(CHILD_PHASE, WRITE)
        .env(REGISTRATION, registration(f.witness));
    let token = child_marker(p);
    let assert_rejected = |command: &mut Command, reason: &str| {
        let rejected = command.output().unwrap();
        assert!(!rejected.status.success(), "{rejected:?}");
        assert_ne!(rejected.status.code(), Some(EXITED), "{rejected:?}");
        assert!(
            String::from_utf8_lossy(&rejected.stdout).contains(reason)
                || String::from_utf8_lossy(&rejected.stderr).contains(reason),
            "{rejected:?}"
        );
        assert_eq!(fs::read_dir(p.join(INDEX_DIR)).unwrap().count(), 0);
    };
    let names = [state_name(0), seal_name(0)];
    let read_grant = |dir: &Path| {
        names
            .each_ref()
            .map(|name| fs::read(dir.join(name)).unwrap())
    };
    let grant = read_grant(&f.witness_path());
    let assert_unchanged = |dir: &Path| {
        assert_eq!(fs::read_dir(dir).unwrap().count(), 2);
        assert_eq!(read_grant(dir), grant);
    };
    assert_rejected(&mut command, "invalid restore HOLD child token");
    assert_unchanged(&f.witness_path());

    let other = Fixture::new();
    let other_grant = read_grant(&other.witness_path());
    command.env(CHILD_TOKEN, token);
    // Right logical binding, but the physical witness pin belongs to a
    // different fixture. No registry or authority write may follow.
    assert_rejected(
        command.env(REGISTRATION, registration(other.witness)),
        "restore witness fixture registration rejected",
    );
    assert_unchanged(&f.witness_path());
    assert_eq!(fs::read_dir(other.witness_path()).unwrap().count(), 2);
    assert_eq!(read_grant(&other.witness_path()), other_grant);
    assert_eq!(
        fs::read_dir(other.base.path().join(INDEX_DIR))
            .unwrap()
            .count(),
        0
    );

    // The link leads to the original registered inode on the same mount,
    // so checking only the final component and its identity would pass.
    let parent = p.join(AUTHORITY_DIR);
    let redirected = other.base.path().join("redirected-authority");
    fs::rename(&parent, &redirected).unwrap();
    symlink(&redirected, &parent).unwrap();
    assert_rejected(
        command.env(REGISTRATION, registration(f.witness)),
        "restore witness fixture authority parent rejected",
    );
    assert_unchanged(&redirected.join(namespace_name(f.witness.binding)));
    fs::remove_file(&parent).unwrap();
    fs::rename(&redirected, &parent).unwrap();

    let output = command.output().unwrap();
    assert_eq!(output.status.code(), Some(EXITED), "{output:?}");
    let local = profile(p);
    let independent = open_dir(&f.witness_path());
    let registry = f.registry(&local);
    let mut authority = f.witness(&independent);
    assert_eq!(
        authority.current().unwrap().enrollment,
        Enrollment::Enrolled(2)
    );
    let pending = registry.inspect(&authority).unwrap();
    assert_eq!(pending.len(), 2);
    for (actual, expected) in pending
        .into_iter()
        .zip([first.clone(), second_intent(&first)])
    {
        assert_eq!(actual.key, expected.key);
        assert_eq!(actual.verified.unwrap(), expected);
    }
    assert!(registry.prepare(&mut authority, &first).is_err());
    f.assert_live_unchanged(&first);
}

#[test]
fn missing_witness_is_not_an_unused_grant_and_cannot_be_reissued() {
    let f = Fixture::new();
    let p = f.base.path();
    let independent = open_dir(&f.witness_path());
    assert_eq!(
        f.witness(&independent).current().unwrap().enrollment,
        Enrollment::UnusedGrant
    );
    fs::remove_file(f.witness_path().join(state_name(0))).unwrap();
    fs::remove_file(f.witness_path().join(seal_name(0))).unwrap();
    drop(independent);
    let independent = open_dir(&f.witness_path());
    let local = profile(p);
    let registry = f.registry(&local);
    let mut authority = f.witness(&independent);
    assert!(authority.current().is_err());
    assert!(registry.inspect(&authority).is_err());
    assert!(registry.initialize(&mut authority).is_err());
    assert_eq!(fs::read_dir(f.witness_path()).unwrap().count(), 0);
    assert_eq!(fs::read_dir(p.join("profile")).unwrap().count(), 0);

    let parent = open_dir(&p.join("authority"));
    assert!(matches!(
        FileAuthority::provision(&parent, uuid(1), uuid(2)),
        Err(HoldError::Io(_, e)) if e.kind() == io::ErrorKind::AlreadyExists
    ));
    let other = FileAuthority::provision(&parent, uuid(1), uuid(9)).unwrap();
    let other_dir = open_dir(&witness_path(p, other.binding));
    assert!(matches!(
        FileAuthority::open(&other_dir, other, f.index),
        Err(HoldError::WrongBinding)
    ));
}

#[test]
fn witness_rejects_damage_substitution_and_wrong_namespace() {
    let f = Fixture::new();
    let p = f.base.path();
    let first = intent(p);
    let local = profile(p);
    let witness_dir = f.witness_path();
    let registry = f.registry(&local);
    {
        let independent = open_dir(&witness_dir);
        let mut authority = f.witness(&independent);
        registry.initialize(&mut authority).unwrap();
        registry.prepare(&mut authority, &first).unwrap();
    }
    let seq = sequence(Enrollment::Enrolled(1)).unwrap();
    let state = witness_dir.join(state_name(seq));
    let seal = witness_dir.join(seal_name(seq));
    let original = fs::read(&state).unwrap();
    let mut corrupt = original.clone();
    *corrupt.last_mut().unwrap() ^= 1;
    let older = fs::read(witness_dir.join(state_name(seq - 1))).unwrap();
    let assert_refused = || {
        let independent = open_dir(&witness_dir);
        let mut authority = f.witness(&independent);
        assert!(authority.current().is_err());
        assert!(registry.inspect(&authority).is_err());
        assert!(registry
            .prepare(&mut authority, &second_intent(&first))
            .is_err());
    };
    for image in [&original[..STATE_HEADER.len()], &corrupt, &older] {
        fs::write(&state, image).unwrap();
        assert_refused();
    }
    fs::write(&state, original).unwrap();
    let saved_seal = fs::read(&seal).unwrap();
    fs::write(&seal, b"invalid seal").unwrap();
    assert_refused();
    fs::write(&seal, saved_seal).unwrap();

    let displaced = p.join("displaced-witness");
    fs::rename(&state, &displaced).unwrap();
    symlink(&displaced, &state).unwrap();
    assert_refused();
    fs::remove_file(&state).unwrap();
    fs::hard_link(&displaced, &state).unwrap();
    assert_refused();
    fs::remove_file(&state).unwrap();
    fs::copy(&displaced, &state).unwrap();
    assert_refused(); // the same bytes at another inode do not match the seal

    let moved = p.join("old-authority");
    fs::rename(&witness_dir, &moved).unwrap();
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&witness_dir)
        .unwrap();
    let substitute = open_dir(&witness_dir);
    assert!(matches!(
        FileAuthority::open(&substitute, f.witness, f.index),
        Err(HoldError::WrongBinding)
    ));
    assert!(matches!(
        FileAuthority::open(
            &local,
            WitnessRegistration {
                directory: f.index.directory,
                mount: f.index.mount,
                ..f.witness
            },
            f.index
        ),
        Err(HoldError::WrongBinding)
    ));
    assert!(!p.join("profile").join(index_name(2)).exists());
    f.assert_live_unchanged(&first);
}

#[test]
fn stale_seal_cannot_certify_a_different_write_at_the_same_inode() {
    let f = Fixture::new();
    let independent = open_dir(&f.witness_path());
    let authority = f.witness(&independent);
    let path = f.witness_path().join(state_name(0));
    let seal_path = f.witness_path().join(seal_name(0));
    let (original, object) = authority.store.read_bytes(&path).unwrap();
    let genuine_seal = fs::read(&seal_path).unwrap();
    let original: State = decode(&original, STATE_HEADER).unwrap();
    assert_eq!(authority.current().unwrap(), original.attestation);

    // Take an actual framed write with the same binding and phase from an
    // isolated fixture. Stop before sync so this write never gets a seal.
    let second = f.base.path().join("different-write");
    fs::DirBuilder::new().mode(0o700).create(&second).unwrap();
    let second_dir = open_dir(&second);
    let different = FileAuthority {
        store: Store::new(&second_dir).unwrap(),
        binding: f.witness.binding,
    };
    assert!(different
        .publish_step(Enrollment::UnusedGrant, |part, step| {
            assert_eq!(part, Part::State);
            if step == Before::FileSync {
                return Err(io::Error::other("interrupted before state sync"));
            }
            Ok(())
        })
        .is_err());
    assert!(!second.join(seal_name(0)).exists());
    let frame = fs::read(second.join(state_name(0))).unwrap();
    let new_state: State = decode(&frame, STATE_HEADER).unwrap();
    assert_eq!(new_state.attestation, original.attestation);
    assert_ne!(new_state.write_id, original.write_id);

    // Model inode reuse without depending on filesystem allocation: retain
    // the observed inode and its genuine old seal, but change the write.
    fs::write(&path, &frame).unwrap();
    let (seen, seen_object) = authority.store.read_bytes(&path).unwrap();
    assert_eq!(seen_object, object);
    assert_eq!(seen, frame);
    assert_eq!(fs::read(seal_path).unwrap(), genuine_seal);
    assert!(matches!(
        authority.observe(),
        Err(HoldError::UntrustedStorage)
    ));
}

#[test]
fn durable_compare_checks_full_binding_and_legal_next_phase() {
    let f = Fixture::new();
    let local = profile(f.base.path());
    let registry = f.registry(&local);
    let grant = {
        let independent = open_dir(&f.witness_path());
        let mut authority = f.witness(&independent);
        let grant = authority.current().unwrap();
        assert!(authority
            .transition(grant, Enrollment::Enrolled(0))
            .is_err());
        registry.initialize(&mut authority).unwrap();
        grant
    };
    let independent = open_dir(&f.witness_path());
    let mut authority = f.witness(&independent);
    let current = authority.current().unwrap();
    assert_eq!(current.enrollment, Enrollment::Enrolled(0));
    for binding in [
        Binding {
            profile: uuid(90),
            ..current.binding
        },
        Binding {
            registered_root: uuid(90),
            ..current.binding
        },
        Binding {
            enrollment: uuid(90),
            ..current.binding
        },
    ] {
        assert!(authority
            .transition(Attestation { binding, ..current }, Enrollment::Enrolled(1))
            .is_err());
    }
    assert!(authority
        .transition(grant, Enrollment::Provisioning)
        .is_err());
    for next in [
        Enrollment::UnusedGrant,
        Enrollment::Provisioning,
        Enrollment::Enrolled(0),
        Enrollment::Enrolled(2),
        Enrollment::Enrolled(MAX_GENERATION + 1),
    ] {
        assert!(authority.transition(current, next).is_err());
    }
    assert_eq!(authority.current().unwrap(), current);
    assert_eq!(fs::read_dir(f.witness_path()).unwrap().count(), 6);
    assert!(registry.inspect(&authority).unwrap().is_empty());
    registry
        .prepare(&mut authority, &intent(f.base.path()))
        .unwrap();
    assert!(authority
        .transition(current, Enrollment::Enrolled(1))
        .is_err());
    assert_eq!(
        authority.current().unwrap().enrollment,
        Enrollment::Enrolled(1)
    );
}

#[test]
fn readable_witness_state_requires_evidence_of_its_original_sync() {
    for fault in [
        (Part::State, Before::FileSync),
        (Part::State, Before::DirectorySync),
        (Part::State, Before::Readback),
        (Part::Seal, Before::WriteBody),
        (Part::Seal, Before::FileSync),
        (Part::Seal, Before::DirectorySync),
        (Part::Seal, Before::Readback),
    ] {
        let f = Fixture::new();
        let p = f.base.path();
        let first = intent(p);
        {
            let local = profile(p);
            let independent = open_dir(&f.witness_path());
            let mut authority = f.witness(&independent);
            let mut interrupted = Interrupted {
                authority: &mut authority,
                next: Enrollment::Enrolled(0),
                fault,
            };
            assert!(matches!(
                f.registry(&local).initialize(&mut interrupted),
                Err(HoldError::Io("acknowledge trusted registry enrollment", _))
            ));
        }
        let seq = sequence(Enrollment::Enrolled(0)).unwrap();
        let raw = fs::read(f.witness_path().join(state_name(seq))).unwrap();
        assert_eq!(
            decode::<State>(&raw, STATE_HEADER)
                .unwrap()
                .attestation
                .enrollment,
            Enrollment::Enrolled(0)
        );
        let local = profile(p);
        let independent = open_dir(&f.witness_path());
        let registry = f.registry(&local);
        let mut authority = f.witness(&independent);
        if matches!(
            fault,
            (
                Part::Seal,
                Before::FileSync | Before::DirectorySync | Before::Readback
            )
        ) {
            // The state completed file sync, directory sync and readback
            // before any seal bytes, unlike in the other fault placements.
            assert!(registry.inspect(&authority).unwrap().is_empty());
            fs::remove_file(f.witness_path().join(seal_name(seq))).unwrap();
        }
        assert!(registry.inspect(&authority).is_err(), "{fault:?}");
        assert!(registry.initialize(&mut authority).is_err(), "{fault:?}");
        assert!(
            registry.prepare(&mut authority, &first).is_err(),
            "{fault:?}"
        );
        assert_eq!(fs::read_dir(p.join("profile")).unwrap().count(), 1);
        f.assert_live_unchanged(&first);
    }
}

#[test]
fn missing_local_enrollment_ack_is_not_recovered_from_anchor_bytes() {
    let f = Fixture::new();
    let p = f.base.path();
    {
        let local = profile(p);
        let independent = open_dir(&f.witness_path());
        let mut authority = f.witness(&independent);
        assert!(f
            .registry(&local)
            .initialize_at(&mut authority, |step| {
                if step == Before::DirectorySync {
                    return Err(io::Error::other("interrupted local enrollment"));
                }
                Ok(())
            })
            .is_err());
    }
    let local = profile(p);
    let independent = open_dir(&f.witness_path());
    let registry = f.registry(&local);
    let mut authority = f.witness(&independent);
    assert_eq!(
        authority.current().unwrap().enrollment,
        Enrollment::Provisioning
    );
    assert!(p.join("profile").join(index_name(0)).exists());
    assert!(matches!(
        registry.inspect(&authority),
        Err(HoldError::EnrollmentState)
    ));
    assert!(registry.initialize(&mut authority).is_err());
}

#[test]
fn witness_advance_and_local_write_errors_never_permit_reuse() {
    for lose_witness_ack in [true, false] {
        let f = Fixture::new();
        let p = f.base.path();
        let first = intent(p);
        {
            let local = profile(p);
            let independent = open_dir(&f.witness_path());
            let registry = f.registry(&local);
            let mut authority = f.witness(&independent);
            registry.initialize(&mut authority).unwrap();
            if lose_witness_ack {
                let mut interrupted = Interrupted {
                    authority: &mut authority,
                    next: Enrollment::Enrolled(1),
                    fault: (Part::Seal, Before::Readback),
                };
                assert!(registry
                    .prepare_at(&mut interrupted, &first, |_, _| panic!(
                        "local write without witness acknowledgment"
                    ))
                    .is_err());
            } else {
                assert!(registry
                    .prepare_at(&mut authority, &first, |target, step| {
                        if (target, step) == (Target::Hold, Before::WriteBody) {
                            return Err(io::Error::other("interrupted local HOLD"));
                        }
                        Ok(())
                    })
                    .is_err());
            }
        }
        let local = profile(p);
        let independent = open_dir(&f.witness_path());
        let registry = f.registry(&local);
        let mut authority = f.witness(&independent);
        assert_eq!(
            authority.current().unwrap().enrollment,
            Enrollment::Enrolled(1)
        );
        if lose_witness_ack {
            assert!(
                matches!(registry.inspect(&authority), Err(HoldError::Io(_, e)) if e.kind() == io::ErrorKind::NotFound)
            );
            assert!(!p.join("profile").join(index_name(1)).exists());
        } else {
            let pending = registry.inspect(&authority).unwrap();
            assert_eq!(pending.len(), 1);
            assert_eq!(pending[0].key, first.key);
            assert!(pending[0].verified.is_err());
        }
        for next in [&first, &second_intent(&first)] {
            assert!(registry.prepare(&mut authority, next).is_err());
        }
        assert!(!p.join("profile").join(index_name(2)).exists());
        f.assert_live_unchanged(&first);
    }
}

#[test]
fn local_prefix_rollback_is_rejected_with_witness_intact() {
    let f = Fixture::new();
    let p = f.base.path();
    let first = intent(p);
    let second = second_intent(&first);
    {
        let local = profile(p);
        let independent = open_dir(&f.witness_path());
        let registry = f.registry(&local);
        let mut authority = f.witness(&independent);
        registry.initialize(&mut authority).unwrap();
        registry.prepare(&mut authority, &first).unwrap();
        registry.prepare(&mut authority, &second).unwrap();
        fs::remove_file(registry.store.path(&second.key)).unwrap();
        fs::remove_file(p.join("profile").join(index_name(2))).unwrap();
        local.sync_all().unwrap();
    }
    let local = profile(p);
    let independent = open_dir(&f.witness_path());
    let registry = f.registry(&local);
    let mut authority = f.witness(&independent);
    assert_eq!(
        authority.current().unwrap().enrollment,
        Enrollment::Enrolled(2)
    );
    assert!(
        matches!(registry.inspect(&authority), Err(HoldError::Io(_, e)) if e.kind() == io::ErrorKind::NotFound)
    );
    assert!(registry.prepare(&mut authority, &second).is_err());
    assert!(registry.initialize(&mut authority).is_err());
    assert_eq!(fs::read_dir(p.join("profile")).unwrap().count(), 3);
    assert!(!registry.store.path(&second.key).exists());
    f.assert_live_unchanged(&first);
}
