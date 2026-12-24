# Windows CLI: named-pipe descriptor probe — test only, native gate blocked

This standalone test crate addresses part of the [Windows CLI security
gate](../../docs/windows-cli-security.md). It is **not an application target**.
There is no production endpoint or transport here. Windows `list`, `status`,
`start` and `stop` still return `not_supported`. No CLI restart is planned.
The probe cannot load settings, dispatch commands, access the manager, launch
Java or send a hello. No TCP, file, environment or alternate-name fallback.

## `df14363`: baseline

The user verified successful checks, including the Windows pipe experiment,
Linux, Windows and Nix jobs; publish was skipped. The job required **25
tests and 14 exact matrix rows**. This was not fetched or reproduced here.
For that runner and token, the candidate opened, the owner/DACL snapshots
matched, the negative controls held and the second creation was denied
**under an unchanged DACL**. There was no attempt to change that DACL.
This does not establish exclusive authority or authenticate either peer.

## `ab1db5b`: owner mutation observed, second creation denied

User-provided Windows log, not fetched or reproduced here: **25 passed,
1 failed**. `same_user_second_instance_survives_dacl_restore` failed its
requirement to create a second instance. The stages distinguish three facts:

1. `first_instance`, `owner_open`, `first_pair`, `one_instance`,
   `original_exact`, `baseline_denied_5`, `before_exact` and `prepare`
   passed. The owner client could open requesting `WRITE_DAC` despite
   its absence from the candidate ACE. The unchanged control denied a
   second creation with code 5.
2. `set_plus_4` and `owner_reject_plus_4` passed. The retained client
   **observed the changed DACL**, rejected solely for mask `0x00120087`.
   `second_instance` then failed at **`CreateNamedPipeW`, code 5**.
   No second client, two-instance count or cross-instance readback was tested.
3. `restore` and `owner_restored_exact` passed. The original descriptor
   matched again on that client. Two matching snapshots therefore did not
   exclude an intervening change, even though no second instance was obtained.

This does not identify the cause of either access decision, establish
exclusivity, or show that a different process could repeat the sequence.

### Why vary the temporary ACE, not the server open mode?

The second call uses `PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED`
(`dwOpenMode = 0x40000003`), **not** a `CreateFileW` desired-access
argument. The first-instance flag is absent in both second-creation
attempts. `0x4` was added to the installed ACE, not to `dwOpenMode`.
The pinned declarations and Tokio server builder do not expose the
internal desired or granted access of that call. In particular neither
the direction bits nor the numeric overlap of a flag with an access bit
is an access trace.

For comparison only, let **I** be the observed temporary mask
`0x00120087`. It already includes `SYNCHRONIZE` and `FILE_READ_ATTRIBUTES`.
The pinned constants give `FILE_GENERIC_READ & !I = FILE_READ_EA` (RE,
`0x8`) and `FILE_GENERIC_WRITE & !I = FILE_WRITE_ATTRIBUTES` (WA, `0x100`)
`| FILE_WRITE_EA` (WE, `0x10`). These differences suggest controlled
comparisons, **not** a claim that Windows requests either generic set.

### `native::owner::owner_duplex_creation_matrix` — user-reported `ed07e10`

The supplied six rows below **all** reported `DENIED` at `CreateNamedPipeW`,
code 5, `restored=exact live_instances=1`. The owner open, temporary change,
changed-mask rejection, restore and exact readback checks passed in every
fixture. These outcomes come from the supplied rows, not an inference from
the green job; they were not independently fetched or rerun. This is not
an immutable DACL, a general denial guarantee or evidence of peer identity.
See the [production decision and remaining gates](../../docs/windows-cli-security.md).

This replaces the failed success-only hypothesis, not the 25 baseline tests.
The reference requires the reported denial. Five exploratory rows compare
one factor at a time or in pairs; they do not select an operating policy.

| Cell | Temporary ACE | Required evidence |
|---|---|---|
| I | `0x00120087` | `DENIED` (runner reference, not a universal rule) |
| I+WA | `0x00120187` | `DENIED` or `COUNTEREXAMPLE` |
| I+RE | `0x0012008f` | `DENIED` or `COUNTEREXAMPLE` |
| I+WE | `0x00120097` | `DENIED` or `COUNTEREXAMPLE` |
| I+WA+RE | `0x0012018f` | `DENIED` or `COUNTEREXAMPLE` |
| I+RE+WE | `0x0012009f` | `DENIED` or `COUNTEREXAMPLE` |

The RE rows contain the expanded file-read set. **WA and WE together
are excluded**: with I they would grant all of `FILE_GENERIC_WRITE`
even if assembled one bit at a time. Compile-time checks bound every
mask. All-denied would leave combinations outside this ceiling unresolved;
it is not permission to widen the grant or declare the design safe.

