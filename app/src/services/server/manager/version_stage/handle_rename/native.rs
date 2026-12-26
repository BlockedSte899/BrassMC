//! Windows test child only. A separate NT request, never a Win32 retry.
//! See docs/core-migration-feasibility.md for the Microsoft Learn contracts.
use super::*;
use std::{
    os::windows::io::{FromRawHandle, OwnedHandle, RawHandle},
    ptr::null,
};

const SUCCESS: i32 = 0;
const PENDING: i32 = 0x103;
const SYNCHRONIZE: u32 = 0x0010_0000;
const FILE_DIRECTORY_FILE: u32 = 1;
const FILE_SYNCHRONOUS_IO_NONALERT: u32 = 0x20;
const OBJ_DONT_REPARSE: u32 = 0x1000;
const FILE_RENAME_INFORMATION: i32 = 10;
const WAIT_OBJECT_0: u32 = 0;
const CANDIDATE_LEAF: &str = "candidate\0";

#[repr(C)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *const u16,
}

impl UnicodeString {
    // The caller keeps the backing slice alive and unchanged through NtOpenFile.
    fn from_terminated(units: &[u16]) -> Option<Self> {
        let name = units.strip_suffix(&[0])?;
        if name.is_empty() || name.contains(&0) {
            return None;
        }
        Some(Self {
            length: u16::try_from(std::mem::size_of_val(name)).ok()?,
            maximum_length: u16::try_from(std::mem::size_of_val(units)).ok()?,
            buffer: units.as_ptr(),
        })
    }
}

#[repr(C)]
struct ObjectAttributes {
    length: u32,
    root: RawHandle,
    name: *const UnicodeString,
    attributes: u32,
    security_descriptor: *const c_void,
    security_qos: *const c_void,
}

// IO_STATUS_BLOCK starts with a pointer-sized union. Only its NTSTATUS
// arm is read, and only after a signaled wait for a pending operation.
#[repr(C)]
struct IoStatusBlock {
    status: i32,
    #[cfg(target_pointer_width = "64")]
    reserved: u32,
    information: usize,
}

impl IoStatusBlock {
    fn new() -> Self {
        Self {
            status: PENDING,
            #[cfg(target_pointer_width = "64")]
            reserved: 0,
            information: 0,
        }
    }
}

// Cross-checked against windows 0.62.2 Wdk::Storage::FileSystem and
// Win32::System::{IO, Threading}. The Win32 class 3 is not used here.
#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtOpenFile(
        file: *mut RawHandle,
        access: u32,
        attributes: *const ObjectAttributes,
        iosb: *mut IoStatusBlock,
        sharing: u32,
        options: u32,
    ) -> i32;
    fn NtSetInformationFile(
        file: RawHandle,
        iosb: *mut IoStatusBlock,
        information: *const c_void,
        length: u32,
        class: i32,
    ) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn WaitForSingleObject(handle: RawHandle, milliseconds: u32) -> u32;
}

// The two callbacks in the real call below are only the non-alertable
// OS wait and a post-wait load. No Rust I/O, assertions or unwinding while
// pending. None means the child MUST NOT resume or release any storage.
fn completion(
    returned: i32,
    wait: impl FnOnce() -> u32,
    load: impl FnOnce() -> i32,
) -> Option<i32> {
    if returned != PENDING {
        return Some(returned);
    }
    if wait() != WAIT_OBJECT_0 {
        return None;
    }
    let status = load();
    (status != PENDING).then_some(status)
}

enum CandidateIo {
    Async,
    Sync,
}

// Use only a single simple name beneath the fixture's open staging parent.
// No DOS-to-NT path conversion, create disposition or inherited handle.
fn open_candidate(parent: &File, sharing: u32, mode: CandidateIo) -> Result<OwnedHandle, String> {
    let units: Vec<_> = CANDIDATE_LEAF.encode_utf16().collect();
    let name = UnicodeString::from_terminated(&units).ok_or("invalid NT source name buffer")?;
    let attributes = ObjectAttributes {
        length: size_of::<ObjectAttributes>() as u32,
        root: parent.as_raw_handle(),
        name: &name,
        attributes: OBJ_DONT_REPARSE,
        security_descriptor: null(),
        security_qos: null(),
    };
    let mut iosb = IoStatusBlock::new();
    let mut raw = null_mut();
    let options = match mode {
        CandidateIo::Async => FILE_DIRECTORY_FILE,
        CandidateIo::Sync => FILE_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT,
    };
    // SAFETY: the borrowed directory, counted UTF-16, all input records
    // and both distinct writable outputs remain live for NtOpenFile.
    // Both modes request SYNCHRONIZE. Only the private async source
    // may enter NativeRequest's file-object wait.
    let status = unsafe {
        NtOpenFile(
            &raw mut raw,
            SYNCHRONIZE | DELETE | READ_ATTRIBUTES,
            &attributes,
            &raw mut iosb,
            sharing,
            options,
        )
    };
    if status == PENDING {
        // No established handle to wait on. Never inspect an unconfirmed
        // output or unwind past the open buffers in this isolated child.
        std::process::abort();
    }
    if status != SUCCESS {
        return Err(format!("NtOpenFile: {status:#010x}"));
    }
    assert!(!raw.is_null() && raw as isize != -1);
    // SAFETY: sole ownership of a successful user-mode file handle.
    // OwnedHandle closes it once. Do not wrap an async handle in std::fs::File.
    Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
}

