use super::super::tests::{absent, isolated, Fixture, CANDIDATE, FOREIGN, FREE, LATE};
use super::*;
use std::{env, fs, mem::align_of, path::PathBuf, process::Command};

const COLLISION: i32 = 0xc000_0035u32 as i32;
const SHARING_VIOLATION: i32 = 0xc000_0043u32 as i32;
const ACCESS_DENIED: i32 = 0xc000_0022u32 as i32;
const REPARSE_ENCOUNTERED: i32 = 0xc000_050bu32 as i32;

fn junction_at(parent: &Path, source_alias: bool) {
    // Only fixed literals reach cmd. No paths from outside the fixture.
    let names = if source_alias {
        ["candidate", "retired"]
    } else {
        [".runtime-late", "real"]
    };
    let cmd = PathBuf::from(env::var_os("SystemRoot").unwrap()).join("System32\\cmd.exe");
    let output = Command::new(cmd)
        .current_dir(parent)
        .args(["/d", "/c", "mklink", "/J"])
        .args(names)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(link_like(
        &fs::symlink_metadata(parent.join(names[0])).unwrap()
    ));
}

fn fixture() -> Fixture {
    // Even if the child must abort, its parent owns the whole test tree.
    let cwd = env::current_dir().unwrap();
    assert_eq!(fs::read_dir(&cwd).unwrap().count(), 0);
    Fixture::in_tree(tempfile::tempdir_in(cwd).unwrap())
}

fn acquire(f: &Fixture) -> NativeRequest {
    NativeRequest::acquire(f, SHARE_RW, SHARE_RW).unwrap()
}

fn moved(f: &Fixture, root: &Path, leaf: &str) {
    absent(&f.source);
    absent(&f.source.with_file_name(leaf));
    absent(Path::new(leaf));
    f.candidate(&root.join(leaf));
    f.server_unchanged(root);
}

fn positive(f: &Fixture, request: &mut NativeRequest) {
    absent(&f.root.join(FREE));
    request.rename(FREE, || {}).unwrap();
    moved(f, &f.root, FREE);
}

#[test]
fn nt_layout_and_completion_decisions() {
    let p = size_of::<RawHandle>();
    assert_eq!(size_of::<UnicodeString>(), 2 * p);
    assert_eq!(offset_of!(UnicodeString, length), 0);
    assert_eq!(offset_of!(UnicodeString, maximum_length), 2);
    assert_eq!(offset_of!(UnicodeString, buffer), p);
    let units: Vec<_> = CANDIDATE_LEAF.encode_utf16().collect();
    let name = UnicodeString::from_terminated(&units).unwrap();
    assert_eq!(name.buffer, units.as_ptr());
    assert_eq!(name.length, 18);
    assert_eq!(name.maximum_length, 20);
    assert_eq!(
        usize::from(name.maximum_length),
        std::mem::size_of_val(units.as_slice())
    );
    let end = usize::from(name.length) / size_of::<u16>();
    assert_eq!(String::from_utf16(&units[..end]).unwrap(), "candidate");
    assert_eq!(&units[end..], &[0]);
    assert!(UnicodeString::from_terminated(&units[..end]).is_none());
    assert!(UnicodeString::from_terminated(&[0]).is_none());
    assert!(UnicodeString::from_terminated(&[1, 0, 2, 0]).is_none());
    let mut oversized = vec![1; usize::from(u16::MAX) / 2];
    oversized.push(0);
    assert!(UnicodeString::from_terminated(&oversized).is_none());
    assert_eq!(size_of::<ObjectAttributes>(), 6 * p);
    assert_eq!(offset_of!(ObjectAttributes, root), p);
    assert_eq!(offset_of!(ObjectAttributes, name), 2 * p);
    assert_eq!(offset_of!(ObjectAttributes, attributes), 3 * p);
    assert_eq!(offset_of!(ObjectAttributes, security_descriptor), 4 * p);
    assert_eq!(offset_of!(ObjectAttributes, security_qos), 5 * p);
    assert_eq!(size_of::<IoStatusBlock>(), 2 * p);
    assert_eq!(align_of::<IoStatusBlock>(), p);
    assert_eq!(offset_of!(IoStatusBlock, information), p);
    assert_eq!(offset_of!(RenameInfo, name), 2 * p + 4);
    assert_eq!(size_of::<SdkRenameInfo>(), 2 * p + 8);
    // Decision tests only: not evidence of a real pending kernel request.
    for status in [SUCCESS, COLLISION, SHARING_VIOLATION] {
        assert_eq!(
            completion(status, || panic!("no wait"), || panic!("no load")),
            Some(status)
        );
        assert_eq!(
            completion(PENDING, || WAIT_OBJECT_0, || status),
            Some(status)
        );
    }
    for wait in [0x102, u32::MAX, 0x80] {
        assert_eq!(completion(PENDING, || wait, || panic!("no load")), None);
    }
    assert_eq!(completion(PENDING, || WAIT_OBJECT_0, || PENDING), None);
}

