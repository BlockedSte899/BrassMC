# Windows CLI: named-pipe descriptor probe — test only, native gate blocked

This standalone test crate addresses part of the [Windows CLI security
gate](../../docs/windows-cli-security.md). It is **not an application target**.
There is no production endpoint or transport here. Windows `list`, `status`,
`start` and `stop` still return `not_supported`. No CLI restart is planned.
The probe cannot load settings, dispatch commands, access the manager, launch
Java or send a hello. No TCP, file, environment or alternate-name fallback.

## Client-open failure at `0b0ceee`

User-reported Windows CI: of 13 tests, the six portable cases and both
`token_and_source_descriptor_without_pipe` and `first_instance_creation_without_client`
passed. **All five tests that opened a client failed at `CreateFileW` with
code 5**. These results were not fetched or reproduced here.

The source descriptor passed structural checks and Windows accepted first
creation. Neither result proves which descriptor was installed or what the
open access check evaluated. No client reached `GetSecurityInfo`; the second
creation attempts also come **after** a successful client query. There is no
native result for those checks yet. Removing the requested write bit, omitting
`READ_CONTROL`, or adding only `FILE_READ_ATTRIBUTES` to the allow ACE did
not individually unblock the open. This does not identify a missing right.

### What stays fixed

The server is local, duplex, byte mode, overlapped, first-instance, with
remote rejection and the same protected single-user descriptor builder.
`CreateFileW` uses share mode zero, null security attributes and template,
`OPEN_EXISTING` and `FILE_FLAG_OVERLAPPED | SECURITY_IDENTIFICATION |
SECURITY_SQOS_PRESENT`. These client arguments match the cached Tokio
1.53.1 byte-client path **except for desired access**: Tokio selects generic
rights and this probe supplies explicit bits. In the pinned `windows-sys`
0.61.2 declarations, `SECURITY_SQOS_PRESENT` and `SYNCHRONIZE` both have
value `0x00100000`, but the former is in `dwFlagsAndAttributes`, not
`dwDesiredAccess` or the ACE. It does not request or grant the latter.
Identification SQOS is never removed or raised.

The cached declarations and [earlier documentation](../../docs/windows-cli-security.md)
do not establish whether this open implicitly checks synchronization,
attribute access or another right. Nor do they rule out a different
effective descriptor, token restriction or pipe-specific access check.
This probe does not trace kernel access decisions.

### Additional open-only controls — NOT RUN

`B` = unchanged candidate `0x00020003`, `S` = `SYNCHRONIZE`, `A` =
`FILE_READ_ATTRIBUTES`. All cells keep `B` in **both** the ACE and the
request. Each optional bit can be absent, granted only, or granted and
requested. Dashes would deliberately request a bit outside the ACE and are
not part of this comparison.

| ACE / desired access | B | B+S | B+A | B+S+A |
|---|---|---|---|---|
| B | original positive | — | — | — |
| B+S | new | new | — | — |
| B+A | original extra-grant | — | new | — |
| B+S+A | new | new | new | new |

The seven `open_grant_*_request_*` cases each use a fresh random pipe and
require successful creation, open and non-inheritance checks. They drop
both handles without IO, a security query, or returning a client. No error
is an acceptable result. For the two original cases compare the **failure
stage**: a later query failure would mean the open succeeded, not that the
case passed. Neither original assertion changed.

The additional `native::open_matrix_reports_all_nine_cells` test records
all nine non-dash cells in table order, including the original two masks.
Each observation independently calls the open-only helper once with a new
random fixture; it does not reuse an earlier test's handle or retry failures.
An earlier setup failure (including token or RNG failure) is recorded for
that cell, not reported as a client-open result. All nine `OPEN_MATRIX`
lines are printed before the final assertion on accumulated failures.
This bounds attempts, not Win32 call duration: a timeout or process abort
may truncate output and is not a complete run.

Each line includes static grant/request labels, `result=OK` or `FAIL`,
stage, code domain and numeric code. `win32` and `ntstatus` preserve the
native values. `probe` codes are local: 0 = open and non-inheritance checks
completed, 1 = invalid fixture or handle, 2 = descriptor mismatch (not
expected on this open-only path). No SID, pipe name or OS message is printed.
An OK cell is **not** a descriptor query or authentication result. All
other tests remain separate and mandatory.