Each cell uses a fresh random local first-instance pipe, two slots, one
process token and no other user, PID lookup of a token, impersonation,
privilege changes, waits for connections, reads or writes of pipe data.
It has no input for a name or handle. The ordinary open and creation
allowlists and the exact matcher are unchanged.

| Phase | Required observation |
|---|---|
| Establish the fixture | Create with the candidate ACE `0x00120083`. A separate client requests B plus `WRITE_DAC` (`0x00060003`); the ACE does **not** grant `WRITE_DAC`. Check both endpoint process IDs against self, one instance on the retained server, and exact owner/DACL on this client. |
| Unchanged control | A matching second `CreateNamedPipeW` **without** the first-instance flag must return error 5, with the candidate still exact. |
| Temporary change | On the retained owner client only, set the cell's protected, non-null, one-user ACL. The unchanged strict matcher must reject the readback **only** for that exact mask. |
| Same second call | Keep the anchor open, use the original creation descriptor. `DENIED` requires code 5 directly from `CreateNamedPipeW`, one instance and the same changed owner-client snapshot. No other API's denial qualifies. |
| If created | `COUNTEREXAMPLE` requires two instances, a normal B client on the second, a self-pair check and the exact temporary mask-only rejection on both clients. |
| Restore and recheck | Reapply the original protected ACL via the first client. Require exact candidate readback and self-pair checks on all retained pairs, and the corresponding one or two live instances through the anchor. |

Only this test's temporary ACL contains bit `0x4`. No generic write,
`WRITE_OWNER`, alternate trustee, null DACL, server `WRITE_DAC` option,
or wider-rights retry. The process-ID checks and instance counts are local
fixture checks, **not** credentials or a defense against racing actors.
Use only on an isolated disposable runner. A success would demonstrate
this sequence under one token, not which privilege or owner rule enabled
it, another process's capabilities, request interception or data transfer.

Both replacement ACLs are built and checked locally before mutation.
Restoration uses the known exact original ACL, not bytes supplied by a
peer, and never reopens by name. Only the DACL and its protection are
selected. The guard is armed before the first setter call. Even a failed
call leads to one explicit restore attempt and original-client readback
before returning the error. On unwind the armed guard attempts restoration
once before handles drop. No retry loop or pending IO; owned handles close
on scope exit. The CI timeout bounds the job, not individual native calls.
A forced termination, panic or restore failure is **not** verified cleanup.

`OWNER_PROBE` reports static phases and bounded error details. Each
`OWNER_MATRIX` line summarizes observations made while handles were live;
the fixture drops before the next cell. Any other result, including
unsupported calls or failed restoration, is `ERROR`, never `DENIED`.
Ordinary errors are accumulated until all six rows have been printed.
A changed reference also fails. A green diagnostic run can have **zero**
counterexamples; check the individual outcomes, not just the job status.

Source basis: the cached `windows-sys 0.61.2` declarations in
`Win32/{Security,Security/Authorization,Storage/FileSystem,System/Pipes,System/Threading}`
and the cached Tokio 1.53.1 `ServerOptions::write_dac` example. The latter
uses a **server** with an explicit access option and shows the handle-based
`SetSecurityInfo` call, not this client's rights. Its null ACL is **not**
used here. Neither source establishes cross-instance visibility or the
rights sufficient for a second duplex instance. External docs were not
rechecked.

## `3093777`: reported results and the next candidate

The user reported **12 passed, 9 failed** on one Windows runner. This run
was not fetched or reproduced here. The nine-cell **open-only** report was:

| ACE / explicit desired access | B | B+S | B+A | B+S+A |
|---|---|---|---|---|
| B | denied | — | — | — |
| B+S | denied | denied | — | — |
| B+A | denied | — | denied | — |
| B+S+A | opened | opened | opened | opened |

`denied` means `CreateFileW` returned error 5. `opened` means the client
opened and passed the handle checks, **not** that `GetSecurityInfo` worked.
The 12/9 split counts tests, not cells. Dashes are outside this experiment.

* **B** = `FILE_READ_DATA | FILE_WRITE_DATA | READ_CONTROL` (`0x00020003`).
* **S** = `SYNCHRONIZE` (`0x00100000`), **A** = `FILE_READ_ATTRIBUTES`
  (`0x80`).
* **New test-only candidate**: one exact allow ACE **B+S+A** (`0x00120083`)
  for the process user, but still request **B** on the client. This is the
  only tested grant row that opened and the smallest explicit request in
  that row supporting both data directions and an owner/DACL query. The
  added grant bits allow synchronization and reading attributes, not an
  additional data-write or security-mutation right. They are not free:
  this changes what the user can request, and requires independent review.

