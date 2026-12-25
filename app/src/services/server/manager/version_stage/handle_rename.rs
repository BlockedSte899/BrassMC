//! Windows unit-test experiment only. No fallback to a pathname move.
//! The two handles inspected here are the two passed to the rename request.
use super::link_like;
use std::{
    ffi::c_void,
    fs::File,
    io::{self, Error, ErrorKind},
    mem::{offset_of, size_of},
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::Path,
    ptr::null_mut,
};

// SDK layouts/signatures cross-checked with the cached windows 0.62.2
// Win32::Storage::FileSystem bindings. The query declarations match mods.rs.
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetFileInformationByHandleEx(
        file: *mut c_void,
        class: i32,
        info: *mut c_void,
        size: u32,
    ) -> i32;
    fn GetVolumeInformationByHandleW(
        file: *mut c_void,
        volume_name: *mut u16,
        volume_name_len: u32,
        serial: *mut u32,
        max_component_len: *mut u32,
        flags: *mut u32,
        filesystem: *mut u16,
        filesystem_len: u32,
    ) -> i32;
    fn SetFileInformationByHandle(
        file: *mut c_void,
        class: i32,
        info: *const c_void,
        size: u32,
    ) -> i32;
}

const FILE_ID_INFO: i32 = 18;
const FILE_RENAME_INFO: i32 = 3;
const DELETE: u32 = 0x10000;
const READ_ATTRIBUTES: u32 = 0x80;
const LIST_DIRECTORY: u32 = 1;
const ADD_SUBDIRECTORY: u32 = 4;
const TRAVERSE: u32 = 0x20;
const SHARE_RW: u32 = 1 | 2;
const SHARE_DELETE: u32 = 4;
const BACKUP_SEMANTICS: u32 = 0x0200_0000;
const OPEN_REPARSE_POINT: u32 = 0x0020_0000;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Key {
    volume: u64,
    id: [u8; 16],
}

fn require_capability(filesystem: &[u16], key: Key) -> io::Result<Key> {
    let name = filesystem.iter().copied();
    if key.id == [0; 16]
        || !(name.clone().eq("NTFS".encode_utf16()) || name.eq("ReFS".encode_utf16()))
    {
        return Err(ErrorKind::Unsupported.into());
    }
    Ok(key)
}

fn filesystem(file: &File) -> io::Result<Vec<u16>> {
    let mut fs = [0u16; 16];
    let handle = file.as_raw_handle();
    // SAFETY: borrowed live handle, writable UTF-16 array with length in
    // units, unused SDK outputs null. No output is consumed on failure.
    if unsafe {
        GetVolumeInformationByHandleW(
            handle,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            fs.as_mut_ptr(),
            fs.len() as u32,
        )
    } == 0
    {
        return Err(Error::last_os_error());
    }
    let end = fs
        .iter()
        .position(|&c| c == 0)
        .ok_or(ErrorKind::InvalidData)?;
    Ok(fs[..end].to_vec())
}

fn identity(file: &File) -> io::Result<Key> {
    let fs = filesystem(file)?;
    let mut key = Key::default();
    // SAFETY: the same live File and a writable, aligned FILE_ID_INFO.
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FILE_ID_INFO,
            (&mut key as *mut Key).cast(),
            size_of::<Key>() as u32,
        )
    } == 0
    {
        return Err(Error::last_os_error());
    }
    require_capability(&fs, key)
}

fn open(path: &Path, access: u32, sharing: u32) -> io::Result<File> {
    File::options()
        .access_mode(READ_ATTRIBUTES | access)
        .share_mode(sharing)
        .custom_flags(BACKUP_SEMANTICS | OPEN_REPARSE_POINT)
        .open(path)
}

fn directory_key(file: &File) -> io::Result<Key> {
    let md = file.metadata()?;
    if !md.is_dir() || link_like(&md) {
        return Err(ErrorKind::InvalidInput.into());
    }
    identity(file)
}

struct Pin {
    file: File,
    key: Key,
}

impl Pin {
    fn observe(path: &Path) -> io::Result<Self> {
        let file = open(path, 0, SHARE_RW | SHARE_DELETE)?;
        let key = directory_key(&file)?;
        Ok(Self { file, key })
    }

    fn acquire(&self, path: &Path, access: u32, sharing: u32) -> io::Result<Self> {
        let file = open(path, access, sharing)?;
        if directory_key(&file)? != self.key {
            return Err(Error::other("substituted directory"));
        }
        Ok(Self {
            file,
            key: self.key,
        })
    }
}

// Layout model only: windows 0.62.2 FILE_RENAME_INFO, with the four-byte
// union represented by its Flags arm. sizeof includes FileName[1] and ABI
// padding. Never pass this one-element type as a variable-length buffer.
#[repr(C)]
struct SdkRenameInfo {
    replace_or_flags: u32,
    root: *mut c_void,
    name_bytes: u32,
    name: [u16; 1],
}

const MAX_NAME_UNITS: usize = 255;

