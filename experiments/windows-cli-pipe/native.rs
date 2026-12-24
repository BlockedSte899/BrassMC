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
        CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, OPEN_EXISTING,
        PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
    },
    System::{
        Memory::LocalSize,
        Pipes::{CreateNamedPipeW, PIPE_REJECT_REMOTE_CLIENTS},
        Threading::{GetCurrentProcess, OpenProcessToken},
    },
};

// Separate negative experiment. No changes to the ordinary client's access
// ceiling, the creation allowlist, or the candidate descriptor matcher.
mod owner;

// libtest prints Debug on failure. Only static stages and numeric codes go
// here, never names, handles, descriptor bytes, token data or OS messages.
#[derive(Debug, PartialEq, Eq)]
enum Failure {
    Win32 { stage: &'static str, code: u32 },
    NtStatus { stage: &'static str, code: i32 },
    Invalid(&'static str),
    Descriptor(Mismatch),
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

// Only CreateFileW endpoints (including the isolated owner control).
// CreateNamedPipeW's dwOpenMode is not the client's desired-access mask;
// don't infer server READ_CONTROL.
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
    verify_descriptor(user, len, |start, size| {
        assert!(start <= len && size <= len - start);
        // SAFETY: sd is live, range checked. The matcher checks the whole
        // relative header, then each parent header before reading children.
        // It never exposes ACL free space, allocation slack or native pointers.
        unsafe { std::slice::from_raw_parts(sd.0.cast::<u8>().add(start), size) }
    })
    .map_err(Failure::Descriptor)
}

// Cannot supply an arbitrary address (including an application or remote pipe).
struct FixtureName(Vec<u16>);

const OPEN_EXTRAS: u32 = SYNCHRONIZE | FILE_READ_ATTRIBUTES;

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
        // Only the negative read-EA fixture may exceed the candidate.
        if rights & !GRANT != 0 && rights != EXCESS {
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
        if access & !GRANT != 0 {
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
    for rights in [CLIENT, GRANT] {
        check_source(&user, rights)?;
    }
    Ok(())
}

fn check_source(user: &User, rights: u32) -> Probe<()> {
    let mut source = Descriptor::new(user, rights, true);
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

// The individual open controls stay independent of GetSecurityInfo.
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

const OPEN_DENIED: Failure = Failure::Win32 {
    stage: "CreateFileW",
    code: ERROR_ACCESS_DENIED,
};
const QUERY_DENIED: Failure = Failure::Win32 {
    stage: "GetSecurityInfo(client)",
    code: ERROR_ACCESS_DENIED,
};
const EXTRA_REJECTED: Failure = Failure::Descriptor(Mismatch::Mask(EXCESS));

fn query_fixture(grant: u32, request: u32) -> Probe<()> {
    let user = process_user()?;
    let name = FixtureName::fresh()?;
    let _server = name.create(&user, grant, true)?;
    let client = name.open(request)?;
    check_descriptor(&client, &user)
}

#[derive(Clone, Copy, Debug)]
enum Expect {
    ObservedOpenDenial,
    Exact,
    QueryDenial,
    ExtraRejected,
}

type Mask = (&'static str, u32);
const B: Mask = ("B", CLIENT);
const BOTH: Mask = ("B+S+A", GRANT);

fn report_matrix(label: &str, cells: &[(Mask, Mask, Expect)]) {
    let mut failures = 0;
    for &((grant, granted), (request, requested), expected) in cells {
        // Always query a successful open, including an unexpected one. No
        // fresh lookup, retry, early exit or accepting a denial at another API.
        let outcome = query_fixture(granted, requested);
        let required = match expected {
            Expect::ObservedOpenDenial => Err(OPEN_DENIED),
            Expect::Exact => Ok(()),
            Expect::QueryDenial => Err(QUERY_DENIED),
            Expect::ExtraRejected => Err(EXTRA_REJECTED),
        };
        let met = outcome == required;
        if !met {
            failures += 1;
        }
        // A mask is printable only after *all* other fields matched. Never
        // print SID bytes, names, handles or other raw descriptor contents.
        let detail = match outcome {
            Ok(()) => format!("result=EXACT stage=verified domain=probe code=0 control={CONTROL:#06x} mask={GRANT:#010x}"),
            Err(Failure::Win32 { stage, code }) => format!("result=ERROR stage={stage} domain=win32 code={code}"),
            Err(Failure::NtStatus { stage, code }) => format!("result=ERROR stage={stage} domain=ntstatus code={code}"),
            Err(Failure::Invalid(stage)) => format!("result=ERROR stage={stage:?} domain=probe code=1"),
            Err(Failure::Descriptor(Mismatch::Mask(mask))) => format!("result=REJECT stage=Mask domain=probe code=2 control={CONTROL:#06x} mask={mask:#010x}"),
            Err(Failure::Descriptor(reason)) => format!("result=REJECT stage={reason:?} domain=probe code=2"),
        };
        println!(
            "{label} grant={grant} request={request} expected={expected:?} met={met} {detail}"
        );
    }
    assert_eq!(failures, 0, "{label}: unexpected observations");
}

#[test]
fn open_matrix_reports_all_nine_cells() {
    use Expect::{Exact, ObservedOpenDenial};
    let s = ("B+S", CLIENT | SYNCHRONIZE);
    let a = ("B+A", CLIENT | FILE_READ_ATTRIBUTES);
    // The five denials are runner observations from 3093777, not Win32 laws.
    report_matrix(
        "OPEN_MATRIX",
        &[
            (B, B, ObservedOpenDenial),
            (s, B, ObservedOpenDenial),
            (s, s, ObservedOpenDenial),
            (a, B, ObservedOpenDenial),
            (a, a, ObservedOpenDenial),
            (BOTH, B, Exact),
            (BOTH, s, Exact),
            (BOTH, a, Exact),
            (BOTH, BOTH, Exact),
        ],
    );
}

#[test]
fn query_matrix_reports_five_controls() {
    use Expect::{Exact, ExtraRejected, QueryDenial};
    let data = ("B-RC", CLIENT & !READ_CONTROL);
    report_matrix(
        "QUERY_MATRIX",
        &[
            (BOTH, B, Exact),
            (BOTH, ("B-W", CLIENT & !FILE_WRITE_DATA), Exact),
            (BOTH, data, QueryDenial),
            (("B+S+A-RC", GRANT & !READ_CONTROL), data, QueryDenial),
            (("B+S+A+EA", EXCESS), B, ExtraRejected),
        ],
    );
}

#[test]
fn observed_denial_grant_sync_request_base() {
    assert_eq!(open_only(SYNCHRONIZE, 0), Err(OPEN_DENIED));
}

#[test]
fn observed_denial_grant_sync_request_sync() {
    assert_eq!(open_only(SYNCHRONIZE, SYNCHRONIZE), Err(OPEN_DENIED));
}

#[test]
fn observed_denial_grant_attributes_request_attributes() {
    assert_eq!(
        open_only(FILE_READ_ATTRIBUTES, FILE_READ_ATTRIBUTES),
        Err(OPEN_DENIED)
    );
}

#[test]
fn observed_reduced_requests_on_base_dacl() {
    // Preserve the two reduced-request open failures from 0b0ceee as
    // separate evidence from the candidate's post-open query checks.
    let read_only = query_fixture(CLIENT, CLIENT & !FILE_WRITE_DATA);
    let no_control = query_fixture(CLIENT, CLIENT & !READ_CONTROL);
    assert_eq!(
        (read_only, no_control),
        (Err(OPEN_DENIED), Err(OPEN_DENIED))
    );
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
    query_fixture(GRANT, FILE_READ_DATA | READ_CONTROL)
}

#[test]
fn exact_rights_query_on_open_client() -> Probe<()> {
    query_fixture(GRANT, CLIENT)
}

#[test]
fn no_read_control_means_no_descriptor() {
    assert_eq!(
        query_fixture(GRANT, CLIENT & !READ_CONTROL),
        Err(QUERY_DENIED)
    );
}

#[test]
fn no_read_control_in_either_mask_requires_query_denial() {
    assert_eq!(
        query_fixture(GRANT & !READ_CONTROL, CLIENT & !READ_CONTROL),
        Err(QUERY_DENIED)
    );
}

#[test]
fn extra_grant_to_same_user_is_rejected_on_open_client() {
    assert_eq!(query_fixture(EXCESS, CLIENT), Err(EXTRA_REJECTED));
}

#[test]
fn second_creation_denied_under_unchanged_fixture_dacl() -> Probe<()> {
    let user = process_user()?;
    let name = FixtureName::fresh()?;
    let _server = name.create(&user, GRANT, true)?;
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
            name.create(&user, GRANT, first).err(),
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
