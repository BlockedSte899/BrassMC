use super::*;
use std::{
    env,
    ffi::OsString,
    os::unix::fs::{symlink, DirBuilderExt, PermissionsExt},
    path::Path,
    process::{self, Command},
};

pub(super) const CHILD_PHASE: &str = "ZINCMC_TEST_RESTORE_HOLD_EXIT_AT";
pub(super) const CHILD_TOKEN: &str = "ZINCMC_TEST_RESTORE_HOLD_TOKEN";
pub(super) const CHILD_MARKER: &str = ".restore-hold-child";
const CHILD_ARGS: [&str; 2] = [
    "--exact",
    "services::server::restore_hold::tests::child_exit_before_exchange_leaves_partial_or_complete_hold",
];
const PARTIAL: &str = "partial";
const UNACKED: &str = "unacked";
const ACKED: &str = "acked";
const EXITED: i32 = 87;

pub(super) fn fixture() -> tempfile::TempDir {
    let base = tempfile::tempdir().unwrap();
    let p = base.path();
    fs::set_permissions(p, fs::Permissions::from_mode(0o700)).unwrap();
    fs::DirBuilder::new()
        .mode(0o700)
        .create(p.join("profile"))
        .unwrap();
    fs::create_dir_all(p.join("servers/alpha")).unwrap();
    fs::create_dir(p.join("staged")).unwrap();
    fs::write(p.join("servers/alpha/server.json"), br#"{"id":"alpha"}"#).unwrap();
    fs::write(p.join("source.receipt"), b"synthetic source receipt").unwrap();
    fs::write(p.join("recovery.receipt"), b"synthetic recovery receipt").unwrap();
    File::open(p).unwrap().sync_all().unwrap();
    base
}

pub(super) fn uuid(n: u8) -> Uuid {
    Uuid::parse_str(&format!("00000000-0000-4000-8000-{n:012x}")).unwrap()
}

pub(super) fn intent(p: &Path) -> Intent {
    let object = |leaf| Object::from(&fs::metadata(p.join(leaf)).unwrap());
    let digest = |leaf| Sha256::digest(fs::read(p.join(leaf)).unwrap()).into();
    Intent {
        key: Key {
            profile: uuid(1),
            registered_root: uuid(2),
            slot: "alpha".into(),
            operation: uuid(3),
        },
        live_before: object("servers/alpha"),
        staged_before: object("staged"),
        source_receipt_sha256: digest("source.receipt"),
        recovery_receipt_sha256: digest("recovery.receipt"),
        retention: None,
    }
}

pub(super) fn profile(p: &Path) -> File {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(p.join("profile"))
        .unwrap()
}

#[test]
fn retention_binding_is_validated_and_legacy_hold_bytes_are_unchanged() {
    let base = fixture();
    let mut expected = intent(base.path());
    let legacy = format!(
        r#"{{"key":{},"live_before":{},"staged_before":{},"source_receipt_sha256":{},"recovery_receipt_sha256":{}}}"#,
        serde_json::to_string(&expected.key).unwrap(),
        serde_json::to_string(&expected.live_before).unwrap(),
        serde_json::to_string(&expected.staged_before).unwrap(),
        serde_json::to_string(&expected.source_receipt_sha256).unwrap(),
        serde_json::to_string(&expected.recovery_receipt_sha256).unwrap(),
    );
    assert_eq!(expected.body().unwrap().as_slice(), legacy.as_bytes());
    let dir = profile(base.path());
    let store = Store::new(&dir).unwrap();
    let binding = RetentionBinding {
        operation: expected.key.operation,
        device: expected.live_before.device,
        inode: dir.metadata().unwrap().ino(),
        mount: store.mount,
    };
    expected.retention = Some(binding);
    store.persist(&expected).unwrap();
    assert_eq!(store.read(&expected.key).unwrap(), expected);
    for invalid in [
        RetentionBinding {
            operation: uuid(4),
            ..binding
        },
        RetentionBinding {
            device: binding.device ^ 1,
            ..binding
        },
        RetentionBinding {
            inode: expected.live_before.inode,
            ..binding
        },
        RetentionBinding {
            inode: expected.staged_before.inode,
            ..binding
        },
        RetentionBinding {
            inode: 0,
            ..binding
        },
        RetentionBinding {
            mount: 0,
            ..binding
        },
    ] {
        expected.retention = Some(invalid);
        assert!(matches!(expected.body(), Err(HoldError::InvalidIntent)));
    }
}

#[test]
fn reopens_hold_by_logical_slot_despite_tree_replacement() {
    let base = fixture();
    let p = base.path();
    let expected = intent(p);
    {
        let handle = profile(p);
        Store::new(&handle).unwrap().persist(&expected).unwrap();
    }
    // Model a replacement, not the production exchange or any cleanup. The
    // logical key comes from the fixture registration, NOT this metadata.
    fs::rename(p.join("servers/alpha"), p.join("old")).unwrap();
    fs::rename(p.join("staged"), p.join("servers/alpha")).unwrap();
    fs::write(
        p.join("servers/alpha/server.json"),
        br#"{"id":"different"}"#,
    )
    .unwrap();
    assert_ne!(intent_object(p), expected.live_before);
    assert_eq!(intent_object(p), expected.staged_before);

    let handle = profile(p);
    let store = Store::new(&handle).unwrap();
    assert_eq!(store.read(&expected.key).unwrap(), expected);
    for key in [
        Key {
            profile: uuid(4),
            ..expected.key.clone()
        },
        Key {
            registered_root: uuid(4),
            ..expected.key.clone()
        },
        Key {
            slot: "Alpha".into(),
            ..expected.key.clone()
        },
    ] {
        assert!(matches!(store.read(&key), Err(HoldError::WrongBinding)));
    }
}

pub(super) fn intent_object(p: &Path) -> Object {
    Object::from(&fs::metadata(p.join("servers/alpha")).unwrap())
}

#[test]
fn missing_or_stale_operation_is_not_clean_and_reuse_cannot_overwrite() {
    let base = fixture();
    let expected = intent(base.path());
    let handle = profile(base.path());
    let store = Store::new(&handle).unwrap();
    let mut newer = expected.clone();
    newer.key.operation = uuid(4);
    assert!(matches!(
        store.read(&newer.key),
        Err(HoldError::Io("find expected record", e)) if e.kind() == io::ErrorKind::NotFound
    ));
    store.persist(&expected).unwrap();

    let mut conflict = expected.clone();
    conflict.recovery_receipt_sha256 = [42; DIGEST_LEN];
    assert!(matches!(
        store.persist(&conflict),
        Err(HoldError::Io("create new record", e)) if e.kind() == io::ErrorKind::AlreadyExists
    ));
    assert_eq!(store.read(&expected.key).unwrap(), expected);

    // Even a valid older image copied under the requested operation's name
    // cannot become evidence for that operation.
    fs::copy(store.path(&expected.key), store.path(&newer.key)).unwrap();
    assert!(matches!(
        store.read(&newer.key),
        Err(HoldError::WrongBinding)
    ));
}

#[test]
fn rejects_corrupt_unknown_and_ambiguous_records() {
    let base = fixture();
    let expected = intent(base.path());
    let handle = profile(base.path());
    let store = Store::new(&handle).unwrap();
    store.persist(&expected).unwrap();
    let name = store.path(&expected.key);
    let good = fs::read(&name).unwrap();
    let mut bad_version = good.clone();
    bad_version[HEADER.len() - 1] = 2;
    let mut corrupt = good.clone();
    corrupt[HEADER.len() + DIGEST_LEN] ^= 1;
    let json = expected.body().unwrap();
    let mut duplicate_key = b"{\"key\":null,".to_vec();
    duplicate_key.extend_from_slice(&json[1..]);
    let mut unknown_field = b"{\"released\":true,".to_vec();
    unknown_field.extend_from_slice(&json[1..]);
    let framed = |json: &[u8]| [HEADER, &Sha256::digest(json)[..], json].concat();
    for (case, raw) in [
        ("unknown version", bad_version),
        ("digest mismatch", corrupt),
        ("partial write", good[..HEADER.len() + DIGEST_LEN].to_vec()),
        ("oversized", vec![b'x'; MAX_RECORD + 1]),
        ("duplicate field with valid digest", framed(&duplicate_key)),
        ("unknown field with valid digest", framed(&unknown_field)),
    ] {
        fs::write(&name, raw).unwrap();
        assert!(
            matches!(store.read(&expected.key), Err(HoldError::InvalidRecord)),
            "{case}"
        );
    }
}

#[test]
fn rejects_unsafe_objects_and_a_substituted_readback() {
    let base = fixture();
    let p = base.path();
    let expected = intent(p);
    let handle = profile(p);
    let store = Store::new(&handle).unwrap();
    let name = store.path(&expected.key);
    symlink(p.join("source.receipt"), &name).unwrap();
    assert!(matches!(
        store.read(&expected.key),
        Err(HoldError::UntrustedStorage)
    ));
    assert!(store.persist(&expected).is_err());
    assert_eq!(
        fs::read(p.join("source.receipt")).unwrap(),
        b"synthetic source receipt"
    );
    fs::remove_file(&name).unwrap();

    let replacement = p.join("profile/replacement");
    let persisted = store.persist_at(&expected, |step| {
        if step == Before::Readback {
            fs::copy(&name, &replacement)?;
            fs::rename(&replacement, &name)?;
        }
        Ok(())
    });
    assert!(matches!(persisted, Err(HoldError::UntrustedStorage)));
    assert_eq!(store.read(&expected.key).unwrap(), expected);
    fs::hard_link(&name, p.join("profile/another-link")).unwrap();
    assert!(matches!(
        store.read(&expected.key),
        Err(HoldError::UntrustedStorage)
    ));
    fs::set_permissions(p.join("profile"), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(matches!(
        Store::new(&handle),
        Err(HoldError::UntrustedStorage)
    ));
}

#[test]
fn errors_at_each_write_boundary_do_not_acknowledge_intent() {
    let steps = [
        (Before::WriteBody, "write record body"),
        (Before::FileSync, "sync record file"),
        (Before::DirectorySync, "sync record directory"),
        (Before::Readback, "verify published record"),
    ];
    for (idx, (fault, label)) in steps.into_iter().enumerate() {
        let base = fixture();
        let expected = intent(base.path());
        let handle = profile(base.path());
        let store = Store::new(&handle).unwrap();
        let mut seen = Vec::new();
        let result = store.persist_at(&expected, |step| {
            seen.push(step);
            if step == fault {
                return Err(io::Error::other("fixture fault"));
            }
            Ok(())
        });
        assert_eq!(
            seen,
            steps[..=idx]
                .iter()
                .map(|(step, _)| *step)
                .collect::<Vec<_>>()
        );
        let error = result.unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("Restore HOLD: {label}: fixture fault")
        );
        if fault == Before::WriteBody {
            assert!(matches!(
                store.read(&expected.key),
                Err(HoldError::InvalidRecord)
            ));
        } else {
            assert_eq!(store.read(&expected.key).unwrap(), expected);
        }
        assert!(store.persist(&expected).is_err());
    }
}

#[test]
fn child_exit_before_exchange_leaves_partial_or_complete_hold() {
    if let Some((phase, cwd)) = child_fixture(CHILD_ARGS, &[PARTIAL, UNACKED, ACKED]) {
        let p = PathBuf::from(format!("/proc/self/fd/{}", cwd.as_raw_fd()));
        let expected = intent(&p);
        let handle = profile(&p);
        Store::new(&handle)
            .unwrap()
            .persist_at(&expected, |step| {
                if (phase.as_str(), step) == (PARTIAL, Before::WriteBody)
                    || (phase.as_str(), step) == (UNACKED, Before::Readback)
                {
                    process::exit(EXITED);
                }
                Ok(())
            })
            .unwrap();
        assert_eq!(phase, ACKED);
        // Abrupt exit with no Rust destructors, after the write returned but
        // before any exchange. This is not a power-loss simulation.
        process::exit(EXITED);
    }
    for phase in [PARTIAL, UNACKED, ACKED] {
        let base = fixture();
        let expected = intent(base.path());
        let token = child_marker(base.path());
        let output = child_command(base.path(), phase)
            .env(CHILD_TOKEN, token)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(EXITED), "{phase}: {output:?}");
        let handle = profile(base.path());
        let store = Store::new(&handle).unwrap();
        if phase == PARTIAL {
            let raw = fs::read(store.path(&expected.key)).unwrap();
            assert_eq!(raw.len(), HEADER.len() + DIGEST_LEN);
            assert!(matches!(
                store.read(&expected.key),
                Err(HoldError::InvalidRecord)
            ));
        } else {
            assert_eq!(store.read(&expected.key).unwrap(), expected);
        }
        assert_eq!(intent_object(base.path()), expected.live_before);
        assert!(matches!(
            store.persist(&expected),
            Err(HoldError::Io("create new record", e)) if e.kind() == io::ErrorKind::AlreadyExists
        ));
    }
}

