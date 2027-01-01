use super::super::super::tests::{
    child_fixture, child_marker, fixture, intent, intent_object, profile, uuid, CHILD_PHASE,
    CHILD_TOKEN,
};
use super::super::{index_name, Intent, Registry, Target};
use super::root::ROOT_MARKER;
use super::*;
use std::{
    collections::BTreeMap,
    env, fmt,
    io::{Read, Seek},
    os::unix::fs::{symlink, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{self, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

mod full_restore;

const AUTHORITY_DIR: &str = "authority";
const INDEX_DIR: &str = "profile";
const ROOT_DIR: &str = "servers";

struct Fixture {
    base: tempfile::TempDir,
    index: Registration,
    witness: WitnessRegistration,
    selected_root: std::sync::Arc<File>,
}

impl Fixture {
    fn new() -> Self {
        let base = fixture();
        let parent = base.path().join(AUTHORITY_DIR);
        fs::DirBuilder::new().mode(0o700).create(&parent).unwrap();
        fs::set_permissions(
            base.path().join(ROOT_DIR),
            fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        File::open(base.path()).unwrap().sync_all().unwrap();
        let pin = root(base.path());
        // Keep an independently opened, unlocked reference to the enrolled
        // root. Its inode cannot be recycled while the fixture retains it.
        let anchor = open_dir(base.path());
        let selected_root = pin_child(&Store::new(&anchor).unwrap(), ROOT_DIR).unwrap();
        assert_eq!(
            pin.identity().unwrap(),
            (
                Object::from(&selected_root.metadata().unwrap()),
                Store::new(&selected_root).unwrap().mount,
            )
        );
        let witness = FileAuthority::provision(&open_dir(&parent), uuid(1), uuid(2), pin).unwrap();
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
            selected_root: std::sync::Arc::new(selected_root),
        }
    }

    fn witness_path(&self) -> PathBuf {
        witness_path(self.base.path(), self.witness.binding)
    }

    fn witness<'a>(&self, dir: &'a File) -> FileAuthority<'a> {
        FileAuthority::open(dir, self.witness, self.index, root(self.base.path())).unwrap()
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

    fn prepare_first(&self) -> Intent {
        let p = self.base.path();
        let first = intent(p);
        let local = profile(p);
        let witness = open_dir(&self.witness_path());
        let mut authority = self.witness(&witness);
        let registry = self.registry(&local);
        registry.initialize(&mut authority).unwrap();
        registry.prepare(&mut authority, &first).unwrap();
        first
    }

    fn assert_first_pending(&self, first: &Intent) {
        let local = profile(self.base.path());
        let witness = open_dir(&self.witness_path());
        let pending = self
            .registry(&local)
            .inspect(&self.witness(&witness))
            .unwrap();
        assert_eq!(pending.len(), 1);
        let pending = pending.into_iter().next().unwrap();
        assert_eq!(pending.key, first.key);
        assert_eq!(&pending.verified.unwrap(), first);
        self.assert_live_unchanged(first);
    }

    fn assert_root_refused(&self, candidate: RootPin, first: &Intent) {
        let index_path = self.base.path().join(INDEX_DIR);
        let witness_path = self.witness_path();
        let snapshot = || (leaves(&index_path), leaves(&witness_path));
        let before = snapshot();
        let local = open_dir(&index_path);
        let independent = open_dir(&witness_path);
        let mut authority =
            FileAuthority::open(&independent, self.witness, self.index, candidate).unwrap();
        let registry = self.registry(&local);
        assert!(authority.current().is_err());
        assert!(registry.inspect(&authority).is_err());
        assert!(registry.initialize(&mut authority).is_err());
        assert!(registry
            .prepare(&mut authority, &second_intent(first))
            .is_err());
        assert_eq!(snapshot(), before);
    }
}

fn leaves(dir: &Path) -> BTreeMap<std::ffi::OsString, Vec<u8>> {
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            (entry.file_name(), fs::read(entry.path()).unwrap())
        })
        .collect()
}

fn witness_path(base: &Path, binding: Binding) -> PathBuf {
    base.join(AUTHORITY_DIR).join(namespace_name(binding))
}

fn try_open_dir(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
}

fn open_dir(path: &Path) -> File {
    try_open_dir(path).unwrap()
}

fn root(base: &Path) -> RootPin {
    RootPin::open(&open_dir(base), ROOT_DIR).unwrap()
}