fn check_source(file: &OwnedHandle, expected: Key) -> Result<(), String> {
    const FILE_ATTRIBUTE_TAG_INFO: i32 = 9;
    const DIRECTORY: u32 = 0x10;
    const REPARSE: u32 = 0x400;
    let mut attrs = [0u32; 2];
    let mut key = Key::default();
    // SAFETY: Win32 queries complete before submitting the NT request.
    // Buffers are FILE_ATTRIBUTE_TAG_INFO (two DWORDs) and FILE_ID_INFO.
    for (class, buffer, bytes) in [
        (
            FILE_ATTRIBUTE_TAG_INFO,
            attrs.as_mut_ptr().cast::<c_void>(),
            size_of::<[u32; 2]>(),
        ),
        (
            FILE_ID_INFO,
            (&raw mut key).cast::<c_void>(),
            size_of::<Key>(),
        ),
    ] {
        if unsafe {
            GetFileInformationByHandleEx(file.as_raw_handle(), class, buffer, bytes as u32)
        } == 0
        {
            return Err(Error::last_os_error().to_string());
        }
    }
    if attrs[0] & (DIRECTORY | REPARSE) != DIRECTORY || key != expected {
        return Err("unverified NT source".into());
    }
    Ok(())
}

struct NativeRequest {
    source: OwnedHandle,
    original: Key,
    target: Pin,
}

impl NativeRequest {
    fn acquire(
        f: &super::tests::Fixture,
        source_share: u32,
        root_share: u32,
    ) -> Result<Self, String> {
        // Observation handles in the fixture keep the original IDs live.
        distinct_same_volume(f.original.key, f.target.key).map_err(|e| e.to_string())?;
        let parent =
            open(f.source.parent().unwrap(), TRAVERSE, SHARE_RW).map_err(|e| e.to_string())?;
        directory_key(&parent).map_err(|e| e.to_string())?;
        let source = open_candidate(&parent, source_share, CandidateIo::Async)?;
        check_source(&source, f.original.key)?;
        // FILE_RENAME_INFORMATION's sharing example: traverse + read
        // attributes. The target ACL must still permit creating the entry.
        let target = f
            .target
            .acquire(&f.root, TRAVERSE, root_share)
            .map_err(|e| e.to_string())?;
        Ok(Self {
            source,
            original: f.original.key,
            target,
        })
    }

    fn rename(&mut self, leaf: &str, before_call: impl FnOnce()) -> Result<(), i32> {
        let mut info = RenameInfo::encode(leaf).unwrap();
        info.root = self.target.file.as_raw_handle();
        let size = info.request_size();
        assert_eq!(info.replace_or_flags, 0);
        assert_eq!(
            size as usize,
            size_of::<SdkRenameInfo>() + info.name_bytes as usize
        );
        assert!(size as usize <= offset_of!(RenameInfo, name) + info.name.len() * 2);
        check_source(&self.source, self.original).unwrap();
        assert_eq!(directory_key(&self.target.file).unwrap(), self.target.key);
        before_call();

        let handle = self.source.as_raw_handle();
        let mut iosb = IoStatusBlock::new();
        let block = &raw mut iosb;
        // SAFETY: the class-10 record and IOSB have the SDK ABI; both
        // remain at stable addresses until completion. Exclusive borrow,
        // no duplicates, no other outstanding operation on this file object.
        // Keep the input, source and root alive even after STATUS_PENDING.
        let returned = unsafe {
            NtSetInformationFile(
                handle,
                block,
                (&raw const info).cast(),
                size,
                FILE_RENAME_INFORMATION,
            )
        };
        let status = match completion(
            returned,
            // SAFETY: only after PENDING, on this private asynchronous
            // SYNCHRONIZE handle. No other I/O can signal it during the wait.
            || unsafe { WaitForSingleObject(handle, 30_000) },
            // SAFETY: only after WAIT_OBJECT_0. Never poll a pending IOSB.
            || unsafe { (&raw const (*block).status).read_volatile() },
        ) {
            Some(status) => status,
            // Timeout, failed/unexpected wait or still-pending status:
            // fail the disposable test process without unwinding, closing
            // handles or freeing possibly borrowed I/O storage.
            None => std::process::abort(),
        };
        eprintln!("NT_RENAME returned={returned:#010x} final={status:#010x}");
        check_source(&self.source, self.original).unwrap();
        assert_eq!(directory_key(&self.target.file).unwrap(), self.target.key);
        if status == SUCCESS {
            Ok(())
        } else {
            Err(status)
        }
    }
}

mod comparison;
mod tests;
