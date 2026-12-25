//! Bounded Win32 controls, not alternatives for publishing a runtime.
//! Each cell gets new pins, a new source and one Win32 rename request.
use super::*;
use std::{
    mem::align_of,
    os::windows::ffi::OsStrExt,
    path::{Component, Prefix},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    HeldRoot,
    NullAbsolute,
    NullLeaf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Length {
    Counted,
    ThroughNul,
    SdkPlusName,
    SdkPlusNameAndNul,
}

impl Length {
    fn size(self, info: &RenameInfo) -> u32 {
        let counted = offset_of!(RenameInfo, name) as u32 + info.name_bytes;
        match self {
            Self::Counted => counted,
            Self::ThroughNul => counted + 2, // db5ec2f
            Self::SdkPlusName => info.request_size(),
            Self::SdkPlusNameAndNul => info.request_size() + 2,
        }
    }
}

fn cell(mode: Mode, length: Length, occupied: bool, leaf: &str) -> bool {
    let f = Fixture::new();
    let request = f.request();
    let target = f.root.join(leaf);
    let sibling = f.source.with_file_name(leaf);
    absent(&sibling);
    absent(&target);
    let foreign = occupied.then(|| {
        fs::create_dir(&target).unwrap();
        Pin::observe(&target).unwrap()
    });
    let info = match mode {
        Mode::HeldRoot | Mode::NullLeaf => RenameInfo::encode(leaf).unwrap(),
        Mode::NullAbsolute => {
            // This input is constructed solely from this cell's temporary
            // fixture. No UNC, device namespace or externally supplied path.
            assert!(target.is_absolute());
            assert!(matches!(
                target.components().next(),
                Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_))
            ));
            RenameInfo::from_units(target.as_os_str().encode_wide()).unwrap()
        }
    };
    let bytes = info.name_bytes;
    let size = length.size(&info);
    let mut attempted = false;
    let result = request.issue(info, size, mode == Mode::HeldRoot, || attempted = true);
    assert!(attempted, "preflight failed: {result:?}");
    let code = result
        .as_ref()
        .err()
        .map(|error| error.raw_os_error().unwrap());
    eprintln!(
        "RENAME_CELL mode={mode:?} server_occupied={occupied} length={length:?} N={bytes} size={size} win32={code:?}"
    );
    assert_eq!(directory_key(&request.source.file).unwrap(), f.original.key);
    assert_eq!(directory_key(&request.root.file).unwrap(), f.target.key);
    f.server_unchanged(&f.root);
    if let Some(foreign) = foreign {
        assert!(result.is_err(), "unexpected replacement");
        assert_eq!(Pin::observe(&target).unwrap().key, foreign.key);
        assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
    }
    if result.is_err() {
        f.candidate(&f.source);
        absent(&sibling);
        if !occupied {
            absent(&target);
        }
    } else {
        absent(&f.source);
        if mode == Mode::NullLeaf {
            // A same-parent move would describe bare-name resolution only.
            // The child's CWD is deliberately occupied by a pinned decoy.
            f.candidate(&sibling);
            absent(&target);
        } else {
            f.candidate(&target);
            absent(&sibling);
        }
    }
    // Report every shape before asserting capability. A null-root result
    // never substitutes for a successful held-root move.
    if occupied {
        code.is_some_and(|value| value != 0 && value != 87)
    } else {
        result.is_ok()
    }
}

pub(super) fn run() {
    let cwd = env::current_dir().unwrap();
    assert_eq!(fs::read_dir(&cwd).unwrap().count(), 0);
    let decoy = tempfile::Builder::new()
        .prefix(".runtime-")
        .tempdir_in(&cwd)
        .unwrap();
    let leaf = decoy.path().file_name().unwrap().to_str().unwrap();
    fs::write(decoy.path().join("guard"), FOREIGN).unwrap();
    let pin = Pin::observe(decoy.path()).unwrap();
    eprintln!(
        "RENAME_ABI class={FILE_RENAME_INFO} pointer={} align={} root={} length={} O={} S={} storage={} filesystem={}",
        size_of::<*mut c_void>(),
        align_of::<RenameInfo>(),
        offset_of!(RenameInfo, root),
        offset_of!(RenameInfo, name_bytes),
        offset_of!(RenameInfo, name),
        size_of::<SdkRenameInfo>(),
        size_of::<RenameInfo>(),
        String::from_utf16(&filesystem(&pin.file).unwrap()).unwrap()
    );
    let mut failures = Vec::new();
    for length in [
        Length::Counted,
        Length::ThroughNul,
        Length::SdkPlusName,
        Length::SdkPlusNameAndNul,
    ] {
        for (mode, occupied) in [
            (Mode::HeldRoot, false),
            (Mode::HeldRoot, true),
            (Mode::NullAbsolute, false),
            (Mode::NullAbsolute, true),
            (Mode::NullLeaf, false),
        ] {
            let verified = cell(mode, length, occupied, leaf);
            assert_eq!(Pin::observe(decoy.path()).unwrap().key, pin.key);
            assert_eq!(fs::read(decoy.path().join("guard")).unwrap(), FOREIGN);
            assert_eq!(fs::read_dir(decoy.path()).unwrap().count(), 1);
            if length == Length::SdkPlusName && mode != Mode::NullLeaf && !verified {
                failures.push((mode, occupied));
            }
        }
    }
    assert!(failures.is_empty(), "S + N controls failed: {failures:?}");
}
