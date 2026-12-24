//! Owner diagnostics, not an alternate client or an accepted policy.
//! One disposable name per cell, one process token, no impersonation or data IO.
use super::*;
use windows_sys::Win32::{
    Security::{Authorization::SetSecurityInfo, IsValidAcl, PROTECTED_DACL_SECURITY_INFORMATION},
    Storage::FileSystem::{
        FILE_CREATE_PIPE_INSTANCE, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_WRITE_ATTRIBUTES,
        FILE_WRITE_EA, WRITE_DAC,
    },
    System::{
        Pipes::{
            GetNamedPipeClientProcessId, GetNamedPipeHandleStateW, GetNamedPipeServerProcessId,
        },
        Threading::GetCurrentProcessId,
    },
};

// No ACE grants WRITE_DAC. Only the fixture's owner client asks for it.
const OWNER_REQUEST: u32 = CLIENT | WRITE_DAC;
const I: u32 = GRANT | FILE_CREATE_PIPE_INSTANCE;
// Set differences in the pinned constants, NOT a claim about the access
// requested internally by CreateNamedPipeW. SYNCHRONIZE is already in I.
const WA: u32 = FILE_WRITE_ATTRIBUTES;
const RE: u32 = FILE_READ_EA;
const WE: u32 = FILE_WRITE_EA;
const CELLS: [(&str, u32); 6] = [
    ("I", I),
    ("I+WA", I | WA),
    ("I+RE", I | RE),
    ("I+WE", I | WE),
    ("I+WA+RE", I | WA | RE),
    ("I+RE+WE", I | RE | WE),
];
const _: () = {
    assert!(OWNER_REQUEST == 0x0006_0003 && I == 0x0012_0087);
    assert!(FILE_GENERIC_READ & !I == RE);
    assert!(FILE_GENERIC_WRITE & !I == (WA | WE));
    let mut i = 0;
    while i < CELLS.len() {
        let mask = CELLS[i].1;
        assert!(mask & I == I && mask & !(I | WA | RE | WE) == 0);
        // Do not synthesize the entire expanded write set under another name.
        assert!(mask & FILE_GENERIC_WRITE != FILE_GENERIC_WRITE);
        i += 1;
    }
};

fn step<T>(phase: &'static str, result: Probe<T>) -> Probe<T> {
    match &result {
        Ok(_) => println!("OWNER_PROBE phase={phase} result=OK"),
        Err(error) => println!("OWNER_PROBE phase={phase} result=FAIL error={error:?}"),
    }
    result
}

// PID comparisons are a local fixture sanity check, NOT peer authentication.
// Do not print PIDs, follow them to process handles, or look up other tokens.
fn check_pair(server: &OwnedHandle, client: &Client) -> Probe<()> {
    let mut server_pid = 0;
    let mut client_pid = 0;
    // SAFETY: live endpoints and writable DWORDs. These calls borrow handles.
    unsafe {
        if GetNamedPipeServerProcessId(client.0.as_raw_handle(), &mut server_pid) == 0 {
            return Err(last_error("GetNamedPipeServerProcessId"));
        }
        if GetNamedPipeClientProcessId(server.as_raw_handle(), &mut client_pid) == 0 {
            return Err(last_error("GetNamedPipeClientProcessId"));
        }
        let current = GetCurrentProcessId();
        if current == 0 || server_pid != current || client_pid != current {
            return Err(Failure::Invalid("not a self-connected fixture"));
        }
    }
    Ok(())
}

fn instances(anchor: &OwnedHandle, expected: u32) -> Probe<()> {
    let mut count = 0;
    // SAFETY: retained server handle, one writable DWORD; no username buffer
    // or other optional outputs. Do not infer the count from the configured cap.
    let ok = unsafe {
        GetNamedPipeHandleStateW(
            anchor.as_raw_handle(),
            null_mut(),
            &mut count,
            null_mut(),
            null_mut(),
            null_mut(),
            0,
        )
    };
    if ok == 0 {
        return Err(last_error("GetNamedPipeHandleStateW(anchor)"));
    }
    if count != expected {
        return Err(Failure::Invalid("unexpected instance count"));
    }
    Ok(())
}

struct Fixture {
    client: Client,
    anchor: OwnedHandle,
    name: FixtureName,
    user: User,
}