pub(super) fn child_fixture(args: [&str; 2], phases: &[&str]) -> Option<(String, File)> {
    let (phase, token) = (env::var_os(CHILD_PHASE), env::var_os(CHILD_TOKEN));
    if phase.is_none() && token.is_none() {
        return None;
    }
    let phase = phase
        .as_deref()
        .and_then(|s| s.to_str())
        .filter(|s| phases.contains(s))
        .expect("invalid restore HOLD child phase");
    let token = token
        .as_deref()
        .and_then(|s| s.to_str())
        .filter(|s| {
            s.len() == 32
                && Uuid::parse_str(s).is_ok_and(|id| !id.is_nil() && id.simple().to_string() == *s)
        })
        .expect("invalid restore HOLD child token");
    assert!(
        env::args_os().skip(1).eq(args.map(OsString::from)),
        "restore HOLD child requires the exact harness invocation"
    );
    let cwd = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(".")
        .expect("cannot open restore HOLD child fixture");
    let path = PathBuf::from(format!("/proc/self/fd/{}", cwd.as_raw_fd()));
    verify_child_marker(&cwd, &path.join(CHILD_MARKER), token)
        .unwrap_or_else(|e| panic!("restore HOLD child marker rejected: {e}"));
    Some((phase.to_owned(), cwd))
}