isolated!(nt_unicode_leaf_moves_original_directory, {
    let f = fixture();
    let mut request = acquire(&f);
    let leaf = ".runtime-Я𐐀";
    eprintln!(
        "NT_FIXTURE fs={} pointer={}",
        String::from_utf16(&filesystem(&f.target.file).unwrap()).unwrap(),
        size_of::<RawHandle>()
    );
    absent(&f.root.join(leaf));
    request.rename(leaf, || {}).unwrap();
    moved(&f, &f.root, leaf);
});

isolated!(nt_late_directories_preserve_identity_and_bytes, {
    for occupied in [false, true] {
        for hold in [false, true] {
            let f = fixture();
            let mut request = acquire(&f);
            let target = f.root.join(LATE);
            absent(&target);
            let mut foreign = None;
            let result = request.rename(LATE, || {
                fs::create_dir(&target).unwrap();
                if occupied {
                    fs::write(target.join("server.jar"), FOREIGN).unwrap();
                }
                let pin = Pin::observe(&target).unwrap();
                // Also test without an open target handle that could itself
                // prevent replacement, independently of ReplaceIfExists.
                foreign = Some((pin.key, hold.then_some(pin)));
            });
            let (key, _held) = foreign.unwrap();
            f.candidate(&f.source);
            f.server_unchanged(&f.root);
            assert_eq!(Pin::observe(&target).unwrap().key, key);
            assert_eq!(
                fs::read_dir(&target).unwrap().count(),
                usize::from(occupied)
            );
            if occupied {
                assert_eq!(fs::read(target.join("server.jar")).unwrap(), FOREIGN);
            }
            assert_eq!(result, Err(COLLISION));
            positive(&f, &mut request);
        }
    }
});

isolated!(nt_substitution_before_open_is_rejected, {
    for source in [true, false] {
        let f = fixture();
        let path = if source { &f.source } else { &f.root };
        let retired = f.tree.path().join("retired");
        fs::rename(path, &retired).unwrap();
        fs::create_dir(path).unwrap();
        for entry in fs::read_dir(&retired).unwrap() {
            let entry = entry.unwrap();
            fs::copy(entry.path(), path.join(entry.file_name())).unwrap();
        }
        let replacement = Pin::observe(path).unwrap();
        let error = NativeRequest::acquire(&f, SHARE_RW, SHARE_RW)
            .err()
            .unwrap();
        assert_eq!(
            error,
            if source {
                "unverified NT source"
            } else {
                "substituted directory"
            }
        );
        assert_eq!(Pin::observe(path).unwrap().key, replacement.key);
        f.candidate(if source { &retired } else { &f.source });
        f.server_unchanged(if source { &f.root } else { &retired });
        absent(&f.root.join(FREE));
    }
});

isolated!(nt_sharing_conflict_and_exclusive_source_control, {
    let f = fixture();
    let blocker = super::super::super::deny_delete(&f.source).unwrap();
    let error = NativeRequest::acquire(&f, SHARE_RW, SHARE_RW)
        .err()
        .unwrap();
    assert_eq!(error, format!("NtOpenFile: {SHARING_VIOLATION:#010x}"));
    f.candidate(&f.source);
    absent(&f.root.join(FREE));
    drop(blocker);
    let mut request = acquire(&f);
    let other = f.tree.path().join("other");
    request
        .rename(FREE, || {
            assert!(fs::rename(&f.source, &other).is_err());
            absent(&other);
            f.candidate(&f.source);
        })
        .unwrap();
    moved(&f, &f.root, FREE);
});

isolated!(nt_junction_back_to_original_is_not_admitted, {
    let f = fixture();
    drop(acquire(&f));
    let parent = f.source.parent().unwrap();
    let retired = parent.join("retired");
    fs::rename(&f.source, &retired).unwrap();
    junction_at(parent, true);
    // Following this junction would pass a FileId-only comparison.
    assert_eq!(
        f.source.canonicalize().unwrap(),
        retired.canonicalize().unwrap()
    );
    let error = NativeRequest::acquire(&f, SHARE_RW, SHARE_RW)
        .err()
        .unwrap();
    assert_eq!(error, format!("NtOpenFile: {REPARSE_ENCOUNTERED:#010x}"));
    f.candidate(&retired);
    assert!(link_like(&fs::symlink_metadata(&f.source).unwrap()));
    absent(&f.root.join(FREE));
    f.server_unchanged(&f.root);
});

