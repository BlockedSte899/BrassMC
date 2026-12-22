//! Native metadata only. No ConnectNamedPipe wait, runtime, reads or writes.
use super::*;
use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{
        GetHandleInformation, LocalFree, ERROR_ACCESS_DENIED, ERROR_SUCCESS, HANDLE,
        HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
    },
    Security::{
        Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT},
        Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG},
        GetLengthSid, GetSecurityDescriptorLength, GetTokenInformation, IsValidSecurityDescriptor,
        IsValidSid, TokenUser, DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    },
    Storage::FileSystem::{
        CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_READ_ATTRIBUTES,
        OPEN_EXISTING, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
    },
    System::{
        Memory::LocalSize,
        Pipes::{CreateNamedPipeW, PIPE_REJECT_REMOTE_CLIENTS},
        Threading::{GetCurrentProcess, OpenProcessToken},
    },
};

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid process user")
}

fn process_user() -> io::Result<User> {
    let mut raw = null_mut();
    // SAFETY: current process pseudo-handle, writable token out parameter.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if raw.is_null() || raw == INVALID_HANDLE_VALUE {
        return Err(invalid());
    }
    // SAFETY: unique successful OpenProcessToken result, closed once on drop.
    let token = unsafe { OwnedHandle::from_raw_handle(raw) };

    #[repr(C)]
    struct Buffer {
        info: TOKEN_USER,
        sid: [u8; SECURITY_MAX_SID_SIZE as usize],
    }
    let mut buffer = Buffer {
        info: TOKEN_USER::default(),
        sid: [0; SECURITY_MAX_SID_SIZE as usize],
    };
    let mut used = 0;
    // SAFETY: aligned, initialized fixed storage; a short buffer is an error.
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            std::ptr::from_mut(&mut buffer).cast(),
            size_of::<Buffer>() as u32,
            &mut used,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let sid = buffer.sid.as_mut_ptr().cast();
    // Never dereference the embedded pointer. Only accept an in-buffer SID
    // immediately after TOKEN_USER, with exactly its reported number of bytes.
    if buffer.info.User.Sid != sid {
        return Err(invalid());
    }
    let len = (used as usize)
        .checked_sub(offset_of!(Buffer, sid))
        .ok_or_else(invalid)?;
    let user = buffer
        .sid
        .get(..len)
        .and_then(User::parse)
        .ok_or_else(invalid)?;
    // SAFETY: the aligned in-buffer SID header and all subauthorities fit.
    if unsafe { IsValidSid(sid) == 0 || GetLengthSid(sid) as usize != len } {
        return Err(invalid());
    }
    Ok(user)
}

struct LocalDescriptor(PSECURITY_DESCRIPTOR);

impl Drop for LocalDescriptor {
    fn drop(&mut self) {
        // SAFETY: sole owner of the successful GetSecurityInfo allocation.
        unsafe { LocalFree(self.0) };
    }
}

// Only FixtureName::open returns a client. CreateNamedPipeW's dwOpenMode
// is not CreateFileW's desired-access mask; don't infer server READ_CONTROL.
struct Client(OwnedHandle);

fn check_descriptor(client: &Client, user: &User) -> io::Result<()> {
    let mut raw = null_mut();
    // SAFETY: borrow the actual open endpoint. Request only the owning
    // allocation; no interior pointer can outlive it or be freed separately.
    let error = unsafe {
        GetSecurityInfo(
            client.0.as_raw_handle(),
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            &mut raw,
        )
    };
    if error != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(error as i32));
    }
    let reject = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "unexpected pipe security descriptor",
        )
    };
    if raw.is_null() {
        return Err(reject());
    }
    let sd = LocalDescriptor(raw);
    // SAFETY: only a successful OS descriptor is passed to these SDK routines,
    // never arbitrary test bytes. Trust Windows for native structural validity,
    // not for authorization. LocalSize alone may include uninitialized slack.
    let allocated = unsafe { LocalSize(sd.0) };
    if allocated < HEADER || unsafe { IsValidSecurityDescriptor(sd.0) } == 0 {
        return Err(reject());
    }
    let len = unsafe { GetSecurityDescriptorLength(sd.0) } as usize;
    if len > allocated || len > CAPACITY {
        return Err(reject());
    }
    let matches = matches_descriptor(user, len, |start, size| {
        assert!(start <= len && size <= len - start);
        // SAFETY: sd is live, range checked. The matcher checks the whole
        // relative header, then each parent header before reading children.
        // It never exposes ACL free space, allocation slack or native pointers.
        unsafe { std::slice::from_raw_parts(sd.0.cast::<u8>().add(start), size) }
    });
    if !matches {
        return Err(reject());
    }
    Ok(())
}

