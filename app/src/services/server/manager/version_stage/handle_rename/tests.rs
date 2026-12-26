use super::*;
use std::{env, fs, path::PathBuf, process::Command};

pub(super) const LATE: &str = ".runtime-late";
pub(super) const FREE: &str = ".runtime-free";
pub(super) const CANDIDATE: &[u8] = b"\0candidate\xff\r\n";
const META: &[u8] = b"{ \"jar\":\"server.jar\", \"extra\":true }\r\n";
pub(super) const FOREIGN: &[u8] = b"\0foreign\xfe\r\n";

pub(super) fn absent(path: &Path) {
    assert_eq!(
        fs::symlink_metadata(path).unwrap_err().kind(),
        ErrorKind::NotFound
    );
}

// Don't assume how Win32 will resolve the leaf. Even an implementation
// resolving against CWD must never move a fixture into the checkout. Run
// exactly one named test in a child with a disposable, otherwise empty CWD;
// never change the process-wide CWD of the parallel Rust test suite.
macro_rules! isolated {
    // The child starts a fresh libtest invocation, not inheriting the
    // parent's --ignored. Pair the attribute and exact-child flag here.
    (research, $name:ident, $body:block) => {
        isolated!(@case [#[ignore = "Windows rename research workflow"]] ["--ignored"] $name, $body);
    };
    ($name:ident, $body:block) => {
        isolated!(@case [] [] $name, $body);
    };
    (@case [$($attr:tt)*] [$($flag:literal)?] $name:ident, $body:block) => {
        #[test]
        $($attr)*
        fn $name() {
            const CHILD: &str = "BRASSMC_HANDLE_RENAME_CHILD";
            let full = concat!(module_path!(), "::", stringify!($name));
            let (_, test) = full.split_once("::").unwrap();
            if env::var(CHILD).as_deref() == Ok(test) {
                $body
                println!("HANDLE_RENAME_COMPLETED:{test}");
            } else {
                let cwd = tempfile::tempdir().unwrap();
                let output = Command::new(env::current_exe().unwrap())
                    .args(["--exact", test, $($flag,)? "--test-threads=1", "--nocapture"])
                    .env(CHILD, test)
                    .current_dir(cwd.path())
                    .output()
                    .unwrap();
                let stdout = String::from_utf8_lossy(&output.stdout);
                let stderr = String::from_utf8_lossy(&output.stderr);
                assert!(
                    output.status.success()
                        && stdout.contains(&format!("HANDLE_RENAME_COMPLETED:{test}")),
                    "child {}: {stdout}\n{stderr}", output.status
                );
                eprint!("{stderr}");
                assert_eq!(fs::read_dir(cwd.path()).unwrap().count(), 0);
            }
        }
    };
}

pub(super) use isolated;

pub(super) struct Fixture {
    pub(super) source: PathBuf,
    pub(super) root: PathBuf,
    pub(super) original: Pin,
    pub(super) target: Pin,
    // Drop the retained comparison handles before the enclosing tree.
    pub(super) tree: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self::in_tree(tempfile::tempdir().unwrap())
    }

    pub(super) fn in_tree(tree: tempfile::TempDir) -> Self {
        let source = tree.path().join("staging").join("candidate");
        let root = tree.path().join("server");
        fs::create_dir_all(&source).unwrap();
        fs::create_dir(&root).unwrap();
        fs::write(source.join("server.jar"), CANDIDATE).unwrap();
        fs::write(root.join("server.json"), META).unwrap();
        fs::write(root.join("server.jar"), b"active").unwrap();
        fs::write(root.join("world"), FOREIGN).unwrap();
        let original = Pin::observe(&source).unwrap();
        let target = Pin::observe(&root).unwrap();
        Self {
            source,
            root,
            original,
            target,
            tree,
        }
    }

    fn request(&self) -> Request {
        Request::acquire(&self.source, &self.original, &self.root, &self.target).unwrap()
    }

    pub(super) fn server_unchanged(&self, root: &Path) {
        assert_eq!(Pin::observe(root).unwrap().key, self.target.key);
        assert_eq!(fs::read(root.join("server.json")).unwrap(), META);
        assert_eq!(fs::read(root.join("server.jar")).unwrap(), b"active");
        assert_eq!(fs::read(root.join("world")).unwrap(), FOREIGN);
    }

    pub(super) fn candidate(&self, path: &Path) {
        assert_eq!(Pin::observe(path).unwrap().key, self.original.key);
        assert_eq!(fs::read_dir(path).unwrap().count(), 1);
        assert_eq!(fs::read(path.join("server.jar")).unwrap(), CANDIDATE);
    }

    fn collided(&self, request: &Request) {
        let mut attempted = false;
        let error = request
            .rename_after_check(LATE, || attempted = true)
            .unwrap_err();
        assert!(attempted, "a preflight error is not a collision result");
        eprintln!("late target: {error}");
        assert!(error.raw_os_error().is_some());
        self.candidate(&self.source);
        self.server_unchanged(&self.root);
        absent(Path::new(LATE));
        absent(&self.source.with_file_name(LATE));
    }

    fn move_to_free(&self, request: &Request, root: &Path, leaf: &str) {
        absent(&root.join(leaf));
        absent(Path::new(leaf));
        let result = request.rename(leaf);
        if let Err(error) = result {
            self.candidate(&self.source);
            self.server_unchanged(root);
            absent(&root.join(leaf));
            panic!("FileRenameInfo with a non-null RootDirectory failed: {error}");
        }
        absent(&self.source);
        absent(Path::new(leaf));
        absent(&self.source.with_file_name(leaf));
        self.candidate(&root.join(leaf));
        assert_eq!(
            directory_key(&request.source.file).unwrap(),
            self.original.key
        );
        assert_eq!(directory_key(&request.root.file).unwrap(), self.target.key);
        self.server_unchanged(root);
    }
}

#[test]
#[ignore = "Windows rename research workflow"]
fn layout_and_relative_utf16_byte_count() {
    let pointer = size_of::<*mut c_void>();
    assert_eq!(size_of::<Key>(), 24);
    assert_eq!(std::mem::align_of::<SdkRenameInfo>(), pointer);
    assert_eq!(size_of::<SdkRenameInfo>(), 2 * pointer + 8);
    assert_eq!(offset_of!(SdkRenameInfo, root), pointer);
    assert_eq!(offset_of!(SdkRenameInfo, name_bytes), 2 * pointer);
    assert_eq!(offset_of!(SdkRenameInfo, name), 2 * pointer + 4);
    assert_eq!(std::mem::align_of::<RenameInfo>(), pointer);
    assert_eq!(offset_of!(RenameInfo, root), pointer);
    assert_eq!(offset_of!(RenameInfo, name_bytes), 2 * pointer);
    assert_eq!(offset_of!(RenameInfo, name), 2 * pointer + 4);
    let longest = format!(".runtime-{}", "x".repeat(246));
    for leaf in [".runtime-Я𐐀", &longest] {
        let request = RenameInfo::encode(leaf).unwrap();
        let units: Vec<_> = leaf.encode_utf16().collect();
        assert_eq!(request.replace_or_flags, 0);
        assert_eq!(request.name_bytes as usize, 2 * units.len());
        assert_eq!(&request.name[..units.len()], units.as_slice());
        assert_eq!(request.name[units.len()], 0);
        assert_eq!(
            request.request_size() as usize,
            size_of::<SdkRenameInfo>() + 2 * units.len()
        );
        assert!(request.name[units.len()..].iter().all(|&unit| unit == 0));
        assert!(request.request_size() as usize + 2 <= size_of::<RenameInfo>());
    }
    for bad in [
        "",
        ".",
        "..",
        ".runtime-",
        ".runtime-..",
        "C:\\server",
        ".runtime-a\\b",
        ".runtime-a/b",
        ".runtime-a:b",
        ".runtime-x\0y",
        ".runtime-x.",
        ".runtime-x ",
        &format!("{longest}x"),
    ] {
        assert!(RenameInfo::encode(bad).is_err(), "{bad:?}");
    }
}

mod diagnostics;

isolated!(
    research,
    win32_size_and_root_matrix_requires_verified_moves,
    {
        diagnostics::run();
    }
);

#[test]
#[ignore = "Windows rename research workflow"]
fn unsupported_missing_or_mismatched_identity_is_rejected() {
    let key = Key {
        volume: 1,
        id: [1; 16],
    };
    for name in ["NTFS", "ReFS"] {
        let units: Vec<_> = name.encode_utf16().collect();
        assert_eq!(require_capability(&units, key).unwrap(), key);
        assert!(require_capability(&units, Key::default()).is_err());
    }
    for name in ["", "FAT32", "exFAT", "NTFS-other"] {
        assert!(require_capability(&name.encode_utf16().collect::<Vec<_>>(), key).is_err());
    }
    assert!(distinct_same_volume(key, key).is_err());
    assert!(distinct_same_volume(key, Key { volume: 2, ..key }).is_err());
}

isolated!(research, verified_source_moves_to_relative_unicode_leaf, {
    let f = Fixture::new();
    let request = f.request();
    eprintln!(
        "FileRenameInfo fixture: {}",
        String::from_utf16(&filesystem(&request.source.file).unwrap()).unwrap()
    );
    f.move_to_free(&request, &f.root, ".runtime-Я𐐀");
});

#[test]
#[ignore = "Windows rename research workflow"]
fn byte_identical_substitution_before_acquisition_rejects_both_endpoints() {
    for source in [true, false] {
        let f = Fixture::new();
        let path = if source { &f.source } else { &f.root };
        let retired = f.tree.path().join("retired");
        fs::rename(path, &retired).unwrap();
        fs::create_dir(path).unwrap();
        for entry in fs::read_dir(&retired).unwrap() {
            let entry = entry.unwrap();
            fs::copy(entry.path(), path.join(entry.file_name())).unwrap();
        }
        let replacement = Pin::observe(path).unwrap();
        assert_ne!(replacement.key, Pin::observe(&retired).unwrap().key);
        let error = Request::acquire(&f.source, &f.original, &f.root, &f.target)
            .err()
            .unwrap();
        assert_eq!(error.to_string(), "substituted directory");
        assert_eq!(Pin::observe(path).unwrap().key, replacement.key);
        f.candidate(if source { &retired } else { &f.source });
        f.server_unchanged(if source { &f.root } else { &retired });
        absent(&f.root.join(FREE));
    }
}

isolated!(
    research,
    held_source_and_root_block_external_moves_not_handle_commit,
    {
        let f = Fixture::new();
        let request = f.request();
        let retired = f.tree.path().join("retired");
        for path in [&f.source, &f.root] {
            let error = fs::rename(path, &retired).unwrap_err();
            eprintln!("competing directory move: {error}");
            absent(&retired);
        }
        f.candidate(&f.source);
        f.server_unchanged(&f.root);
        f.move_to_free(&request, &f.root, FREE);
        drop(request);
        fs::rename(f.root.join(FREE), &retired).unwrap();
        f.candidate(&retired);
        let moved = f.tree.path().join("moved-server");
        fs::rename(&f.root, &moved).unwrap();
        f.server_unchanged(&moved);
    }
);

isolated!(research, existing_deny_delete_conflicts_before_commit, {
    let f = Fixture::new();
    let blocker = super::super::deny_delete(&f.source).unwrap();
    let error = Request::acquire(&f.source, &f.original, &f.root, &f.target)
        .err()
        .unwrap();
    assert_eq!(error.raw_os_error(), Some(32)); // ERROR_SHARING_VIOLATION
    f.candidate(&f.source);
    f.server_unchanged(&f.root);
    absent(&f.root.join(FREE));
    drop(blocker);
    f.move_to_free(&f.request(), &f.root, FREE);
});

isolated!(
    research,
    movable_source_control_ignores_byte_identical_last_moment_swap,
    {
        let f = Fixture::new();
        // Diagnostic only: keep DELETE access but relax source sharing to
        // distinguish a true handle move from a last-moment pathname lookup.
        let request = Request {
            source: f
                .original
                .acquire(&f.source, DELETE, SHARE_RW | SHARE_DELETE)
                .unwrap(),
            root: f
                .target
                .acquire(
                    &f.root,
                    LIST_DIRECTORY | ADD_SUBDIRECTORY | TRAVERSE,
                    SHARE_RW,
                )
                .unwrap(),
        };
        let retired = f.tree.path().join("retired");
        let mut decoy = None;
        absent(&f.root.join(FREE));
        let result = request.rename_after_check(FREE, || {
            fs::rename(&f.source, &retired).unwrap();
            fs::create_dir(&f.source).unwrap();
            fs::write(f.source.join("server.jar"), CANDIDATE).unwrap();
            decoy = Some(Pin::observe(&f.source).unwrap());
        });
        let decoy = decoy.unwrap();
        assert_ne!(decoy.key, f.original.key);
        assert_eq!(Pin::observe(&f.source).unwrap().key, decoy.key);
        assert_eq!(fs::read(f.source.join("server.jar")).unwrap(), CANDIDATE);
        f.server_unchanged(&f.root);
        absent(Path::new(FREE));
        if let Err(error) = result {
            f.candidate(&retired);
            absent(&f.root.join(FREE));
            panic!("handle-relative move after a source swap failed: {error}");
        }
        absent(&retired);
        f.candidate(&f.root.join(FREE));
        assert_eq!(directory_key(&request.source.file).unwrap(), f.original.key);
    }
);

isolated!(
    research,
    movable_root_control_uses_original_not_reused_spelling,
    {
        let f = Fixture::new();
        // Only this diagnostic control deliberately allows renaming the root.
        let request = Request {
            source: f.original.acquire(&f.source, DELETE, SHARE_RW).unwrap(),
            root: f
                .target
                .acquire(
                    &f.root,
                    LIST_DIRECTORY | ADD_SUBDIRECTORY | TRAVERSE,
                    SHARE_RW | SHARE_DELETE,
                )
                .unwrap(),
        };
        let moved = f.tree.path().join("moved-server");
        fs::rename(&f.root, &moved).unwrap();
        fs::create_dir(&f.root).unwrap();
        let replacement = Pin::observe(&f.root).unwrap();
        assert_ne!(replacement.key, f.target.key);
        f.move_to_free(&request, &moved, FREE);
        assert_eq!(Pin::observe(&f.root).unwrap().key, replacement.key);
        assert_eq!(fs::read_dir(&f.root).unwrap().count(), 0);
    }
);

isolated!(
    research,
    late_empty_and_occupied_targets_survive_with_pinned_ids,
    {
        for occupied in [false, true] {
            let f = Fixture::new();
            let request = f.request();
            let late = f.root.join(LATE);
            absent(&late);
            fs::create_dir(&late).unwrap();
            if occupied {
                fs::write(late.join("server.jar"), FOREIGN).unwrap();
            }
            let foreign = Pin::observe(&late).unwrap();
            f.collided(&request);
            let unchanged = || {
                assert_eq!(Pin::observe(&late).unwrap().key, foreign.key);
                assert_eq!(fs::read_dir(&late).unwrap().count(), usize::from(occupied));
                if occupied {
                    assert_eq!(fs::read(late.join("server.jar")).unwrap(), FOREIGN);
                }
            };
            unchanged();
            // Same two handles: blanket API rejection is not a collision pass.
            f.move_to_free(&request, &f.root, FREE);
            unchanged();
        }
    }
);

fn reject_endpoints(f: &Fixture, path: &Path) {
    assert_eq!(
        Pin::observe(path).err().unwrap().kind(),
        ErrorKind::InvalidInput
    );
    assert!(f.original.acquire(path, DELETE, SHARE_RW).is_err());
    assert!(f
        .target
        .acquire(path, LIST_DIRECTORY | ADD_SUBDIRECTORY | TRAVERSE, SHARE_RW)
        .is_err());
}

isolated!(
    research,
    hardlink_is_neither_directory_endpoint_nor_replaceable_target,
    {
        let f = Fixture::new();
        let request = f.request();
        let late = f.root.join(LATE);
        absent(&late);
        let world = f.root.join("world");
        fs::hard_link(&world, &late).unwrap();
        let held = open(&late, 0, SHARE_RW | SHARE_DELETE).unwrap();
        let key = identity(&held).unwrap();
        reject_endpoints(&f, &late);
        f.collided(&request);
        for path in [&world, &late] {
            assert_eq!(
                identity(&open(path, 0, SHARE_RW | SHARE_DELETE).unwrap()).unwrap(),
                key
            );
            assert_eq!(fs::read(path).unwrap(), FOREIGN);
        }
        f.move_to_free(&request, &f.root, FREE);
    }
);

isolated!(
    research,
    junction_is_neither_directory_endpoint_nor_replaceable_target,
    {
        let f = Fixture::new();
        let request = f.request();
        let late = f.root.join(LATE);
        absent(&late);
        let real = f.root.join("real");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("user"), FOREIGN).unwrap();
        let original = Pin::observe(&real).unwrap();
        // Fixed literals only; no path interpolation or privileged symlink mode.
        let cmd = PathBuf::from(env::var_os("SystemRoot").unwrap()).join("System32\\cmd.exe");
        let result = Command::new(cmd)
            .current_dir(&f.root)
            .args(["/d", "/c", "mklink", "/J", ".runtime-late", "real"])
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        assert!(link_like(&fs::symlink_metadata(&late).unwrap()));
        let held = open(&late, 0, SHARE_RW | SHARE_DELETE).unwrap();
        let key = identity(&held).unwrap();
        assert_ne!(key, original.key);
        reject_endpoints(&f, &late);
        f.collided(&request);
        assert_eq!(
            identity(&open(&late, 0, SHARE_RW | SHARE_DELETE).unwrap()).unwrap(),
            key
        );
        assert_eq!(Pin::observe(&real).unwrap().key, original.key);
        assert_eq!(fs::read(real.join("user")).unwrap(), FOREIGN);
        assert_eq!(fs::read_dir(&real).unwrap().count(), 1);
        f.move_to_free(&request, &f.root, FREE);
    }
);