isolated!(nt_late_source_substitution_selects_held_object, {
    let f = fixture();
    // Relax sharing only in this control so a real swap can be injected.
    let mut request = NativeRequest::acquire(&f, SHARE_RW | SHARE_DELETE, SHARE_RW).unwrap();
    let old = f.tree.path().join("old");
    let mut substitute = None;
    let result = request.rename(FREE, || {
        fs::rename(&f.source, &old).unwrap();
        fs::create_dir(&f.source).unwrap();
        fs::write(f.source.join("server.jar"), CANDIDATE).unwrap();
        substitute = Some(Pin::observe(&f.source).unwrap());
    });
    let substitute = substitute.unwrap();
    assert_ne!(substitute.key, f.original.key);
    assert_eq!(Pin::observe(&f.source).unwrap().key, substitute.key);
    assert_eq!(fs::read(f.source.join("server.jar")).unwrap(), CANDIDATE);
    result.unwrap();
    absent(&old);
    absent(Path::new(FREE));
    f.candidate(&f.root.join(FREE));
    f.server_unchanged(&f.root);
});

isolated!(nt_relocated_root_does_not_select_new_occupant, {
    let f = fixture();
    let mut request = NativeRequest::acquire(&f, SHARE_RW, SHARE_RW | SHARE_DELETE).unwrap();
    let old = f.tree.path().join("old");
    let mut substitute = None;
    let result = request.rename(FREE, || {
        fs::rename(&f.root, &old).unwrap();
        fs::create_dir(&f.root).unwrap();
        substitute = Some(Pin::observe(&f.root).unwrap());
    });
    let substitute = substitute.unwrap();
    assert_ne!(substitute.key, f.target.key);
    assert_eq!(Pin::observe(&f.root).unwrap().key, substitute.key);
    assert_eq!(fs::read_dir(&f.root).unwrap().count(), 0);
    result.unwrap();
    moved(&f, &old, FREE);
});

isolated!(nt_open_child_blocks_move_until_release, {
    let f = fixture();
    let mut request = acquire(&f);
    let child = File::options()
        .read(true)
        .share_mode(SHARE_RW)
        .open(f.source.join("server.jar"))
        .unwrap();
    let status = request.rename(FREE, || {}).unwrap_err();
    assert!(
        matches!(status, SHARING_VIOLATION | ACCESS_DENIED),
        "{status:#010x}"
    );
    absent(&f.root.join(FREE));
    f.candidate(&f.source);
    f.server_unchanged(&f.root);
    drop(child);
    positive(&f, &mut request);
});

isolated!(nt_late_hardlink_and_junction_are_not_replaced, {
    for junction in [false, true] {
        let f = fixture();
        let mut request = acquire(&f);
        let late = f.root.join(LATE);
        let real = f.root.join("real");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("user"), FOREIGN).unwrap();
        let original = Pin::observe(&real).unwrap();
        absent(&late);
        let mut foreign = None;
        let result = request.rename(LATE, || {
            if junction {
                junction_at(&f.root, false);
            } else {
                fs::hard_link(f.root.join("world"), &late).unwrap();
            }
            let file = open(&late, 0, SHARE_RW | SHARE_DELETE).unwrap();
            foreign = Some((identity(&file).unwrap(), file));
        });
        let (key, _held) = foreign.unwrap();
        assert_eq!(
            identity(&open(&late, 0, SHARE_RW | SHARE_DELETE).unwrap()).unwrap(),
            key
        );
        assert_eq!(Pin::observe(&real).unwrap().key, original.key);
        assert_eq!(fs::read(real.join("user")).unwrap(), FOREIGN);
        assert_eq!(fs::read_dir(&real).unwrap().count(), 1);
        if junction {
            assert_ne!(key, original.key);
            assert!(link_like(&fs::symlink_metadata(&late).unwrap()));
        } else {
            assert_eq!(fs::read(&late).unwrap(), FOREIGN);
            assert_eq!(
                identity(&File::open(f.root.join("world")).unwrap()).unwrap(),
                key
            );
        }
        f.candidate(&f.source);
        f.server_unchanged(&f.root);
        assert_eq!(result, Err(COLLISION));
        positive(&f, &mut request);
    }
});