// Cannot supply an arbitrary address (including an application or remote pipe).
struct FixtureName(Vec<u16>);

impl FixtureName {
    fn fresh() -> Self {
        let mut bytes = [0; 16];
        // SAFETY: writable 16-byte buffer; system RNG requires no provider.
        let status = unsafe {
            BCryptGenRandom(
                null_mut(),
                bytes.as_mut_ptr(),
                bytes.len() as u32,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        assert_eq!(status, 0);
        let name = format!(
            r"\\.\pipe\BrassMC.test-only.{:032x}",
            u128::from_le_bytes(bytes)
        );
        Self(name.encode_utf16().chain([0]).collect())
    }

    fn create(&self, user: &User, rights: u32, first: bool) -> io::Result<OwnedHandle> {
        let mut sd = Descriptor::new(user, rights, true);
        let attrs = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0.as_mut_ptr().cast(),
            bInheritHandle: 0,
        };
        let mut mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
        if first {
            mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
        }
        // SAFETY: terminated local name, aligned relative descriptor and
        // attributes live through creation. Leave a slot so denial of a second
        // instance cannot be explained by a one-instance capacity limit.
        let raw = unsafe {
            CreateNamedPipeW(
                self.0.as_ptr(),
                mode,
                PIPE_REJECT_REMOTE_CLIENTS,
                2,
                4096,
                4096,
                0,
                &attrs,
            )
        };
        // SAFETY: new CreateNamedPipeW result, no outstanding IO.
        unsafe { own_pipe(raw) }
    }

    fn open(&self, access: u32) -> io::Result<Client> {
        // SAFETY: terminated local name; no inheritance, no template. Do not
        // substitute GENERIC_WRITE (includes FILE_CREATE_PIPE_INSTANCE).
        let raw = unsafe {
            CreateFileW(
                self.0.as_ptr(),
                access,
                0,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_IDENTIFICATION | SECURITY_SQOS_PRESENT,
                null_mut(),
            )
        };
        // SAFETY: new CreateFileW result, no outstanding IO.
        unsafe { own_pipe(raw) }.map(Client)
    }
}

// SAFETY: caller transfers the fresh result of CreateFileW/CreateNamedPipeW.
unsafe fn own_pipe(raw: HANDLE) -> io::Result<OwnedHandle> {
    if raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    assert!(!raw.is_null(), "unexpected NULL pipe handle");
    // SAFETY: checked success sentinel, unique ownership as required above.
    let pipe = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut flags = 0;
    // SAFETY: handle remains live, output is writable.
    // A post-creation failure must never count as a denied second creation.
    let ok = unsafe { GetHandleInformation(pipe.as_raw_handle(), &mut flags) };
    assert_ne!(
        ok,
        0,
        "GetHandleInformation: {}",
        io::Error::last_os_error()
    );
    assert_eq!(flags & HANDLE_FLAG_INHERIT, 0);
    Ok(pipe)
}

#[test]
fn exact_rights_query_on_open_client() -> io::Result<()> {
    let user = process_user()?;
    let name = FixtureName::fresh();
    let _server = name.create(&user, CLIENT, true)?;
    let client = name.open(CLIENT)?;
    check_descriptor(&client, &user)
}

#[test]
fn no_read_control_means_no_descriptor() -> io::Result<()> {
    let user = process_user()?;
    let name = FixtureName::fresh();
    let _server = name.create(&user, CLIENT, true)?;
    let client = name.open(CLIENT & !READ_CONTROL)?;
    let error = check_descriptor(&client, &user).unwrap_err();
    assert_eq!(error.raw_os_error(), Some(ERROR_ACCESS_DENIED as i32));
    Ok(())
}

#[test]
fn extra_grant_to_same_user_is_rejected_on_open_client() -> io::Result<()> {
    let user = process_user()?;
    let name = FixtureName::fresh();
    let _server = name.create(&user, CLIENT | FILE_READ_ATTRIBUTES, true)?;
    let client = name.open(CLIENT)?;
    let error = check_descriptor(&client, &user).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    Ok(())
}

#[test]
fn second_creation_denied_under_unchanged_fixture_dacl() -> io::Result<()> {
    let user = process_user()?;
    let name = FixtureName::fresh();
    let _server = name.create(&user, CLIENT, true)?;
    let client = name.open(CLIENT)?;
    check_descriptor(&client, &user)?;
    // No owner DACL edits in this case. Two matching snapshots cannot
    // establish continuous exclusivity or authenticate a same-user process.
    for first in [true, false] {
        let error = name.create(&user, CLIENT, first).unwrap_err();
        assert_eq!(
            error.raw_os_error(),
            Some(ERROR_ACCESS_DENIED as i32),
            "first={first}: {error}"
        );
    }
    check_descriptor(&client, &user)
}
