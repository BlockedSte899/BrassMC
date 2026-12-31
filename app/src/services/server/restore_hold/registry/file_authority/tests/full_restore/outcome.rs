use super::*;
use crate::services::server::{
    backups::test_retention::Pinned, manager::BACKUP_STORE, restore_hold::hold_name,
};
use std::{ffi::OsString, os::unix::ffi::OsStringExt};

pub(super) const NO_RETAINED_TREE: &str = "no retained Restore tree";
pub(super) const WRONG_ROLES: &str = "Restore tree identities/placement do not match HOLD";
const NO_OPERATION: &str = "no exact registered Restore operation";
const TREE_DIFFERS: &str = "tree differs from registered Restore payload";

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Assessment {
    pub(super) attestation: Attestation,
    pub(super) intent: Intent,
    pub(super) observed: Observed,
}

pub(super) type Observation<T> = std::result::Result<T, String>;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct RetainedOld {
    pub(super) absolute_path: PathBuf,
    pub(super) logical_bytes: u64,
}

enum RetainedTree {
    Legacy(File),
    Bound(Pinned),
}

impl RetainedTree {
    fn tree(&self) -> &File {
        match self {
            Self::Legacy(tree) => tree,
            Self::Bound(pinned) => pinned.tree(),
        }
    }
}

pub(super) fn exact_intent(
    registry: &Registry<'_>,
    authority: &FileAuthority<'_>,
    key: &Key,
) -> Observation<(Attestation, Intent)> {
    let attestation = registry.attestation(authority).map_err(|e| e.to_string())?;
    let pending = registry
        .inspect_attested(attestation)
        .map_err(|e| e.to_string())?;
    Registry::check_selection(authority).map_err(|e| e.to_string())?;
    let [only] = <[_; 1]>::try_from(pending).map_err(|_| NO_OPERATION)?;
    if &only.key != key {
        return Err(NO_OPERATION.into());
    }
    Ok((attestation, only.verified.map_err(|e| e.to_string())?))
}

fn id(tree: &File) -> Observation<Object> {
    Ok(Object::from(&tree.metadata().map_err(|e| e.to_string())?))
}

fn registered_pair(bundles: &[Entry]) -> Observation<(&Entry, &Entry)> {
    match bundles {
        [a, b] if (a.kind(), b.kind()) == (Kind::Manual, Kind::Recovery) => Ok((a, b)),
        [a, b] if (a.kind(), b.kind()) == (Kind::Recovery, Kind::Manual) => Ok((b, a)),
        _ => Err("no unique registered source and recovery bundles".into()),
    }
}

pub(super) fn assess(scenario: &Scenario, key: &Key) -> Observation<Observed> {
    review(scenario, key).map(|assessment| assessment.observed)
}

pub(super) fn review(scenario: &Scenario, key: &Key) -> Observation<Assessment> {
    with_journals(&scenario.fixture, |cwd, registry, authority| {
        assess_held(cwd, registry, authority, key)
    })
}

pub(super) fn with_journals<T>(
    fixture: &Fixture,
    run: impl FnOnce(&File, &Registry<'_>, &mut FileAuthority<'_>) -> Observation<T>,
) -> Observation<T> {
    let cwd = try_open_dir(fixture.base.path()).map_err(|e| e.to_string())?;
    let root = RootPin::open(&cwd, ROOT_DIR).map_err(|e| e.to_string())?;
    let (local, independent) =
        try_pin_namespaces(&cwd, fixture.index.binding).map_err(|e| e.to_string())?;
    let mut authority = FileAuthority::open(&independent, fixture.witness, fixture.index, root)
        .map_err(|e| e.to_string())?;
    let registry = Registry::new(&local, fixture.index).map_err(|e| e.to_string())?;
    run(&cwd, &registry, &mut authority)
}

pub(super) fn assess_held(
    cwd: &File,
    registry: &Registry<'_>,
    authority: &FileAuthority<'_>,
    key: &Key,
) -> Observation<Assessment> {
    let (attestation, intent) = exact_intent(registry, authority, key)?;
    let (observed, _) = verify_locked(cwd, authority, &intent, || {
        let (current, selected) = exact_intent(registry, authority, key)?;
        Ok(current == attestation && selected == intent)
    })?;
    Ok(Assessment {
        attestation,
        intent,
        observed,
    })
}

