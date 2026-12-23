//! Native metadata only. No ConnectNamedPipe wait, runtime, reads or writes.
use super::*;
use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{
        GetHandleInformation, GetLastError, LocalFree, ERROR_ACCESS_DENIED, ERROR_SUCCESS, HANDLE,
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
        SYNCHRONIZE,
    },
    System::{
        Memory::LocalSize,
        Pipes::{CreateNamedPipeW, PIPE_REJECT_REMOTE_CLIENTS},
        Threading::{GetCurrentProcess, OpenProcessToken},
    },
};

// libtest prints Debug on failure. Only static stages and numeric codes go
// here, never names, handles, descriptor bytes, token data or OS messages.
#[derive(Debug, PartialEq, Eq)]
enum Failure {
    Win32 { stage: &'static str, code: u32 },
    NtStatus { stage: &'static str, code: i32 },
    Invalid(&'static str),
    DescriptorMismatch,
}

type Probe<T> = Result<T, Failure>;

fn last_error(stage: &'static str) -> Failure {
    // SAFETY: read the calling thread's error immediately after a failed API,
    // before logging, closing a handle or calling another Win32 function.
    let code = unsafe { GetLastError() };
    Failure::Win32 { stage, code }
}

fn process_user() -> Probe<User> {
    let mut raw = null_mut();
    // SAFETY: current process pseudo-handle, writable token out parameter.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw) } == 0 {
        return Err(last_error("OpenProcessToken(TOKEN_QUERY)"));
    }
    if raw.is_null() || raw == INVALID_HANDLE_VALUE {
        return Err(Failure::Invalid("OpenProcessToken handle"));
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
        return Err(last_error("GetTokenInformation(TokenUser)"));
    }
    let sid = buffer.sid.as_mut_ptr().cast();
    // Never dereference the embedded pointer. Only accept an in-buffer SID
    // immediately after TOKEN_USER, with exactly its reported number of bytes.
    if buffer.info.User.Sid != sid {
        return Err(Failure::Invalid("TokenUser SID location"));
    }
    let len = (used as usize)
        .checked_sub(offset_of!(Buffer, sid))
        .ok_or(Failure::Invalid("TokenUser length"))?;
    let user = buffer
        .sid
        .get(..len)
        .and_then(User::parse)
        .ok_or(Failure::Invalid("TokenUser SID bounds/structure"))?;
    // SAFETY: the aligned in-buffer SID header and all subauthorities fit.
    if unsafe { IsValidSid(sid) } == 0 {
        return Err(Failure::Invalid("IsValidSid"));
    }
    // SAFETY: valid in-buffer SID, still live.
    if unsafe { GetLengthSid(sid) } as usize != len {
        return Err(Failure::Invalid("GetLengthSid"));
    }
    Ok(user)
}

struct LocalDescriptor(PSECURITY_DESCRIPTOR);

impl Drop for LocalDescriptor {
    fn drop(&mut self) {
        // SAFETY: sole owner of the successful GetSecurityInfo allocation.
        if !unsafe { LocalFree(self.0) }.is_null() {
            let error = last_error("LocalFree(GetSecurityInfo)");
            if std::thread::panicking() {
                eprintln!("{error:?}");
            } else {
                panic!("{error:?}");
            }
        }
    }
}

// Only FixtureName::open returns a client. CreateNamedPipeW's dwOpenMode
// is not CreateFileW's desired-access mask; don't infer server READ_CONTROL.
struct Client(OwnedHandle);

fn check_descriptor(client: &Client, user: &User) -> Probe<()> {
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
        // GetSecurityInfo returns the code directly, not via GetLastError.
        return Err(Failure::Win32 {
            stage: "GetSecurityInfo(client)",
            code: error,
        });
    }
    if raw.is_null() {
        return Err(Failure::Invalid("GetSecurityInfo returned NULL"));
    }
    let sd = LocalDescriptor(raw);
    // SAFETY: only a successful OS descriptor is passed to these SDK routines,
    // never arbitrary test bytes. Trust Windows for native structural validity,
    // not for authorization. LocalSize alone may include uninitialized slack.
    let allocated = unsafe { LocalSize(sd.0) };
    if allocated == 0 {
        return Err(last_error("LocalSize(GetSecurityInfo)"));
    }
    if allocated < HEADER {
        return Err(Failure::Invalid("LocalSize below descriptor header"));
    }
    if unsafe { IsValidSecurityDescriptor(sd.0) } == 0 {
        return Err(Failure::Invalid("IsValidSecurityDescriptor(client)"));
    }
    let len = unsafe { GetSecurityDescriptorLength(sd.0) } as usize;
    if len < HEADER || len > allocated || len > CAPACITY {
        return Err(Failure::Invalid(
            "GetSecurityDescriptorLength(client) bounds",
        ));
    }
    let matches = matches_descriptor(user, len, |start, size| {
        assert!(start <= len && size <= len - start);
        // SAFETY: sd is live, range checked. The matcher checks the whole
        // relative header, then each parent header before reading children.
        // It never exposes ACL free space, allocation slack or native pointers.
        unsafe { std::slice::from_raw_parts(sd.0.cast::<u8>().add(start), size) }
    });
    if !matches {
        return Err(Failure::DescriptorMismatch);
    }
    Ok(())
}

// Cannot supply an arbitrary address (including an application or remote pipe).
struct FixtureName(Vec<u16>);

// Upper bound for the *test inputs*, not a new authorization mask. In
// particular, neither an ACE nor an open may include create-instance rights.
const OPEN_EXTRAS: u32 = SYNCHRONIZE | FILE_READ_ATTRIBUTES;
const _: () = assert!(CLIENT == 0x0002_0003 && OPEN_EXTRAS == 0x0010_0080);

impl FixtureName {
    fn fresh() -> Probe<Self> {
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
        if status != 0 {
            return Err(Failure::NtStatus {
                stage: "BCryptGenRandom",
                code: status,
            });
        }
        let name = format!(
            r"\\.\pipe\BrassMC.test-only.{:032x}",
            u128::from_le_bytes(bytes)
        );
        Ok(Self(name.encode_utf16().chain([0]).collect()))
    }