fn pin_namespaces(cwd: &File, binding: Binding) -> (File, File) {
    try_pin_namespaces(cwd, binding).unwrap_or_else(|error| panic!("{error}"))
}

struct FixturePinError(&'static str, HoldError);

impl fmt::Display for FixturePinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "restore witness fixture {} rejected: {}", self.0, self.1)
    }
}

fn try_pin_namespaces(
    cwd: &File,
    binding: Binding,
) -> std::result::Result<(File, File), FixturePinError> {
    let reject = |part| move |error| FixturePinError(part, error);
    let fixture = Store::new(cwd).map_err(reject("root"))?;
    let local = pin_child(&fixture, INDEX_DIR).map_err(reject("index"))?;
    let parent = pin_child(&fixture, AUTHORITY_DIR).map_err(reject("authority parent"))?;
    let parent = Store::new(&parent).map_err(reject("authority parent"))?;
    let independent = pin_child(&parent, &namespace_name(binding)).map_err(reject("namespace"))?;
    Ok((local, independent))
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

    fn check_selection(&self) -> io::Result<()> {
        self.authority.check_selection()
    }
}

fn run_witness_child(command: &mut Command, fixture_dir: &Path) -> (ExitStatus, String) {
    // Keep diagnostics in the fixture, without a blocking pipe read or wait.
    let mut log = tempfile::NamedTempFile::new_in(fixture_dir).unwrap();
    let mut child = command
        .stdin(Stdio::null())
        .stdout(log.as_file().try_clone().unwrap())
        .stderr(log.as_file().try_clone().unwrap())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let interval = Duration::from_millis(10);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let killed = child.kill();
            let reap_by = Instant::now() + Duration::from_secs(1);
            while Instant::now() < reap_by && matches!(child.try_wait(), Ok(None)) {
                thread::sleep(interval);
            }
            panic!("restore witness child timed out; kill: {killed:?}");
        }
        thread::sleep(interval);
    };
    let log = log.as_file_mut();
    log.rewind().unwrap();
    let mut bytes = Vec::new();
    log.take(16 * 1024).read_to_end(&mut bytes).unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned())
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
    const BUSY: i32 = 89;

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
        let (local, independent) = pin_namespaces(&cwd, binding);
        let root = match RootPin::open(&cwd, ROOT_DIR) {
            Ok(root) => root,
            Err(HoldError::RootBusy) => process::exit(BUSY),
            Err(error) => panic!("restore witness fixture root rejected: {error}"),
        };
        let registry = Registry::new(&local, index)
            .expect("restore witness fixture index registration rejected");
        let mut authority = FileAuthority::open(&independent, witness, index, root)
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
        let (status, output) = run_witness_child(command, p);
        assert!(!status.success(), "{status}: {output}");
        assert_ne!(status.code(), Some(EXITED), "{status}: {output}");
        assert!(output.contains(reason), "{status}: {output}");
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

    let marker_path = p.join(ROOT_DIR).join(ROOT_MARKER);
    let marker_now = || {
        (
            fs::read(&marker_path).unwrap(),
            Object::from(&fs::symlink_metadata(&marker_path).unwrap()),
        )
    };
    let marker = marker_now();
    {
        let independent = open_dir(&f.witness_path());
        let authority = f.witness(&independent);
        assert_eq!(
            authority.current().unwrap().enrollment,
            Enrollment::UnusedGrant
        );
        let (status, output) = run_witness_child(&mut command, p);
        assert_eq!(status.code(), Some(BUSY), "{status}: {output}");
        assert_eq!(fs::read_dir(p.join(INDEX_DIR)).unwrap().count(), 0);
        assert_unchanged(&f.witness_path());
        assert_eq!(marker_now(), marker);
        assert_eq!(fs::read_dir(p.join(ROOT_DIR)).unwrap().count(), 2);
        f.assert_live_unchanged(&first);
        assert_eq!(
            authority.current().unwrap().enrollment,
            Enrollment::UnusedGrant
        );
    }
    // A fresh open can acquire once the parent drops its owning authority.
    // The child exits with the lock owned and no Rust destructors.
    let (status, output) = run_witness_child(&mut command, p);
    assert_eq!(status.code(), Some(EXITED), "{status}: {output}");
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
    assert_eq!(marker_now(), marker);
    f.assert_live_unchanged(&first);
}