impl Fixture {
    // No caller-supplied name, handle, SID, descriptor or access mask.
    fn fresh() -> Probe<Self> {
        let user = process_user()?;
        let name = FixtureName::fresh()?;
        let anchor = step("first_instance", name.create(&user, GRANT, true))?;
        // SAFETY: same local terminated name just created with FIRST_INSTANCE;
        // no template, inheritance, or fallback to a different access request.
        let raw = unsafe {
            CreateFileW(
                name.0.as_ptr(),
                OWNER_REQUEST,
                0,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_IDENTIFICATION | SECURITY_SQOS_PRESENT,
                null_mut(),
            )
        };
        // SAFETY: unique fresh CreateFileW result; capture failure immediately.
        let client = Client(step("owner_open", unsafe {
            own_pipe(raw, "CreateFileW(owner)", "GetHandleInformation(owner)")
        })?);
        step("first_pair", check_pair(&anchor, &client))?;
        step("one_instance", instances(&anchor, 1))?;
        step("original_exact", check_descriptor(&client, &user))?;
        Ok(Self {
            client,
            anchor,
            name,
            user,
        })
    }

    fn baseline_denial(&self) -> Probe<()> {
        match self.name.create(&self.user, GRANT, false) {
            Err(Failure::Win32 {
                stage: "CreateNamedPipeW",
                code: ERROR_ACCESS_DENIED,
            }) => Ok(()),
            Err(other) => Err(other),
            Ok(_) => Err(Failure::Invalid("second instance before mutation")),
        }
    }

    fn require_changed(&self, client: &Client, temporary: u32) -> Probe<()> {
        // Require the exact cell mask, after every other field matched.
        match check_descriptor(client, &self.user) {
            Err(Failure::Descriptor(Mismatch::Mask(mask))) if mask == temporary => Ok(()),
            Ok(()) => Err(Failure::Invalid("temporary ACE not observed")),
            Err(other) => Err(other),
        }
    }
}

// Both layouts here are ACL-first: the ACL always starts at the fixed,
// DWORD-aligned end of the header. Never derive a pointer from an OS reply.
struct LocalAcl(Descriptor);

impl LocalAcl {
    fn checked(user: &User, mask: u32) -> Probe<Self> {
        let expected = if mask == GRANT {
            Ok(())
        } else if CELLS.iter().any(|&(_, allowed)| mask == allowed) {
            Err(Mismatch::Mask(mask))
        } else {
            return Err(Failure::Invalid("unlisted owner ACL"));
        };
        let descriptor = Descriptor::new(user, mask, false);
        let len = HEADER + ACL_HEADER + ALLOW_HEADER + 2 * user.0.len();
        let actual = verify_descriptor(user, len, |at, n| &descriptor.0[at..at + n]);
        if actual != expected || descriptor.0[16..20] != (HEADER as u32).to_le_bytes() {
            return Err(Failure::Invalid("local ACL mask or layout"));
        }
        let acl = Self(descriptor);
        // SAFETY: locally encoded, initialized ACL. The fixed layout, size,
        // trustee and exact mask were checked before calling the OS.
        if unsafe { IsValidAcl(acl.ptr()) } == 0 {
            return Err(Failure::Invalid("IsValidAcl(local)"));
        }
        Ok(acl)
    }

    fn ptr(&self) -> *const ACL {
        let Self(descriptor) = self;
        descriptor.0[HEADER..].as_ptr().cast()
    }
}

// Arm before the first call, including the case where it reports an error.
// The explicit path checks the restore result and readback; Drop covers
// unwind only. Never reacquire by name, retry, or install a NULL/default ACL.
struct Change<'a> {
    fixture: &'a Fixture,
    original: LocalAcl,
    temporary: LocalAcl,
    armed: bool,
}

impl<'a> Change<'a> {
    fn prepare(fixture: &'a Fixture, mask: u32) -> Probe<Self> {
        let original = LocalAcl::checked(&fixture.user, GRANT)?;
        let temporary = LocalAcl::checked(&fixture.user, mask)?;
        Ok(Self {
            fixture,
            original,
            temporary,
            armed: false,
        })
    }

    fn set(&self, acl: &LocalAcl) -> Probe<()> {
        // SAFETY: retained self-connected owner client and live, aligned,
        // non-null ACL including the single complete process-user SID. Only
        // DACL/protection are selected; no owner, group or SACL update.
        let code = unsafe {
            SetSecurityInfo(
                self.fixture.client.0.as_raw_handle(),
                SE_KERNEL_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                acl.ptr(),
                null(),
            )
        };
        if code != ERROR_SUCCESS {
            return Err(Failure::Win32 {
                stage: "SetSecurityInfo(owner)",
                code,
            });
        }
        Ok(())
    }