/// An error means Unknown. Positive evidence describes placements and
/// payloads under this lock, not acknowledgment of the exchange or its syncs.
pub(super) fn verify_locked(
    cwd: &File,
    authority: &FileAuthority<'_>,
    intent: &Intent,
    recheck_records: impl FnOnce() -> Observation<bool>,
) -> Observation<(Observed, Option<RetainedOld>)> {
    let base = Store::new(cwd).map_err(|e| e.to_string())?;
    let target = backups::Target::open(&base.anchored_dir().join(ROOT_DIR), &intent.key.slot)?;
    let live = authority.root.pin_live_for(&target)?;

    // List the actual registered bundles independently of the intent digests.
    // This fixture has exactly one Manual source and one Recovery.
    let (_, bundles) = backups::load(&target)?;
    let (source, recovery) = registered_pair(&bundles)?;

    let retained = match intent.retention {
        Some(binding) => RetainedTree::Bound(Pinned::open(&target, intent.key.operation, binding)?),
        None => {
            RetainedTree::Legacy(test_exchange::retained_stage(&target)?.ok_or(NO_RETAINED_TREE)?)
        }
    };
    let positions = (id(&live)?, id(retained.tree())?);
    let roles = (intent.live_before, intent.staged_before);
    let (observed, original, restored) = if positions == roles {
        (Observed::OriginalLive, &live, retained.tree())
    } else if positions == (roles.1, roles.0) {
        (Observed::RestoredLive, retained.tree(), &live)
    } else {
        return Err(WRONG_ROLES.into());
    };
    test_exchange::verify_tree(&target, source, intent.source_receipt_sha256, restored)?;
    let logical_bytes =
        test_exchange::verify_tree(&target, recovery, intent.recovery_receipt_sha256, original)?;

    // Confirm the operation and placements under the original RootPin before
    // returning. This is not an atomic fence against uncooperative writers.
    let same_records = recheck_records()?;
    let named_live = authority.root.pin_live_for(&target)?;
    if !same_records || id(&named_live)? != positions.0 {
        return Err(WRONG_ROLES.into());
    }
    let report = match retained {
        RetainedTree::Bound(pinned) => {
            let absolute_path = pinned.checked_path(&target)?;
            (observed == Observed::RestoredLive).then_some(RetainedOld {
                absolute_path,
                logical_bytes,
            })
        }
        RetainedTree::Legacy(_) => {
            let named_retained = test_exchange::retained_stage(&target)?.ok_or(NO_RETAINED_TREE)?;
            if id(&named_retained)? != positions.1 {
                return Err(WRONG_ROLES.into());
            }
            None
        }
    };
    Ok((observed, report))
}

pub(super) fn edit_in_place(path: &Path, patch: impl FnOnce(&mut Vec<u8>), check: impl FnOnce()) {
    let original = fs::read(path).unwrap();
    let inode = Object::from(&fs::metadata(path).unwrap());
    let mut edited = original.clone();
    patch(&mut edited);
    assert_ne!(edited, original);
    fs::write(path, &edited).unwrap();
    assert_eq!(Object::from(&fs::metadata(path).unwrap()), inode);
    check();
    assert_eq!(fs::read(path).unwrap(), edited);
    assert_eq!(Object::from(&fs::metadata(path).unwrap()), inode);
    fs::write(path, original).unwrap();
}