pub(super) fn child_marker(fixture_dir: &Path) -> String {
    let token = Uuid::new_v4().simple().to_string();
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(fixture_dir.join(CHILD_MARKER))
        .unwrap()
        .write_all(token.as_bytes())
        .unwrap();
    token
}

fn verify_child_marker(cwd: &File, marker: &Path, token: &str) -> Result<()> {
    let fixture = Store::new(cwd)?;
    let first = at("find fixture marker", fs::symlink_metadata(marker))?;
    fixture.check_metadata(&first)?;
    if first.len() != token.len() as u64 {
        return Err(HoldError::WrongBinding);
    }
    let file = at(
        "open fixture marker",
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(marker),
    )?;
    let opened = at("stat fixture marker", file.metadata())?;
    fixture.check_file(&file, &opened)?;
    if !same_image(&first, &opened) {
        return Err(HoldError::UntrustedStorage);
    }
    let mut bytes = Vec::new();
    at(
        "read fixture marker",
        (&file)
            .take((token.len() + 1) as u64)
            .read_to_end(&mut bytes),
    )?;
    if !same_image(
        &opened,
        &at("recheck fixture marker handle", file.metadata())?,
    ) || !same_image(
        &opened,
        &at("recheck fixture marker name", fs::symlink_metadata(marker))?,
    ) {
        return Err(HoldError::UntrustedStorage);
    }
    fixture.check_dir()?;
    if bytes != token.as_bytes() {
        return Err(HoldError::WrongBinding);
    }
    Ok(())
}