// https://learn.microsoft.com/en-us/windows/win32/api/winbase/ns-winbase-file_rename_info
// Use an inline bounded tail rather than casting an unaligned Vec<u8> or
// indexing beyond a [u16; 1]. Zero the entire union, including Flags. Make
// the 64-bit alignment gap explicit; no trailing padding is passed to Win32.
#[repr(C)]
struct RenameInfo {
    replace_or_flags: u32,
    #[cfg(target_pointer_width = "64")]
    reserved: u32,
    root: *mut c_void,
    name_bytes: u32,
    // Space for all size controls, even sizeof(SDK) + bytes + one WCHAR.
    name: [u16; MAX_NAME_UNITS + 3],
}

impl RenameInfo {
    fn encode(leaf: &str) -> io::Result<Self> {
        // Deliberately narrow test grammar: a single runtime component,
        // never a path, stream, dot alias, device name or embedded NUL.
        let suffix = leaf
            .strip_prefix(super::RUNTIME_PREFIX)
            .ok_or(ErrorKind::InvalidInput)?;
        if suffix.is_empty() || !suffix.chars().all(|c| c.is_alphanumeric() || c == '-') {
            return Err(ErrorKind::InvalidInput.into());
        }
        Self::from_units(leaf.encode_utf16())
    }

    fn from_units(units: impl Iterator<Item = u16>) -> io::Result<Self> {
        let mut info = Self {
            replace_or_flags: 0,
            #[cfg(target_pointer_width = "64")]
            reserved: 0,
            root: null_mut(),
            name_bytes: 0,
            name: [0; MAX_NAME_UNITS + 3],
        };
        for (index, unit) in units.enumerate() {
            if unit == 0 || index >= MAX_NAME_UNITS {
                return Err(ErrorKind::InvalidInput.into());
            }
            info.name[index] = unit;
            info.name_bytes += 2;
        }
        if info.name_bytes == 0 {
            return Err(ErrorKind::InvalidInput.into());
        }
        Ok(info)
    }

    fn request_size(&self) -> u32 {
        // Diagnostic hypothesis, not an assertion about Win32's minimum.
        // FileNameLength still excludes NUL. Supply two more initialized
        // bytes than the db5ec2f offset + name_bytes + WCHAR request.
        size_of::<SdkRenameInfo>() as u32 + self.name_bytes
    }
}

struct Request {
    source: Pin,
    root: Pin,
}

fn distinct_same_volume(source: Key, root: Key) -> io::Result<()> {
    if source.volume != root.volume || source == root {
        return Err(ErrorKind::InvalidInput.into());
    }
    Ok(())
}

impl Request {
    fn acquire(source: &Path, original: &Pin, root: &Path, target: &Pin) -> io::Result<Self> {
        distinct_same_volume(original.key, target.key)?;
        let source = original.acquire(source, DELETE, SHARE_RW)?;
        let root = target.acquire(root, LIST_DIRECTORY | ADD_SUBDIRECTORY | TRAVERSE, SHARE_RW)?;
        Ok(Self { source, root })
    }

    fn rename(&self, leaf: &str) -> io::Result<()> {
        self.rename_after_check(leaf, || {})
    }

    fn rename_after_check(&self, leaf: &str, before_call: impl FnOnce()) -> io::Result<()> {
        let info = RenameInfo::encode(leaf)?;
        let size = info.request_size();
        self.issue(info, size, true, before_call)
    }

    // Only the independent diagnostic matrix uses a null root. Never retry
    // a failed handle-relative request with a different destination mode.
    fn issue(
        &self,
        mut info: RenameInfo,
        size: u32,
        use_root: bool,
        before_call: impl FnOnce(),
    ) -> io::Result<()> {
        let offset = offset_of!(RenameInfo, name);
        let bytes = info.name_bytes as usize;
        assert_eq!(info.replace_or_flags, 0);
        assert!(bytes > 0 && bytes <= MAX_NAME_UNITS * 2 && bytes & 1 == 0);
        assert_eq!(info.name[bytes / 2], 0);
        assert!((offset + bytes..=offset + info.name.len() * 2).contains(&(size as usize)));
        assert!(size as usize <= size_of::<RenameInfo>());
        let source = directory_key(&self.source.file)?;
        let root = directory_key(&self.root.file)?;
        distinct_same_volume(source, root)?;
        if source != self.source.key || root != self.root.key {
            return Err(Error::other("handle identity changed"));
        }
        before_call();
        info.root = if use_root {
            self.root.file.as_raw_handle()
        } else {
            null_mut()
        };
        // SAFETY: both Files remain owned by &self through the synchronous
        // call. The raw root never escapes this stack frame. The aligned
        // repr(C) record contains the full initialized, terminated UTF-16
        // tail. Even the counted-only control has a physical trailing NUL.
        // The checked size never reads tail padding. No ownership transfer.
        if unsafe {
            SetFileInformationByHandle(
                self.source.file.as_raw_handle(),
                FILE_RENAME_INFO,
                (&info as *const RenameInfo).cast(),
                size,
            )
        } == 0
        {
            return Err(Error::last_os_error());
        }
        Ok(())
    }
}

mod native;
mod tests;