#[test]
fn reopened_root_rejects_a_same_path_replacement_even_with_copied_contents() {
    let f = Fixture::new();
    let p = f.base.path();
    let first = f.prepare_first();
    f.assert_first_pending(&first);

    let local = profile(p);
    let independent = open_dir(&f.witness_path());
    let mut stale = f.witness(&independent);
    let path = p.join(ROOT_DIR);
    let original = p.join("displaced-root");
    fs::rename(&path, &original).unwrap();
    assert!(RootPin::open(&open_dir(p), ROOT_DIR).is_err());
    assert!(matches!(
        open_dir(&original).try_lock(),
        Err(fs::TryLockError::WouldBlock)
    ));
    assert!(!path.exists());
    fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
    fs::create_dir(path.join("alpha")).unwrap();
    let meta = path.join("alpha/server.json");
    fs::copy(original.join("alpha/server.json"), &meta).unwrap();
    let marker = path.join(ROOT_MARKER);
    f.assert_root_refused(root(p), &first);
    assert!(!marker.exists());

    let original_marker = original.join(ROOT_MARKER);
    fs::copy(&original_marker, &marker).unwrap();
    // The old lock followed the physical directory, not the spelling. A
    // separate pin can lock the substitute, but neither pin authenticates it.
    assert!(matches!(
        stale.root.check_selection(),
        Err(HoldError::WrongBinding)
    ));
    let registry = f.registry(&local);
    let before = (leaves(&p.join(INDEX_DIR)), leaves(&f.witness_path()));
    assert!(registry.inspect(&stale).is_err());
    assert!(registry
        .prepare(&mut stale, &second_intent(&first))
        .is_err());
    assert_eq!(
        (leaves(&p.join(INDEX_DIR)), leaves(&f.witness_path())),
        before
    );
    f.assert_root_refused(root(p), &first);
    assert_eq!(
        fs::read(&marker).unwrap(),
        fs::read(original_marker).unwrap()
    );
    assert_eq!(fs::read(&meta).unwrap(), br#"{"id":"alpha"}"#);
    assert_eq!(fs::read_dir(&path).unwrap().count(), 2);
    assert_eq!(fs::read_dir(path.join("alpha")).unwrap().count(), 1);

    fs::rename(&path, p.join("replacement-root")).unwrap();
    fs::rename(&original, &path).unwrap();
    drop(stale);
    f.assert_first_pending(&first);
}

#[test]
fn moved_unmarked_root_pin_cannot_provision() {
    let f = Fixture::new();
    let p = f.base.path();
    let selected = p.join("candidate");
    let original = p.join("displaced-candidate");
    let mkdir = |path: &Path| fs::DirBuilder::new().mode(0o700).create(path).unwrap();
    mkdir(&selected);
    let pin = RootPin::open(&open_dir(p), "candidate").unwrap();
    fs::rename(&selected, &original).unwrap();
    mkdir(&selected);
    let parent_path = p.join(AUTHORITY_DIR);
    let parent = open_dir(&parent_path);
    assert!(matches!(
        FileAuthority::provision(&parent, uuid(1), uuid(9), pin),
        Err(HoldError::WrongBinding)
    ));
    assert_eq!(fs::read_dir(parent_path).unwrap().count(), 1);
    assert_eq!(fs::read_dir(p.join(INDEX_DIR)).unwrap().count(), 0);
    for path in [&selected, &original] {
        assert_eq!(fs::read_dir(path).unwrap().count(), 0);
    }
}

#[test]
fn changed_root_selection_after_index_creation_prevents_hold_publication() {
    let f = Fixture::new();
    let p = f.base.path();
    let first = f.prepare_first();
    let next = second_intent(&first);
    let local = profile(p);
    let independent = open_dir(&f.witness_path());
    let mut authority = f.witness(&independent);
    let registry = f.registry(&local);
    let selected = p.join(ROOT_DIR);
    let original = p.join("displaced-root");
    let outcome = registry.prepare_at(&mut authority, &next, |target, step| {
        assert_ne!(
            target,
            Target::Hold,
            "HOLD write after root selection changed"
        );
        if step == Before::Readback {
            fs::rename(&selected, &original)?;
            fs::DirBuilder::new().mode(0o700).create(&selected)?;
        }
        Ok(())
    });
    assert!(matches!(
        outcome,
        Err(HoldError::Io("recheck selected servers root", _))
    ));
    assert!(p.join(INDEX_DIR).join(index_name(2)).exists());
    assert!(!registry.store.path(&next.key).exists());
    assert!(!selected.join(ROOT_MARKER).exists());
    assert!(registry.inspect(&authority).is_err());
    drop(authority);

    fs::remove_dir(&selected).unwrap();
    fs::rename(&original, &selected).unwrap();
    let mut pending = registry
        .inspect(&f.witness(&independent))
        .unwrap()
        .into_iter();
    assert_eq!(pending.next().unwrap().verified.unwrap(), first);
    let missing = pending.next().unwrap();
    assert_eq!(missing.key, next.key);
    assert!(missing.verified.is_err());
    assert!(pending.next().is_none());
    f.assert_live_unchanged(&first);
}

#[test]
fn original_root_without_original_marker_is_not_repaired() {
    let f = Fixture::new();
    let p = f.base.path();
    let marker = p.join(ROOT_DIR).join(ROOT_MARKER);
    let original = p.join("saved-root-marker");
    // Even a genuine, unused witness grant cannot consume enrollment if
    // the physical binding has gone missing.
    fs::rename(&marker, &original).unwrap();
    f.assert_root_refused(root(p), &intent(p));
    assert!(!marker.exists());
    fs::rename(&original, &marker).unwrap();

    let first = f.prepare_first();
    let frame = fs::read(&marker).unwrap();
    fs::write(&marker, b"damaged root marker").unwrap();
    f.assert_root_refused(root(p), &first);
    assert_eq!(fs::read(&marker).unwrap(), b"damaged root marker");
    fs::write(&marker, &frame).unwrap();

    fs::rename(&marker, &original).unwrap();
    f.assert_root_refused(root(p), &first);
    assert!(!marker.exists());
    symlink(&original, &marker).unwrap();
    f.assert_root_refused(root(p), &first);
    assert_eq!(fs::read_link(&marker).unwrap(), original);
    fs::remove_file(&marker).unwrap();
    fs::hard_link(&original, &marker).unwrap();
    f.assert_root_refused(root(p), &first);
    fs::remove_file(&marker).unwrap();

    // Keep both the directory and the marker bytes identical, but change the
    // marker object without relying on a particular inode allocation order.
    fs::copy(&original, &marker).unwrap();
    f.assert_root_refused(root(p), &first);
    assert_eq!(fs::read(&marker).unwrap(), frame);
    f.assert_live_unchanged(&first);
}

#[test]
fn root_pin_rejects_aliases_and_does_not_adopt_an_unknown_selection() {
    let f = Fixture::new();
    let p = f.base.path();
    let first = f.prepare_first();
    let base = open_dir(p);
    for alias in ["", ".", "..", "./servers", "servers/", "servers/../servers"] {
        assert!(RootPin::open(&base, alias).is_err(), "{alias}");
    }
    let path = p.join(ROOT_DIR);
    let alternate = p.join("alternate");
    fs::rename(&path, &alternate).unwrap();
    symlink(&alternate, &path).unwrap();
    assert!(RootPin::open(&base, ROOT_DIR).is_err());
    // Even with a valid marker on the original directory, a different
    // selection is not the enrolled child name under this trusted parent.
    f.assert_root_refused(RootPin::open(&base, "alternate").unwrap(), &first);
    fs::remove_file(&path).unwrap();
    fs::rename(&alternate, &path).unwrap();
    f.assert_first_pending(&first);

    // A directory supplying the registered index cannot serve as the root.
    let witness = open_dir(&f.witness_path());
    assert!(matches!(
        FileAuthority::open(
            &witness,
            f.witness,
            f.index,
            RootPin::open(&base, INDEX_DIR).unwrap(),
        ),
        Err(HoldError::WrongBinding)
    ));
    assert!(!p.join(INDEX_DIR).join(ROOT_MARKER).exists());
}

#[test]
fn switching_registered_roots_and_reopening_recovers_the_original_pending_index() {
    let a = Fixture::new();
    let p = a.base.path();
    let first = a.prepare_first();
    a.assert_first_pending(&first);
    let a_index = leaves(&p.join(INDEX_DIR));
    let a_witness = leaves(&a.witness_path());
    let b_root = p.join("servers-b");
    let b_index = p.join("profile-b");
    for dir in [&b_root, &b_index] {
        fs::DirBuilder::new().mode(0o700).create(dir).unwrap();
    }
    open_dir(p).sync_all().unwrap();
    fs::create_dir(b_root.join("alpha")).unwrap();
    let meta = b_root.join("alpha/server.json");
    fs::copy(p.join("servers/alpha/server.json"), &meta).unwrap();
    let b = || RootPin::open(&open_dir(p), "servers-b").unwrap();
    a.assert_root_refused(b(), &first);
    assert!(!b_root.join(ROOT_MARKER).exists());
    assert_eq!(fs::read_dir(&b_index).unwrap().count(), 0);

    // A and B, under the same parent, can be held and used independently.
    let a_independent = open_dir(&a.witness_path());
    let a_authority = a.witness(&a_independent);
    let parent = open_dir(&p.join(AUTHORITY_DIR));
    let witness = FileAuthority::provision(&parent, first.key.profile, uuid(9), b()).unwrap();
    let b_registration = {
        let local = open_dir(&b_index);
        let index = Registration {
            binding: witness.binding,
            directory: Object::from(&local.metadata().unwrap()),
            mount: Store::new(&local).unwrap().mount,
        };
        let independent = open_dir(&witness_path(p, witness.binding));
        let mut authority = FileAuthority::open(&independent, witness, index, b()).unwrap();
        Registry::new(&local, index)
            .unwrap()
            .initialize(&mut authority)
            .unwrap();
        index
    };
    {
        let local = open_dir(&b_index);
        let independent = open_dir(&witness_path(p, witness.binding));
        let authority = FileAuthority::open(&independent, witness, b_registration, b()).unwrap();
        assert!(Registry::new(&local, b_registration)
            .unwrap()
            .inspect(&authority)
            .unwrap()
            .is_empty());
        let a_local = profile(p);
        assert!(matches!(
            a.registry(&a_local).inspect(&authority),
            Err(HoldError::WrongBinding)
        ));
        let a_pending = a.registry(&a_local).inspect(&a_authority).unwrap();
        assert_eq!(a_pending.len(), 1);
        assert_eq!(
            a_pending.into_iter().next().unwrap().verified.unwrap(),
            first
        );
    }
    drop(a_authority);
    a.assert_root_refused(b(), &first);
    a.assert_first_pending(&first);
    assert_eq!(leaves(&p.join(INDEX_DIR)), a_index);
    assert_eq!(leaves(&a.witness_path()), a_witness);
    assert_eq!(fs::read(&meta).unwrap(), br#"{"id":"alpha"}"#);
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
    fs::DirBuilder::new()
        .mode(0o700)
        .create(p.join("new-root"))
        .unwrap();
    let new_root = || RootPin::open(&open_dir(p), "new-root").unwrap();
    assert!(matches!(
        FileAuthority::provision(&parent, uuid(1), uuid(2), new_root()),
        Err(HoldError::Io(_, e)) if e.kind() == io::ErrorKind::AlreadyExists
    ));
    assert!(!p.join("new-root").join(ROOT_MARKER).exists());
    let other = FileAuthority::provision(&parent, uuid(1), uuid(9), new_root()).unwrap();
    let other_dir = open_dir(&witness_path(p, other.binding));
    assert!(matches!(
        FileAuthority::open(&other_dir, other, f.index, new_root()),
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
        FileAuthority::open(&substitute, f.witness, f.index, root(p)),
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
            f.index,
            root(p),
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
    drop(authority);

    // Take an actual framed write with the same binding and phase from an
    // isolated fixture. Stop before sync so this write never gets a seal.
    let second = f.base.path().join("different-write");
    fs::DirBuilder::new().mode(0o700).create(&second).unwrap();
    let second_dir = open_dir(&second);
    let different = FileAuthority {
        store: Store::new(&second_dir).unwrap(),
        binding: f.witness.binding,
        root: root(f.base.path()),
    };
    let physical = different.root.observe(f.witness.binding).unwrap();
    assert!(different
        .publish_step(Enrollment::UnusedGrant, physical, |part, step| {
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
    assert_eq!(new_state.root, original.root);
    assert_ne!(new_state.write_id, original.write_id);
    drop(different);

    // Model inode reuse without depending on filesystem allocation: retain
    // the observed inode and its genuine old seal, but change the write.
    fs::write(&path, &frame).unwrap();
    let authority = f.witness(&independent);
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
