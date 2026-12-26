//! Independent Windows child tests. One call per fresh fixture; no retries.
//! Separate CI filter: `handle_rename::native::comparison::`.
//! Within each row vary just the two extra root access bits. The NT sharing
//! example uses traverse/read-attributes; it does not forbid extra rights:
//! https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/ns-ntifs-_file_rename_information
//! Compare adjacent rows at fixed root access: explicit SYNCHRONIZE (not
//! measured granted rights), source opening recipe, rename API, then NT I/O
//! mode. A split by API cannot identify the internal layer returning error 87.
use super::super::tests::{absent, Fixture, FOREIGN};
use super::*;
use std::{env, fs};

const LEAF: &str = ".runtime-Я𐐀";
const ALREADY_EXISTS: i32 = 183;
const COLLISION: i32 = 0xc000_0035u32 as i32;

#[derive(Clone, Copy, Debug)]
enum Profile {
    PathWin32,
    PathSynchronizeWin32,
    RelativeSyncWin32,
    RelativeSyncNt,
    RelativeAsyncNt,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Destination {
    Free,
    Empty,
    Populated,
}

enum Outcome {
    Win32(io::Result<()>),
    Nt(i32),
}

// The matched class-10 control uses only a synchronous NtOpenFile source.
// Never wait on that file object or pass it to NativeRequest::rename.
fn synchronous_nt(request: &Request, before_call: impl FnOnce()) -> Outcome {
    let mut info = RenameInfo::encode(LEAF).unwrap();
    info.root = request.root.file.as_raw_handle();
    let size = info.request_size();
    assert_eq!(info.replace_or_flags, 0);
    assert!(size as usize <= offset_of!(RenameInfo, name) + info.name.len() * 2);
    let mut iosb = IoStatusBlock::new();
    before_call();
    // SAFETY: synchronous non-alertable directory handle, exclusive to this
    // child. The checked class-10 record, writable IOSB and both handles
    // remain live until the call returns a definitive status.
    let status = unsafe {
        NtSetInformationFile(
            request.source.file.as_raw_handle(),
            &raw mut iosb,
            (&raw const info).cast(),
            size,
            FILE_RENAME_INFORMATION,
        )
    };
    if status == PENDING {
        // No return, unwind, status-block read or release of borrowed storage.
        std::process::abort();
    }
    Outcome::Nt(status)
}

fn issue(f: &Fixture, profile: Profile, root_access: u32, before_call: impl FnOnce()) -> Outcome {
    distinct_same_volume(f.original.key, f.target.key).unwrap();
    let root = || f.target.acquire(&f.root, root_access, SHARE_RW).unwrap();
    let relative = |mode| {
        let parent = open(f.source.parent().unwrap(), TRAVERSE, SHARE_RW).unwrap();
        directory_key(&parent).unwrap();
        let source = open_candidate(&parent, SHARE_RW, mode).unwrap();
        check_source(&source, f.original.key).unwrap();
        source
    };
    let source = match profile {
        Profile::PathWin32 => f.original.acquire(&f.source, DELETE, SHARE_RW).unwrap(),
        Profile::PathSynchronizeWin32 => f
            .original
            .acquire(&f.source, DELETE | SYNCHRONIZE, SHARE_RW)
            .unwrap(),
        Profile::RelativeSyncWin32 | Profile::RelativeSyncNt => Pin {
            file: relative(CandidateIo::Sync).into(),
            key: f.original.key,
        },
        Profile::RelativeAsyncNt => {
            let mut request = NativeRequest {
                source: relative(CandidateIo::Async),
                original: f.original.key,
                target: root(),
            };
            return Outcome::Nt(match request.rename(LEAF, before_call) {
                Ok(()) => SUCCESS,
                Err(status) => status,
            });
        }
    };
    let request = Request {
        source,
        root: root(),
    };
    let check = || {
        assert_eq!(directory_key(&request.source.file).unwrap(), f.original.key);
        assert_eq!(directory_key(&request.root.file).unwrap(), f.target.key);
    };
    let outcome = if matches!(profile, Profile::RelativeSyncNt) {
        check();
        synchronous_nt(&request, before_call)
    } else {
        // Request checks both identities immediately before the injection.
        let mut attempted = false;
        let result = request.rename_after_check(LEAF, || {
            before_call();
            attempted = true;
        });
        // A preflight error may itself carry an OS code. It is not a
        // rename observation, even if that code happens to be 183.
        assert!(
            attempted,
            "Win32 rename not attempted: preflight {result:?}"
        );
        Outcome::Win32(result)
    };
    check();
    outcome
}

fn cell(profile: Profile, access: u32, destination: Destination) -> bool {
    let cwd = env::current_dir().unwrap();
    assert_eq!(fs::read_dir(&cwd).unwrap().count(), 0);
    let f = Fixture::in_tree(tempfile::tempdir_in(&cwd).unwrap());
    let target = f.root.join(LEAF);
    let sibling = f.source.with_file_name(LEAF);
    absent(&target);
    absent(&sibling);
    absent(Path::new(LEAF));
    let context = format!(
        "fs={} pointer={} profile={profile:?} root={:#x} destination={destination:?}",
        String::from_utf16(&filesystem(&f.target.file).unwrap()).unwrap(),
        size_of::<RawHandle>(),
        READ_ATTRIBUTES | access,
    );
    eprintln!("RENAME_COMPARE_BEGIN {context}");
    let mut foreign = None;
    let outcome = issue(&f, profile, access, || {
        if destination != Destination::Free {
            fs::create_dir(&target).unwrap();
            if destination == Destination::Populated {
                fs::write(target.join("guard"), FOREIGN).unwrap();
            }
            // Don't leave an open target handle that could prevent replacement.
            foreign = Some(Pin::observe(&target).unwrap().key);
        }
    });
    let (moved, collision) = match outcome {
        Outcome::Win32(Ok(())) => {
            eprintln!("RENAME_COMPARE {context} win32=success");
            (true, false)
        }
        Outcome::Win32(Err(error)) => {
            let code = error.raw_os_error();
            eprintln!("RENAME_COMPARE {context} win32=error code={code:?} error={error:?}");
            (false, code == Some(ALREADY_EXISTS))
        }
        Outcome::Nt(status) => {
            eprintln!("RENAME_COMPARE {context} nt={status:#010x}");
            (status == SUCCESS, status == COLLISION)
        }
    };
    absent(Path::new(LEAF));
    absent(&sibling);
    f.server_unchanged(&f.root);
    if let Some(key) = foreign {
        f.candidate(&f.source);
        assert_eq!(Pin::observe(&target).unwrap().key, key);
        let populated = destination == Destination::Populated;
        assert_eq!(
            fs::read_dir(&target).unwrap().count(),
            usize::from(populated)
        );
        if populated {
            assert_eq!(fs::read(target.join("guard")).unwrap(), FOREIGN);
        }
        collision
    } else if moved {
        absent(&f.source);
        f.candidate(&target);
        true
    } else {
        f.candidate(&f.source);
        absent(&target);
        false
    }
}

fn compare(destination: Destination) {
    let mut failures = Vec::new();
    for profile in [
        Profile::PathWin32,
        Profile::PathSynchronizeWin32,
        Profile::RelativeSyncWin32,
        Profile::RelativeSyncNt,
        Profile::RelativeAsyncNt,
    ] {
        for extra in [
            0,
            LIST_DIRECTORY,
            ADD_SUBDIRECTORY,
            LIST_DIRECTORY | ADD_SUBDIRECTORY,
        ] {
            let access = TRAVERSE | extra;
            // Collect status mismatches, but never continue past an integrity failure.
            if !cell(profile, access, destination) {
                failures.push((profile, READ_ATTRIBUTES | access));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{destination:?} controls failed: {failures:?}"
    );
}

// The shared isolated! macro resolves Command::new at its invocation site.
use super::super::tests::isolated;
use std::process::Command;

isolated!(research, free_requires_original_directory_move, {
    compare(Destination::Free);
});

isolated!(research, late_empty_requires_collision, {
    compare(Destination::Empty);
});

isolated!(research, late_populated_requires_collision, {
    compare(Destination::Populated);
});