The observation justifies testing this pair, **not** a universal finding
about implicit rights or minimum effective access. We do not measure the
kernel's granted-access mask. In the baseline, no generic write, append/create-instance
(`0x4`), `WRITE_DAC` or `WRITE_OWNER` grant is introduced. The older binary
fixture for B is now a rejected mask, not an alternative accepted policy.
The subsequent `df14363` result above covers these baseline checks.

### How the new tests interpret the observations

The old all-opens-must-succeed hypothesis failed. This revision **changes
the expectations**, not the history. `OPEN_MATRIX` still measures all nine
pairs in table order, on separate fresh random pipes. The five reported
denials are now **runner-specific regression expectations**: only error 5
at `CreateFileW` matches. Unexpected open, denial at creation/query, or a
different error fails. The other four must now both open **and** pass exact
readback via `GetSecurityInfo` on that same client handle. An unexpected
open is also queried, never treated as an acceptable denial.

The seven separate open-only tests remain: the three denied cells have
explicit `observed_denial_*` names, and four `open_grant_both_*` still
require success. `observed_reduced_requests_on_base_dacl` retains the two
reduced-request open denials reported at `0b0ceee`. None is a general OS
contract. A different result on another runner requires investigation.

`QUERY_MATRIX` tests five independent candidate hypotheses. RC =
`READ_CONTROL`, W = `FILE_WRITE_DATA`, EA = `FILE_READ_EA`.

| Grant | Request | Required result |
|---|---|---|
| B+S+A | B | Open, exact descriptor |
| B+S+A | B−W | Open, same exact descriptor with no data-write request |
| B+S+A | B−RC | Open, then `GetSecurityInfo(client)` error 5 |
| B+S+A−RC | B−RC | Open, then the same query denial |
| B+S+A+EA | B | Open, successful query, rejection **only** for mask `0x0012008b` |

Rows 1 and 3 vary only the request. Rows 3 and 4 hold it constant and
vary the ACE. Neither negative accepts `CreateFileW` failure instead of
a denied query. On a denied query we know the **input** ACE, not the
installed descriptor. These rows do not test whether the owner could
obtain `READ_CONTROL` by explicitly requesting it against an ACE without
that bit. The extra read-EA grant in row 5 is restricted to a negative
creation fixture; it is never requested. It replaces the old extra-A
negative because A is now part of the candidate. An unrelated mismatch
(even missing protection, changed owner or wrong trustee) cannot pass it.
Neither matrix edits a descriptor after creation. The independent second-instance
test now uses the candidate DACL before and after both attempts.

Both matrices record each outcome before the aggregate assertion. `expected`
and `met` are separate from the actual `result` (`EXACT`, `ERROR` or
`REJECT`), stage, domain and numeric code. `probe` codes are 0 for an
exact readback, 1 for invalid fixture/handle data, 2 for a descriptor
mismatch; Win32 and NTSTATUS codes retain their native values. Control
and mask are reported together only after all other fields match; a
header mismatch reports its control word without following peer offsets.
No SID, pipe name, handle or descriptor dump is logged. Each case runs
once, with no retry or automatic policy selection. A timeout or abort can
truncate the report and does not establish a complete result.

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
on initial creation. That revision added no creation right or generic write grant.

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

Seven portable tests cover a hand-coded descriptor, both orders, SID bounds,
truncation/trailing data, every single-bit change, grant/ACE mutations and
short-circuit reads. In addition to the three controls, the original four
`native::` tests require:

1. Successful verification of the exact B+S+A ACE on the client opened
   with explicit request B including `READ_CONTROL`.
2. Successful client open **without** `READ_CONTROL`, then access denied on
   the security query, not just an arbitrary open or validation failure.
3. Exact matcher rejection of an otherwise same-user descriptor granting an
   extra `FILE_READ_EA` bit. A query or allocation error does not count.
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

### Production limits: mutable DACL and peer authentication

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
**not** the owner mutation experiment above. Under the [accepted trust
boundary](../../docs/windows-cli-security.md#accepted-trust-boundary--not-transport-approval),
local processes of the same Windows account are trusted; malicious code
running as that account is out of scope. Other accounts and remote clients
are excluded. This is not executable authentication or approval of a
session/logon or elevation policy. Independent review must still cover both
directions of peer authentication and continuous authority through rearming
and shutdown. Missing evidence must fail closed.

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

CI checks the exact 26 test names and count (all 25 baseline cases plus
the owner experiment), then requires a passing result for each name, all
nine open and five query rows matched by grant, request and exact outcome,
six distinct owner rows matched by label, mask and verified outcome, and
one summary with zero ignored or filtered tests.
A failing matrix test exposes its captured output;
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

Require **26 tests including all nineteen `native::` cases**, none skipped.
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