#[test]
fn full_restore_assessment_rejects_changed_evidence() {
    let scenario = interrupted(AFTER, EXITED_AFTER);
    let before = scenario.assert_pending(Some(true));
    let observe = || assess(&scenario, &scenario.key);
    let reject = |reason: &str| {
        let error = observe().unwrap_err();
        assert!(error.contains(reason), "expected {reason:?}: {error}");
    };
    assert_eq!(observe(), Ok(Observed::RestoredLive));
    let base = scenario.fixture.base.path();
    let live = base.join(ROOT_DIR).join(SLOT);
    let parked = base.join("parked-object");
    let backup_store = base.join(ROOT_DIR).join(BACKUP_STORE).join(SLOT);
    let children = || fs::read_dir(&backup_store).unwrap().map(|e| e.unwrap());

    let unrelated = Key {
        operation: Uuid::new_v4(),
        ..scenario.key.clone()
    };
    assert_eq!(assess(&scenario, &unrelated).unwrap_err(), NO_OPERATION);

    let held = root(base);
    reject("already locked");
    drop(held);

    let witness = scenario.fixture.witness_path();
    let generation = sequence(Enrollment::Enrolled(1)).unwrap();
    let tail = [state_name(generation), seal_name(generation)];
    for leaf in &tail {
        fs::rename(witness.join(leaf), base.join(leaf)).unwrap();
    }
    reject("Unexpected object in restore HOLD storage");
    for leaf in &tail {
        fs::rename(base.join(leaf), witness.join(leaf)).unwrap();
    }

    let hold = base.join(INDEX_DIR).join(hold_name(&scenario.key));
    fs::rename(&hold, &parked).unwrap();
    reject("find expected record");
    assert!(!hold.exists());
    let mut conflicting = before.clone();
    conflicting.source_receipt_sha256[0] ^= 1;
    Store::new(&open_dir(&base.join(INDEX_DIR)))
        .unwrap()
        .persist(&conflicting)
        .unwrap();
    reject("Conflicting restore HOLD");
    fs::remove_file(&hold).unwrap();
    fs::rename(&parked, &hold).unwrap();
    edit_in_place(&hold, |raw| raw[0] ^= 1, || reject("Damaged"));

    // Still-valid same-size metadata, and a nested file on the *other* tree.
    edit_in_place(
        &live.join("server.json"),
        |raw| {
            let start = raw.windows(5).position(|b| b == b"Alpha").unwrap();
            raw[start..start + 5].copy_from_slice(b"Omega");
        },
        || reject(TREE_DIFFERS),
    );
    let stage = children()
        .find(|e| e.file_name().as_encoded_bytes().starts_with(b".restore-"))
        .unwrap()
        .path();
    let retained = stage.join("live");
    let region = retained.join("world/region.dat");
    edit_in_place(&region, |raw| raw[0] ^= 1, || reject(TREE_DIFFERS));
    for (path, expected, wrong) in [
        (region.clone(), 0o700, 0o600),
        (live.join("state"), 0o600, 0o700),
    ] {
        fs::set_permissions(&path, fs::Permissions::from_mode(wrong)).unwrap();
        reject(TREE_DIFFERS);
        assert_eq!(
            fs::symlink_metadata(&path).unwrap().permissions().mode() & 0o7777,
            wrong
        );
        fs::set_permissions(&path, fs::Permissions::from_mode(expected)).unwrap();
    }
    let empty = retained.join("world/empty");
    fs::rename(&empty, &parked).unwrap();
    fs::write(&empty, []).unwrap();
    reject(TREE_DIFFERS);
    fs::remove_file(&empty).unwrap();
    fs::rename(&parked, &empty).unwrap();
    fs::rename(&region, &parked).unwrap();
    symlink(&parked, &region).unwrap();
    reject("unsafe file or path");
    fs::remove_file(&region).unwrap();
    fs::rename(&parked, &region).unwrap();

    let bundles = children()
        .filter(|e| e.path().join("receipt.json").is_file())
        .collect::<Vec<_>>();
    assert_eq!(bundles.len(), 2);
    for bundle in bundles {
        edit_in_place(
            &bundle.path().join("receipt.json"),
            |raw| raw.push(b'\n'), // Same parsed receipt, wrong raw digest.
            || reject("registered receipt differs from HOLD"),
        );
        let archive = fs::read_dir(bundle.path())
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.extension().is_some_and(|ext| ext == "mrpack"))
            .unwrap();
        edit_in_place(&archive, |raw| raw[0] ^= 1, || reject("Invalid or damaged"));
    }

    fs::rename(&stage, &parked).unwrap();
    reject(NO_RETAINED_TREE);
    assert!(!stage.exists());
    fs::rename(&parked, &stage).unwrap();
    // An identical payload is not the physical tree named by the HOLD.
    fs::rename(&retained, &parked).unwrap();
    fs::create_dir(&retained).unwrap();
    write_tree(&retained, CURRENT);
    reject(WRONG_ROLES);
    fs::rename(&retained, base.join("substitute")).unwrap();
    fs::rename(&parked, &retained).unwrap();

    assert_eq!(observe(), Ok(Observed::RestoredLive));
    let invalid = backup_store.join(OsString::from_vec(b".restore-\xff".to_vec()));
    fs::create_dir(&invalid).unwrap();
    let objects = || {
        [&live, &stage, &retained, &invalid]
            .map(|path| Object::from(&fs::symlink_metadata(path).unwrap()))
    };
    let before_rejection = objects();
    reject("Backup or server folder changed");
    assert_eq!(objects(), before_rejection);
    fs::remove_dir(&invalid).unwrap();
    assert_eq!(observe(), Ok(Observed::RestoredLive));
    assert_eq!(scenario.assert_pending(Some(true)), before);
}