Compare down the first column to isolate changes in the ACE with identical
requested rights; compare across the last row to vary only the request.
For example, if granting `S` alone enables a base request, that is evidence
that the grant mattered on this runner, **not** proof of an implicit Win32
mapping. These are not alternate accepted masks: the unchanged exact matcher
must still reject all three expanded ACEs. No generic access, append/create
instance, ACL mutation or ownership change is introduced. The original
failures remain blocking even if every new control succeeds.

## Earlier failure at `9090978` and diagnostic follow-up

The user-reported Windows run `51017686384` compiled and enumerated all ten
original cases. Six portable tests passed. All four native tests returned
Win32 error 5 (`ERROR_ACCESS_DENIED`) without a call site. This report was
not fetched or reproduced here. That run alone did not identify the API.

In that revision, the two negative client cases returned errors via `?` from
token acquisition/query, initial pipe creation and client open. They handled
the later security query by assertion, not by returning its OS error. So a
query denial alone cannot explain all four reported failures. The same code
does not establish the same failure site across tests. Runner token policy,
the access check on first creation with this DACL, and the client open are
hypotheses. The cached bindings do not establish which rights Windows checks
on initial creation. No creation right or generic write grant has been added.

The follow-up reports static call sites and numeric Win32 codes. It captures
the calling thread's last error on failure where applicable, the direct
return code for `GetSecurityInfo`, and NTSTATUS for the random generator.
Structural failures have separate labels, not a stale last error. Diagnostics
do not print the SID, random pipe name, handle values or descriptor contents.
The three new **independent, required** tests isolate:

| Control | What a pass would show |
|---|---|
| `token_and_source_descriptor_without_pipe` | The process token query and native validity/length checks on the exact local creation descriptor succeeded. No pipe was opened. |
| `first_instance_creation_without_client` | A new pipe was created with the original owner, DACL and flags; handle inheritance was checked. No client or security query. |
| `read_only_client_query_on_exact_dacl` | A separate fixture accepted a client requesting only `FILE_READ_DATA` and `READ_CONTROL`, and that handle passed the same exact descriptor matcher. Only the requested write bit differs from the positive client. |

These controls are not retries. Compare the reported **stage** as well as
the code across cases. A read-only success would not satisfy the original
duplex case, and a creation failure would not itself identify a missing ACE
bit. The later `0b0ceee` results above narrow the stage, not the root cause.

## Question for native Windows

Can the process create a local byte pipe with an explicit user owner and a
protected, single-ACE DACL, then query exactly that security on the opened
client handle with **only** `FILE_READ_DATA | FILE_WRITE_DATA | READ_CONTROL`
(`0x00020003`)? This is an intentionally narrow **candidate**, not an approved
access policy. The **ACE** grants no generic write, append/create-instance,
`WRITE_DAC` or `WRITE_OWNER`. This is not a limit on the owner's effective
rights. See the production blocker below.

* One process, one token context, fresh 128-bit random test name per pipe case.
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
short-circuit reads. In addition to the three controls, the original four
`native::` tests require:

1. Successful exact descriptor verification on the client opened with the
   candidate mask including `READ_CONTROL`.
2. Successful client open **without** `READ_CONTROL`, then access denied on
   the security query, not just an arbitrary open or validation failure.
3. Exact matcher rejection of an otherwise same-user descriptor granting an
   extra `FILE_READ_ATTRIBUTES` bit. A query or allocation error does not count.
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
exclusive authority is demonstrated**, even if all tests pass.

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

CI checks the exact 21 test names and count, then requires a passing result
for each name, nine successful matrix lines and one summary with zero ignored
or filtered tests. The failing matrix test exposes its captured output;
`--show-output` also displays the matrix when it passes but another test
fails. CI prints the run output and propagates a nonzero Cargo status before
parsing it. An unexpected harness
format fails the check; inspect the recorded output rather than assuming a
native security failure. This job does not enable actions or change packaging
or publishing dependencies.

On a separately authorized disposable Windows runner with dependencies already
cached, from this directory under an external timeout:

```text
cargo test --offline --locked --lib -- --list --format terse --color never
cargo test --offline --locked --lib -- --test-threads=1 --format pretty --color never --show-output
```

Require **21 tests including all fifteen `native::` cases**, none skipped.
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
