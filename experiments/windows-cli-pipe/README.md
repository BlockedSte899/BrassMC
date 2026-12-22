# Windows CLI: named-pipe descriptor probe — test only, NOT RUN

This standalone test crate addresses part of the [Windows CLI security
gate](../../docs/windows-cli-security.md). It is **not an application target**.
There is no production endpoint or transport here. Windows `list`, `status`,
`start` and `stop` still return `not_supported`. No CLI restart is planned.
The probe cannot load settings, dispatch commands, access the manager, launch
Java or send a hello. No TCP, file, environment or alternate-name fallback.

## Question for native Windows

Can the process create a local byte pipe with an explicit user owner and a
protected, single-ACE DACL, then query exactly that security on the opened
client handle with **only** `FILE_READ_DATA | FILE_WRITE_DATA | READ_CONTROL`
(`0x00020003`)? This is an intentionally narrow **candidate**, not an approved
access policy. The **ACE** grants no generic write, append/create-instance,
`WRITE_DAC` or `WRITE_OWNER`. This is not a limit on the owner's effective
rights. See the production blocker below.

* One process, one token context, fresh 128-bit random test name per case.
  `OpenProcessToken` / `TokenUser` with bounded aligned storage; check the
  returned SID pointer, length, structure and native validity. No account
  lookup, textual SID, logon SID as owner, or PID-based authentication.
* `CreateNamedPipeW` gets the descriptor **at creation**, first-instance and
  remote-rejection flags, two slots, no inheritable handles. `CreateFileW`
  requests identification SQOS. Both handles request overlapped IO but **no
  IO is submitted**. No `ConnectNamedPipe` wait or runtime registration.
* `GetSecurityInfo(SE_KERNEL_OBJECT)` on the **opened client handle only**.
  The query accepts the fixture's `Client` type, not the server handle.
  The owning allocation
  is released with `LocalFree`; token and pipe handles are owned by Rust.
  `LocalSize` bounds the allocation, not its initialized length. The probe
  trusts Windows to return a structurally readable native descriptor on
  success; it never passes malformed synthetic buffers to native validators.
  The matcher checks the reported descriptor length and compares bounded
  fields against a local binary encoding, not offsets supplied by the peer.
  Only compact owner/ACL or ACL/owner order is accepted; no absent/null ACL,
  extra ACE, inheritance, unknown flags, wider mask, foreign SID or padding.
  This is **not** an evaluator for arbitrary valid Windows ACLs.

Six portable tests cover a hand-coded descriptor, both orders, SID bounds,
truncation/trailing data, every single-bit change, grant/ACE mutations and
short-circuit reads. Four additional `native::` tests require:

1. Successful exact descriptor verification on the client opened with the
   candidate mask including `READ_CONTROL`.
2. Successful client open **without** `READ_CONTROL`, then access denied on
   the security query, not just an arbitrary open or validation failure.
3. Rejection of an otherwise same-user descriptor granting an extra
   `FILE_READ_ATTRIBUTES` bit.
4. `CreateNamedPipeW` itself must deny a second creation both with and without
   the first-instance flag while the first handle remains live and a slot is
   free. The same client must pass the exact query before and after both
   attempts. The fixture makes no DACL changes in between.

Run all cases together: a negative case alone cannot establish the positive
path. A different token layout, Windows normalizing the descriptor, access
mask incompatibility, unexpected query behavior or denial code is a finding,
**not** permission to loosen checks or fall back. A denial does not by itself
identify which access check failed.

### Why no server-side query

The [recorded Win32 contract](../../docs/windows-cli-security.md) requires
`READ_CONTROL` on the handle queried for owner/DACL. Cached `windows-sys`
0.61.2 declares `CreateNamedPipeW` with `dwOpenMode` and `CreateFileW` with
`dwDesiredAccess`. Tokio 1.53.1 assembles the former from direction, flags
and optional security modes; it does not explicitly add `READ_CONTROL`.
These sources do **not** establish either the effective server rights for
`PIPE_ACCESS_DUPLEX` or whether explicitly OR-ing `READ_CONTROL` into
`dwOpenMode` is supported. We rely on neither assumption. The negative
client deliberately omits that requested right and still requires the
specific query denial. There is no wider-rights retry.

### Production BLOCKER: mutable DACL and same-user processes

An owner can have implicit `READ_CONTROL` and `WRITE_DAC` when opening
another handle. This is distinct from the access requested on the existing
client handle. `SE_DACL_PROTECTED` concerns inheritance; it does **not**
make the DACL immutable. A same-owner process may change the DACL to allow
additional instances. Neither the first-instance flag nor matching descriptor
snapshots exclude an intervening change and restoration. A malicious
same-user process can also present the expected owner and ACL itself.
**No same-user attacker protection, peer authentication or continuous
exclusive authority is demonstrated**, even if all ten tests pass.

The extra-grant case creates a different descriptor from the outset; it is
**not** a same-owner mutation test. That native case remains **BLOCKED / NOT
RUN**: the cached declarations and Tokio's explicit server `WRITE_DAC`
example do not verify a separate same-owner client's effective access or
the scope of a descriptor change across pipe instances. A future isolated
review must distinguish owner access on a separately opened handle, an
actual DACL change, what the original client observes, and second-instance
creation while the anchor is live. Failure at one step is not proof that
the owner cannot do this. The threat boundary and authority design need
independent review before any production use.

## Native Windows CI — configured, NOT RUN here

The separate manifest/lock use `windows-sys 0.61.2` and `windows-link 0.2.1`
from the root lock, as test dependencies only. The lock subset was prepared
without Cargo. Root workspace tests do **not** run this crate.

The independent `windows-cli-pipe-probe` job in
[`build.yml`](../../.github/workflows/build.yml) uses a fresh `windows-latest`
runner and this directory, not the Linux checks or Windows packaging workspace.
It does not restore application caches or binaries. Only `cargo fetch --locked`
needs registry access on a cold runner; both test commands use `--offline
--locked`. The job has a ten-minute limit, with three minutes each for fetching
and for listing plus execution. No application build, manager launch, settings,
Java, server process or service endpoint is involved.

CI checks the exact ten test names and count, then requires a passing result
for each name and one summary with zero ignored or filtered tests. A nonzero
Cargo status is propagated before parsing its output. An unexpected harness
format fails the check; inspect the recorded output rather than assuming a
native security failure. This job does not enable actions or change packaging
or publishing dependencies.

On a separately authorized disposable Windows runner with dependencies already
cached, from this directory under an external timeout:

```text
cargo test --offline --locked --lib -- --list --format terse --color never
cargo test --offline --locked --lib -- --test-threads=1 --format pretty --color never
```

Require **10 tests including all four `native::` cases**, none skipped.
A portable-only result is not native evidence. No local build, Cargo,
Clippy, tests, native execution or external documentation check was performed
for this increment. Source inspection used cached Win32 bindings and Tokio
1.53.1: its client access booleans select generic rights, and named-pipe
shutdown delegates to a no-op flush. This fixture uses neither that open
path nor a Unix half-close assumption.

## Still blocked even with a green probe

No session/logon/integrity/elevation policy, cross-token proof, server-side
client-token authentication/revert, descriptor-mutation protection, effective
SQOS or remote-rejection proof. Owner equality is not executable identity.
The probe does not solve continuous ownership, rearming, bootstrap, Show,
shutdown, or safe runtime handoff. The candidate ACE omits create-instance
rights; a serving design must address rearming and owner rights explicitly.
No protocol framing, submission boundary, response correlation, deadlines,
service admission or console/launcher output is tested. Enabling any action
requires the remaining native gates and independent security review.