    fn apply(&mut self) -> Probe<()> {
        self.armed = true;
        self.set(&self.temporary)
    }

    fn restore(&mut self) -> Probe<()> {
        self.armed = false;
        self.set(&self.original)
    }
}

impl Drop for Change<'_> {
    fn drop(&mut self) {
        if self.armed {
            // Already unwinding: no formatting, allocation or second panic.
            let _ = self.restore();
        }
    }
}

enum Observation {
    Denied,
    Counterexample,
}

fn observe(mask: u32) -> Probe<Observation> {
    let fixture = Fixture::fresh()?;
    step("baseline_denied_5", fixture.baseline_denial())?;
    step(
        "before_exact",
        check_descriptor(&fixture.client, &fixture.user),
    )?;

    // Keep both pairs live through restoration even on a later failed check.
    // Declared before the guard so unwind also restores before closing them.
    let mut second = None;
    let mut observer = None;
    let mut change = step("prepare", Change::prepare(&fixture, mask))?;
    let experiment = (|| -> Probe<Observation> {
        step("set_temporary", change.apply())?;
        step(
            "owner_reject_temporary",
            fixture.require_changed(&fixture.client, mask),
        )?;
        // Same duplex mode, slot count and original creation descriptor in
        // both attempts. Only a direct denial at this call is an observation.
        let result = fixture.name.create(&fixture.user, GRANT, false);
        if let Err(Failure::Win32 {
            stage: "CreateNamedPipeW",
            code: ERROR_ACCESS_DENIED,
        }) = &result
        {
            step(
                "second_denied_5_one_instance",
                instances(&fixture.anchor, 1),
            )?;
            step(
                "owner_changed_after_denial",
                fixture.require_changed(&fixture.client, mask),
            )?;
            return Ok(Observation::Denied);
        }
        let server = second.insert(step("second_instance", result)?);
        step("two_instances", instances(&fixture.anchor, 2))?;
        let client = observer.insert(step("ordinary_open", fixture.name.open(CLIENT))?);
        step("second_pair", check_pair(server, client))?;
        step(
            "ordinary_reject_temporary",
            fixture.require_changed(client, mask),
        )?;
        step(
            "owner_changed_after_creation",
            fixture.require_changed(&fixture.client, mask),
        )?;
        Ok(Observation::Counterexample)
    })();

    // Do not propagate any experimental error until cleanup has run. Always
    // attempt original-handle readback, even on a failed restore.
    let restore = step("restore", change.restore());
    let readback = step(
        "owner_restored_exact",
        check_descriptor(&fixture.client, &fixture.user),
    );
    restore?;
    readback?;
    let observation = experiment?;
    step(
        "first_still_connected",
        check_pair(&fixture.anchor, &fixture.client),
    )?;
    if let Observation::Denied = observation {
        step("still_one_instance", instances(&fixture.anchor, 1))?;
        return Ok(Observation::Denied);
    }
    let (Some(server), Some(client)) = (&second, &observer) else {
        return Err(Failure::Invalid("missing second pair"));
    };
    step(
        "ordinary_restored_exact",
        check_descriptor(client, &fixture.user),
    )?;
    step("second_still_connected", check_pair(server, client))?;
    step("still_two_instances", instances(&fixture.anchor, 2))?;
    Ok(Observation::Counterexample)
}

#[test]
fn owner_duplex_creation_matrix() {
    let mut failures = 0;
    for (cell, mask) in CELLS {
        println!("OWNER_PROBE begin={cell} mask={mask:#010x}");
        // observe() owns and drops the entire fixture before the next cell.
        let outcome = match observe(mask) {
            Ok(Observation::Denied) => {
                "DENIED stage=CreateNamedPipeW code=5 restored=exact live_instances=1"
            }
            Ok(Observation::Counterexample) => {
                // Report a changed reference result, but don't silently
                // rewrite the ab1db5b observation on a different runner.
                if mask == I {
                    failures += 1;
                }
                "COUNTEREXAMPLE restored=exact live_instances=2"
            }
            Err(error) => {
                println!("OWNER_PROBE cell={cell} error={error:?}");
                failures += 1;
                "ERROR"
            }
        };
        println!("OWNER_MATRIX cell={cell} mask={mask:#010x} outcome={outcome}");
    }
    assert_eq!(
        failures, 0,
        "incomplete owner evidence or changed I reference"
    );
}