fn child_command(fixture_dir: &Path, phase: &str) -> Command {
    let mut command = Command::new(env::current_exe().unwrap());
    command
        .args(CHILD_ARGS)
        .current_dir(fixture_dir)
        .env(CHILD_PHASE, phase)
        .env_remove(CHILD_TOKEN);
    command
}

#[test]
fn child_rejects_unverified_launch_without_creating_hold() {
    let marked = fixture();
    let token = child_marker(marked.path());
    let wrong_token = Uuid::new_v4().simple().to_string();
    assert_ne!(wrong_token, token);
    let unmarked = fixture();
    let linked = fixture();
    symlink(
        marked.path().join(CHILD_MARKER),
        linked.path().join(CHILD_MARKER),
    )
    .unwrap();
    for (dir, phase, presented, extra_arg, error) in [
        (
            marked.path(),
            "unknown",
            Some(token.as_str()),
            None,
            "invalid restore HOLD child phase",
        ),
        (
            marked.path(),
            ACKED,
            None,
            None,
            "invalid restore HOLD child token",
        ),
        (
            marked.path(),
            ACKED,
            Some(wrong_token.as_str()),
            None,
            "restore HOLD child marker rejected",
        ),
        (
            unmarked.path(),
            ACKED,
            Some(token.as_str()),
            None,
            "restore HOLD child marker rejected",
        ),
        (
            linked.path(),
            ACKED,
            Some(token.as_str()),
            None,
            "restore HOLD child marker rejected",
        ),
        (
            marked.path(),
            ACKED,
            Some(token.as_str()),
            Some("--nocapture"),
            "restore HOLD child requires the exact harness invocation",
        ),
    ] {
        let mut command = child_command(dir, phase);
        if let Some(value) = presented {
            command.env(CHILD_TOKEN, value);
        }
        if let Some(arg) = extra_arg {
            command.arg(arg);
        }
        let output = command.output().unwrap();
        assert!(!output.status.success(), "{output:?}");
        assert_ne!(output.status.code(), Some(EXITED), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stdout).contains(error)
                || String::from_utf8_lossy(&output.stderr).contains(error),
            "expected {error}: {output:?}"
        );
        assert_eq!(fs::read_dir(dir.join("profile")).unwrap().count(), 0);
    }
}