    fn create(&self, user: &User, rights: u32, first: bool) -> Probe<OwnedHandle> {
        if rights & !(CLIENT | OPEN_EXTRAS) != 0 {
            return Err(Failure::Invalid("grant mask"));
        }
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
        unsafe { own_pipe(raw, "CreateNamedPipeW", "GetHandleInformation(server)") }
    }

    fn open(&self, access: u32) -> Probe<Client> {
        if access & !(CLIENT | OPEN_EXTRAS) != 0 {
            return Err(Failure::Invalid("request mask"));
        }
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
        unsafe { own_pipe(raw, "CreateFileW", "GetHandleInformation(client)") }.map(Client)
    }
}

// SAFETY: caller transfers the fresh result of CreateFileW/CreateNamedPipeW.
unsafe fn own_pipe(raw: HANDLE, open: &'static str, inspect: &'static str) -> Probe<OwnedHandle> {
    if raw == INVALID_HANDLE_VALUE {
        return Err(last_error(open));
    }
    if raw.is_null() {
        return Err(Failure::Invalid(open));
    }
    // SAFETY: checked success sentinel, unique ownership as required above.
    let pipe = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut flags = 0;
    // SAFETY: handle remains live, output is writable.
    // A post-creation failure must never count as a denied second creation.
    let ok = unsafe { GetHandleInformation(pipe.as_raw_handle(), &mut flags) };
    if ok == 0 {
        return Err(last_error(inspect));
    }
    if flags & HANDLE_FLAG_INHERIT != 0 {
        return Err(Failure::Invalid(inspect));
    }
    Ok(pipe)
}

// Independent controls, not retries or alternate success paths. Each has its
// own token query and (where applicable) its own fresh, first-instance pipe.
#[test]
fn token_and_source_descriptor_without_pipe() -> Probe<()> {
    let user = process_user()?;
    let mut source = Descriptor::new(&user, CLIENT, true);
    let raw = source.0.as_mut_ptr().cast();
    // SAFETY: aligned local encoding with checked SID size and fixed offsets,
    // identical to the input to CreateNamedPipeW, never a mutated test vector.
    if unsafe { IsValidSecurityDescriptor(raw) } == 0 {
        return Err(Failure::Invalid("IsValidSecurityDescriptor(source)"));
    }
    // SAFETY: valid descriptor remains live and unmodified.
    let len = unsafe { GetSecurityDescriptorLength(raw) } as usize;
    if len != HEADER + ACL_HEADER + ALLOW_HEADER + 2 * user.0.len() {
        return Err(Failure::Invalid("GetSecurityDescriptorLength(source)"));
    }
    Ok(())
}

#[test]
fn first_instance_creation_without_client() -> Probe<()> {
    let user = process_user()?;
    let name = FixtureName::fresh()?;
    let _server = name.create(&user, CLIENT, true)?;
    Ok(())
}

// Isolate CreateFileW from descriptor queries. For each of two optional bits:
// absent, granted only, or granted and requested. The original exact-rights
// and extra-grant tests already exercise two of the nine combinations.
// No retry, no returned capability, no IO, no change to matches_descriptor.
fn open_only(grant_extra: u32, request_extra: u32) -> Probe<()> {
    if grant_extra & !OPEN_EXTRAS != 0 || request_extra & !grant_extra != 0 {
        return Err(Failure::Invalid("open control masks"));
    }
    let user = process_user()?;
    let name = FixtureName::fresh()?;
    let _server = name.create(&user, CLIENT | grant_extra, true)?;
    let _client = name.open(CLIENT | request_extra)?;
    Ok(())
}

#[test]
fn open_matrix_reports_all_nine_cells() {
    // Each pair is (ACE, desired access), both relative to CLIENT. No
    // discovery, conditional retry or shared handles between observations.
    let b = ("B", 0);
    let s = ("B+S", SYNCHRONIZE);
    let a = ("B+A", FILE_READ_ATTRIBUTES);
    let both = ("B+S+A", OPEN_EXTRAS);
    let cells = [
        (b, b),
        (s, b),
        (s, s),
        (a, b),
        (a, a),
        (both, b),
        (both, s),
        (both, a),
        (both, both),
    ];
    let mut failures = 0;
    for ((grant, granted), (request, requested)) in cells {
        let outcome = open_only(granted, requested);
        let result = if outcome.is_ok() {
            "OK"
        } else {
            failures += 1;
            "FAIL"
        };
        let (stage, domain, code) = match outcome {
            Ok(()) => ("open_checked", "probe", 0),
            Err(Failure::Win32 { stage, code }) => (stage, "win32", i64::from(code)),
            Err(Failure::NtStatus { stage, code }) => (stage, "ntstatus", i64::from(code)),
            Err(Failure::Invalid(stage)) => (stage, "probe", 1),
            Err(Failure::DescriptorMismatch) => ("descriptor_mismatch", "probe", 2),
        };
        println!(
            "OPEN_MATRIX grant={grant} request={request} result={result} stage={stage:?} domain={domain} code={code}"
        );
    }
    assert_eq!(
        failures, 0,
        "open-only failures across nine independent cells"
    );
}

#[test]
fn open_grant_sync_request_base() -> Probe<()> {
    open_only(SYNCHRONIZE, 0)
}

#[test]
fn open_grant_sync_request_sync() -> Probe<()> {
    open_only(SYNCHRONIZE, SYNCHRONIZE)
}

#[test]
fn open_grant_attributes_request_attributes() -> Probe<()> {
    open_only(FILE_READ_ATTRIBUTES, FILE_READ_ATTRIBUTES)
}

#[test]
fn open_grant_both_request_base() -> Probe<()> {
    open_only(OPEN_EXTRAS, 0)
}

#[test]
fn open_grant_both_request_sync() -> Probe<()> {
    open_only(OPEN_EXTRAS, SYNCHRONIZE)
}

#[test]
fn open_grant_both_request_attributes() -> Probe<()> {
    open_only(OPEN_EXTRAS, FILE_READ_ATTRIBUTES)
}

#[test]
fn open_grant_both_request_both() -> Probe<()> {
    open_only(OPEN_EXTRAS, OPEN_EXTRAS)
}

#[test]
fn read_only_client_query_on_exact_dacl() -> Probe<()> {
    let user = process_user()?;
    let name = FixtureName::fresh()?;
    let _server = name.create(&user, CLIENT, true)?;
    // Only the client's requested data access differs from the positive test.
    let client = name.open(FILE_READ_DATA | READ_CONTROL)?;
    check_descriptor(&client, &user)
}

#[test]
fn exact_rights_query_on_open_client() -> Probe<()> {
    let user = process_user()?;
    let name = FixtureName::fresh()?;
    let _server = name.create(&user, CLIENT, true)?;
    let client = name.open(CLIENT)?;
    check_descriptor(&client, &user)
}

#[test]
fn no_read_control_means_no_descriptor() -> Probe<()> {
    let user = process_user()?;
    let name = FixtureName::fresh()?;
    let _server = name.create(&user, CLIENT, true)?;
    let client = name.open(CLIENT & !READ_CONTROL)?;
    assert_eq!(
        check_descriptor(&client, &user),
        Err(Failure::Win32 {
            stage: "GetSecurityInfo(client)",
            code: ERROR_ACCESS_DENIED,
        })
    );
    Ok(())
}

#[test]
fn extra_grant_to_same_user_is_rejected_on_open_client() -> Probe<()> {
    let user = process_user()?;
    let name = FixtureName::fresh()?;
    let _server = name.create(&user, CLIENT | FILE_READ_ATTRIBUTES, true)?;
    let client = name.open(CLIENT)?;
    // A query, allocation or validation failure is not a matcher rejection.
    assert_eq!(
        check_descriptor(&client, &user),
        Err(Failure::DescriptorMismatch)
    );
    Ok(())
}

#[test]
fn second_creation_denied_under_unchanged_fixture_dacl() -> Probe<()> {
    let user = process_user()?;
    let name = FixtureName::fresh()?;
    let _server = name.create(&user, CLIENT, true)?;
    let client = name.open(CLIENT)?;
    assert_eq!(
        check_descriptor(&client, &user),
        Ok(()),
        "before second creation"
    );
    // No owner DACL edits in this case. Two matching snapshots cannot
    // establish continuous exclusivity or authenticate a same-user process.
    for first in [true, false] {
        assert_eq!(
            name.create(&user, CLIENT, first).err(),
            Some(Failure::Win32 {
                stage: "CreateNamedPipeW",
                code: ERROR_ACCESS_DENIED
            }),
            "second creation, first={first}"
        );
    }
    assert_eq!(
        check_descriptor(&client, &user),
        Ok(()),
        "after second creation"
    );
    Ok(())
}
