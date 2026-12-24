# Windows CLI: security/protocol gate, NOT ENABLED

**Production baseline `c36f4e5`, not an enablement.** Windows `list`, `status`,
`start`, `stop` and `restart` still return `not_supported`. CLI Restart is
out of scope by user decision; no Stop/Start substitute. No change to GUI
Restart, Linux transport, protocol **3**, package **2.1.0** or dependencies.

## What the Windows runs actually establish

The following is user-provided evidence, **not** independently fetched or
reproduced. The [isolated probe](../experiments/windows-cli-pipe/README.md)
is not linked to the application.

* `df14363`: 25 required tests, 14 exact open/query rows. For that token
  and runner the client could request `0x00020003` and query the expected
  protected single-user ACE `0x00120083`. Unchanged-DACL second creation
  was denied. No owner mutation was attempted.
* `ab1db5b`: the separate owner client opened requesting `WRITE_DAC`,
  changed the DACL, read back the specific changed mask and restored the
  original. Adding `0x4` did not produce a second instance (error 5).
  **Identical before/after snapshots did not exclude a change.**
* `ed07e10`: green CI alone could not distinguish the five exploratory
  outcomes. The subsequently supplied six `OWNER_MATRIX` lines all say
  `DENIED stage=CreateNamedPipeW code=5 restored=exact live_instances=1`:

  | Temporary ACE | Mask |
  |---|---|
  | I | `0x00120087` |
  | I+WA | `0x00120187` |
  | I+RE | `0x0012008f` |
  | I+WE | `0x00120097` |
  | I+WA+RE | `0x0012018f` |
  | I+RE+WE | `0x0012009f` |

  Owner open, setter, changed-mask rejection, restore and exact readback
  succeeded in each fixture. There was **no observed second instance**
  in these cases; there was also **no immutable DACL**. This was one
  process/token, not cross-user, cross-session or cross-elevation proof.
  Nothing establishes the internal access calculation or all possible
  masks. Stop expanding the ACE matrix: it cannot prove authentication.

## Production delta and dependency boundary

`app/src/main.rs` calls `cli::entry()` before `run()`. Arguments never
need Settings or the renderer. The only action client on Windows is the
non-Linux rejection in `app/src/cli/mod.rs`. No arguments still enter
`lib.rs::run_other_platforms`, which loads Settings before any authority
gate. `cli::server`, `desktop::ipc_show_handler`, `process::ControlAction`
and `process::control_reserved` are Linux-only at HEAD. Changing just the
client or `cfg` on the transport would neither authenticate a manager nor
provide Windows admission. The concurrent Linux Java/Stop edits are **not**
a dependency or a Windows implementation.

**Help and output are under review, not evidence of IPC authentication.**
The change corrects Windows help and writes CLI lines to the selected
existing stream, checking null/invalid handle sentinels, write
and flush errors. Output failure returns 1, without switching streams,
retrying or falling through to GUI. No console attachment or handle
replacement. Non-Windows printing retains the original stdout/stderr macros.

The Windows packaging job on non-PR runs is configured to exercise copies
of the three release executables after the build. [The CI check](../scripts/test-windows-cli-release.py)
requires Python 3.11+ with `tomllib` on a fresh GitHub-hosted Windows
runner. It accepts no caller arguments and runs only fixed, nonempty CLI
argument lists, never the no-argument GUI path. It relies on the current
client rejecting actions before settings or server access. The temporary
working directory and profile environment overrides are only precautions:
they do **not** reliably redirect Windows Known Folders or isolate user data.
Runner checks are guardrails, not a sandbox. Do not run on a personal
machine or reuse these action cases against an enabled transport.

The check requires 11 cases per executable: help and version, six JSON
rejections (including both status forms and disabled restart), JSON usage
to a file, human usage to a separate stderr file, and a closed stdout
reader. It checks exits and stream separation, the one-line JSON envelope,
duplicate keys, protocol/version and error codes. A Unicode multi-word ID
tests argument grouping, **not** byte-for-byte echo of that ID. Native CI
is **pending**; this check was **NOT RUN here**. It does not cover interactive
shells, missing streams, attachment, installer execution or successful actions.

## Accepted trust boundary — not transport approval

The user chose to trust local processes running under the same Windows
account. Malicious code running as that account is outside the threat
model. **Other accounts and all remote clients must be denied**, including
remote clients using the same account. The identity to verify is the OS
account, not the identity, signature or provenance of a BrassMC executable.

Trust is not evidence of identity. The client must authenticate the local
server and the server must authenticate the local client on the connection
being used. Unknown or conflicting evidence means no Hello, Show, inventory
or action and no fallback. Neither the DACL snapshots nor the output checks
establish this. Windows IPC remains disabled.

## Proposed implementation — not approved

1. **Open policy decisions.** Account trust neither grants nor denies
   cross-session, cross-logon or cross-elevation access. The number of
   managers per account, integrity requirements and behavior of elevated
   GUI launches remain undecided. The restrictions below are a candidate
   only, not a user decision.
2. **Candidate: one manager per user SID across sessions.** Use one unversioned
   local `\\.\pipe\` name with a fixed application prefix and canonical
   encoding of the validated binary process user SID. No session, version,
   environment or configuration suffix. This prevents different sessions
   deliberately choosing parallel names for the same profile. The name is
   public, not a credential. Admit only interactive, non-elevated,
   medium-integrity, unrestricted tokens matching user SID, logon identity
   and session on both ends. Reject services, anonymous, low/high integrity,
   elevated, restricted, different sessions/logons and unknown facts.
   An unsupported GUI launch must fail before Settings, not bypass ownership.
   **This would change elevated and second-session GUI behavior** and
   requires a product decision; it is not active today.
3. **One retained server instance, serialized connections.** Acquire
   first-instance, local-only, remote-rejecting, non-inheritable duplex
   authority with an explicit protected descriptor and a **one-instance**
   ceiling before Settings, workers or runtime. Test the baseline ACE and
   B client request above, not the owner probe's temporary masks. Retain
   the same server object through runtime registration, disconnect/rearm,
   draining jobs, runtime teardown and final close. No close-and-recreate
   loop, subsequent-instance grant or idle replacement listener. Bound
   service to one connection; busy means unavailable, not takeover. A
   failed rearm must retain the anchor and retire service, not spawn a new
   manager. Prove handle lifetime and cancellation on registration failure.
   A failed acquisition only permits authenticated secondary Show (explicit
   `shown` after a real UI turn) or exit; never a second core, TCP, file,
   offline inventory or alternate endpoint.
4. **Authenticate both peers before Hello.** Pin one open client handle,
   use identification SQOS, and check exact owner and DACL on that handle
   before application data. Reject any query failure, mismatch or identity
   change. A pinned handle prevents a name-based reopen; it does **not**
   freeze the security descriptor. Require independent connection-bound
   evidence for the server's principal and scope before trusting Hello or
   submitting a command. PID/session lookup, a matching ACL, version, UUID
   or path alone is insufficient. The server must verify the connecting
   client token against the same policy before releasing Hello/core data,
   and bind the admitted request to that authenticated connection. If token
   inspection requires reading first, allow only a bounded, non-command
   authentication preface. If impersonating, confine it to a synchronous
   scope with verified reversion on every path before any await, log,
   callback or service work; failed revert must not return a privileged or
   impersonating thread to a worker pool. **Blocker:** no reviewed native
   mutual authentication mechanism or verified revert-failure strategy
   has been established. Require a documented channel-bound mechanism
   resistant to relay and stale process IDs, or leave IPC off.
5. **One exchange, no replay.** Keep the v3 identities, strict JSON and
   bounds below. Specify a distinct Windows transport profile before
   enabling it; do not silently reinterpret Linux EOF. Bound authentication,
   Hello and submission by absolute deadlines. One complete request only,
   one correlated reply, then bounded receipt/retirement before rearming;
   prove the client can receive the full reply before disconnect. No second
   dispatch or reconnect. Preserve Linux's 3 s handshake, 60 s result,
   3 s write and 90 s client budgets as acceptance targets. A lost reply
   after submission is outcome unknown, never permission to resend.
6. **Only the admitted manager executes.** After the concurrent service
   work is reconciled, share `server::execute` and the existing Jobs guard,
   inventory revision, directory epoch, exact directory reservation,
   generation-bound Stop, Start admission and graceful shutdown draining.
   Review Windows directory identity/reparse handling before mutations.
   Timeout drops only the waiter. Do not fork a second code path to read
   metadata or invoke Java. First validate read-only actions end to end,
   then Start/Stop under the same identity/admission gates. Reject Restart
   before inventory access in both paths.

**Next decision and stop condition:** decide session/logon scope and
elevation policy separately from account trust. Then review the native
peer-identity contract **before** implementing the authority adapter. Its
first acceptance test must use independent processes and a disposable name:
prove a matching peer round trip, reject wrong scope or unavailable proof
before Hello, and keep a competing first-instance acquisition excluded
across disconnect, rearm and shutdown. Count zero Settings/core/service
calls on failure or secondary paths. A single-token CI runner cannot
substitute for the negative token cases. If this cannot be demonstrated,
do not connect the adapter to `run()` or enable even read-only actions.

## Earlier evidence (`86a1512`)

Only Context7 documentation queries and local source inspection were used.
No Cargo/Nix/build/clippy/test, GUI, OS child, real settings/server/data or
network outside Context7 was used. No native Windows verification is claimed.

Context7 resolved Microsoft Win32 documentation and Tokio; it returned
**current Tokio docs, explicitly not indexed 1.53.1 docs**. Local
`Cargo.lock` and cached registry source were therefore checked:

* Tokio resolves to **1.53.1**, using **windows-sys 0.61.2**. Lockfile also
  contains windows-sys 0.48.0, 0.52.0 and 0.59.0 for other dependencies.
  The app has no direct windows-sys dependency; a transitive locked package
  is not an app API import. No dependency or feature was added.
* Cached Tokio `src/net/windows/named_pipe.rs` exposes
  `ServerOptions::{first_pipe_instance,reject_remote_clients,
  create_with_security_attributes_raw}` and raw-handle wrapping. Server create
  wraps `CreateNamedPipeW` and registers the handle with the runtime; it is
  not by itself a before-runtime authority factory.
* ClientOptions defaults to **byte read mode**, generic read/write and
  `SECURITY_IDENTIFICATION | SECURITY_SQOS_PRESENT`. This client read-mode
  setting does **not** choose the pipe type: the server sets byte/message type
  when creating the pipe. Its open path computes
  access only from the generic read/write booleans. Its raw-security-attributes
  overload does **not** provide a custom desired-access mask; supplying
  SECURITY_ATTRIBUTES is not a replacement for requesting precise rights.
* Cached windows-sys exports `GetSecurityInfo`, `SetSecurityInfo`,
  `SE_KERNEL_OBJECT`, SID/token functions and console APIs. This confirms
  declarations only, not safe wrapper lifetimes, token policy or native behavior.
  Its `FILE_APPEND_DATA` and `FILE_CREATE_PIPE_INSTANCE` both equal 4;
  `FILE_GENERIC_WRITE` includes that bit. A broad write grant is not an
  acceptable substitute for a reviewed client-rights allowlist.
* Tokio's **actual pinned** `NamedPipeClient::poll_shutdown` and server
  equivalent call `poll_flush`, which returns success without closing a
  write side. Linux currently requires EOF after the request frame before
  dispatch, and its client calls shutdown before awaiting the response.
  Copying that submission rule onto this named-pipe adapter would stall,
  not establish a Windows submission boundary.

Microsoft sources returned by Context7:

* [GetSecurityInfo](https://learn.microsoft.com/en-us/windows/win32/api/aclapi/nf-aclapi-getsecurityinfo):
  named pipes are supported; owner/DACL queries require READ_CONTROL granted
  when the handle is opened. Descriptor query has races with concurrent
  descriptor mutation. The returned snippet has an inconsistent introductory
  “specified by name” sentence; its handle parameter and API-index description
  specify **by handle**. Do not substitute GetNamedSecurityInfo or a name lookup.
* [CreateNamedPipe](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-createnamedpipea)
  and [ReOpenFile SQOS section](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-reopenfile):
  security access options and identification/impersonation levels.
* [Redirected child process handles](https://learn.microsoft.com/en-us/windows/win32/procthread/creating-a-child-process-with-redirected-input-and-output):
  explicit inheritance and STARTF_USESTDHANDLES setup.
* [CreateFile console section](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-createfilew):
  CONOUT$ selects console output even if standard output was redirected.
* [Tokio ClientOptions](https://docs.rs/tokio/latest/tokio/net/windows/named_pipe/struct.ClientOptions.html)
  and [ServerOptions](https://docs.rs/tokio/latest/tokio/net/windows/named_pipe/struct.ServerOptions.html).

These excerpts **do not prove a complete design**. In particular, no native
proof was obtained for GetSecurityInfo on the exact client endpoint with the
intended least-rights open, end-to-end DACL evaluation/owner assignment, client
token authentication, continuous authority ownership or console-handle
restoration across AttachConsole. Those gates stay closed.

## Required design and native gates

These are acceptance requirements, not implemented Windows API recipes:

| Gate | Required proof / fail-closed behavior |
|---|---|
| Identity/scope | Derive a validated binary user SID from the trusted process token. Define logon/session, integrity and elevation policy before choosing a stable, unversioned local discovery name. User SID, logon SID and PID are not interchangeable. No environment-selected endpoint, string-only SID comparison, truncated token buffers or fallback on token-query error. |
| Server creation | Explicit valid owner and non-null protected DACL at creation, not a post-create permissive window. Specify exact allowed trustees and rights, including who can create later instances; reject inherited/broad/unknown/object/callback ACE forms unless explicitly proven safe. Verify owner assignment under supported tokens; do not assume a logon SID can be assigned as owner. |
| Client authentication of server | Open local endpoint with SQOS identification and reviewed data/query rights. Query owner and DACL with GetSecurityInfo on **that already-opened handle**, validate SID/descriptor bounds and ACL semantics, retain that same handle through hello/request/response. A name/PID/version/UUID alone is not authentication. Query failure, null/absent DACL, wrong owner or excess rights means no request. Owner equality alone proves neither peer identity nor executable identity. |
| Server authentication of client | Reject remote clients on every instance; validate peer token against the chosen scope before core information/actions. If impersonation is used, tightly bound it and guarantee RevertToSelf before any await/service operation on every error/unwind path. Specify fail behavior if revert fails. PID-to-token lookup alone needs a race/identity proof; do not treat PID as an authentication credential. |
| Authority | Acquire exclusive first-instance ownership **before Settings/CoreState/runtime workers**, retain an owner anchor through shutdown, and prove no zero-instance takeover window while accepting/rearming. Every additional instance uses the same reviewed descriptor. Busy/access-denied/unknown discovery is never permission to start a second manager. An existing owner must authenticate and acknowledge Show; failure never falls through to primary. No versioned name, delete/takeover or TCP fallback. |
| Runtime ownership | A prospective raw bootstrap handle must move once into runtime IO with exact cleanup on registration failure. Tokio's runtime-based creation alone does not satisfy the current Linux-style pre-runtime factory guarantee. Do not introduce threads merely to bypass the ordering problem. |
| Native dispatch | Reuse validated service ingress, exact root/epoch reservations, owned operation/result-timeout separation and shutdown draining. Show acknowledged only after UI-thread handling; listen/connect success is not Ready. No settings/inventory access by a secondary or CLI before admission. |

The local same-account trust boundary is settled. Manager scope and
multi-session/elevation behavior still require explicit decisions about
supported and unsupported cases before implementation.
This is not a global Minecraft-process lock or crash recovery.

## Protocol-3 candidate, isolated from Linux

Keep existing JSON schemas, mandatory version/protocol/instance/request checks,
strict duplicate/unknown-field rejection, u32 big-endian length prefix,
4096-byte hello/request and 256-KiB response limits. No changes to Linux's EOF
submission rule are made.

A Windows candidate would use **one complete bounded request frame** as the
submission boundary, without requiring a pipe half-close. Reply once and retire
the connection; never parse/dispatch a second request. Reject extra bytes
already observed before admission. Bytes arriving **after** admission cannot
retroactively undo an action, even if eventually detected: document this
transport-specific difference instead of promising Linux's EOF-before-dispatch
rule. A negotiated extension/version change may be needed if an identical
cross-transport submission contract is required; no negotiation is invented here.

Native tests must prove partial IO, bounded allocations, one dispatch at most,
deadlines and teardown without EOF deadlock. Request UUIDs still correlate,
not durable deduplication. Disconnect/timeout after admission still means outcome
unknown, not rollback or permission to retry. Old protocols must be rejected
before sending a mutation, not routed to a new endpoint.

## GUI subsystem console output is a separate release gate

The release canonical binary **and both compatibility launchers** use
`windows_subsystem = "windows"`. The checked inherited-stream path above
does not attach a missing parent console. Serialization alone is not stdout
delivery.

Before enabling Windows CLI, implement and natively validate:

* CLI-only output setup before any printing, including parse errors, help,
  version and JSON failure. No-argument GUI launch must not allocate/attach a
  console or emit CLI bytes.
* Inspect stdout and stderr independently; preserve valid redirected file/pipe
  handles. If attachment to an existing parent console is necessary for a
  missing stream, preserve/restore the other redirected stream, validate resulting
  handles and check write/flush failures. Never unconditionally reopen CONOUT$,
  replace redirection, or assume successful attachment means both streams work.
* Define behavior when no parent console exists, attachment fails, handles are
  invalid or the pipe consumer closes early. Do not silently claim successful
  delivery, allocate an unsolicited console or fall through to GUI.
* Human success/help/version to stdout, human diagnostics to stderr; JSON exactly
  one existing envelope to stdout without bootstrap/tray logs. Preserve Unicode,
  literal argv, exit codes and redirection through both adjacent-exe launchers.
  Launcher failure diagnostics and waiting/exit propagation need their own tests.

The policy fixture only describes these choices; it does not call GetStdHandle,
AttachConsole, SetStdHandle or perform native writes.

## Delivered test-only matrix and its limits

`app/src/cli/windows_policy_model.rs`, included only under `#[cfg(test)]` on
**all targets**, contains seven portable tests and one additional non-Linux
production-rejection regression. Linux runs the portable fixtures too; Windows
CI need not be the only place the abstract expectations are exercised.

**Four tests are self-referential executable specifications**, not regression
protection for any production Windows adapter:

* `synthetic_security_matrix_fails_closed_for_every_missing_or_denied_gate`
* `synthetic_startup_never_falls_back_to_primary_after_forwarding_failure`
* `windows_candidate_submission_uses_v3_frame_not_unix_half_close`
* `gui_subsystem_output_matrix_preserves_redirection_independently_per_stream`

They assert decisions made by helpers defined in this same test module. When
a Windows adapter exists, bind these cases to its actual policy, startup,
submission and output boundaries; retaining only these local models would not
detect production-adapter regressions. Other tests reuse real Request/Hello
validators or output formatters, and the non-Linux test exercises rejection in
the current production client, but none supplies native Windows IPC coverage.

* Nine **synthetic** security evidence gates: every missing/denied gate and all
  512 verified/unknown subsets. Verified values are fixture input, **not**
  results from GetSecurityInfo/ACL/token parsing. No parser or Win32 adapter exists.
* Synthetic bootstrap choices: creation requires its own verified creation
  evidence, existing owner requires peer evidence + real Hello validation +
  Show acknowledgement, failures cannot become primary. This does not execute
  a startup factory or count Settings calls.
* Bounded complete-buffer frame fixture using the actual Request/Hello
  validators: partial/trailing/double/oversized/invalid frames, old/stale
  identities and unready hello, explicit rejection of Unix-EOF submission.
  `request_fixture` does **not** call or test the current Linux `read_frame`;
  sharing Request/Hello validators is not coverage of its framing/async IO.
  This is not an async reader, native pipe test, response-correlation test,
  dispatcher or new production protocol.
* Per-stream synthetic console/redirection choices and real existing JSON/human
  escaping. No console handle is created, inherited, attached, written or tested.
* On non-Linux, actual production `client` still rejects List/Status/Start/Stop/
  Restart with `not_supported`, without invoking any Windows fixture.

All these tests are **NOT RUN** locally. They make the model's intended policy
reviewable, not production Windows adapter regressions covered or Windows
authentication/startup safe. No dead production module,
`allow(dead_code)`, dependency, FFI or security-sensitive behavior is introduced.

## Remaining native acceptance matrix (original checklist, partial coverage above)

Use disposable Windows runners and isolated helpers/temporary roots, never Java,
Minecraft, real settings or user data. The single-token probe and redirected
release-binary check cover only subsets of these requirements:

1. Actual opened-client-handle GetSecurityInfo with exact rights: valid owner/
   DACL, READ_CONTROL denied, malformed/absent/null/inherited/broad/unsupported
   ACLs; verify descriptor allocation lifetime and cleanup. Attempt unauthorized
   second server-instance creation, not merely a successful client connection.
2. Independent token contexts: foreign user, same user/different logon/session,
   standard/elevated/restricted token according to the specified policy.
   Validate SQOS against a malicious server and guaranteed revert on every
   server-side failure; ordinary hosted-runner single-token tests are insufficient.
3. Squatted name, racing GUI starts, creation/registration failures, accept-loop
   rearming/disconnect and shutdown: one authority; zero Settings/CoreState/
   worker activity in secondary/failure paths. Test lifecycle to last anchor
   close, remote rejection, stale/incompatible/not-ready owner and Show ack.
4. Fragmented byte-stream frames with both sides still open: response completes
   without shutdown/EOF; sizes and duplicate/unknown fields fail closed; two
   pipelined frames yield at most one action, delayed extra input never dispatches.
   Response instance/request correlation, old protocol, bounded slow clients,
   read/write errors, disconnected result waiter and owned operation drain.
5. **Release GUI-subsystem binaries**, not only debug console binaries:
   cmd.exe and PowerShell human/JSON to console, stdout file, stdout pipe,
   independent stderr file/pipe, mixed missing+redirected streams, no console,
   failed attach, broken output pipe and Unicode. Assert exact captured bytes,
   silence of unwanted logs and exit codes for usage/help/version/unsupported.
   Repeat through both launchers; prove no accidental GUI/data access.
6. Linux protocol/authority/Show/Restart rejection regressions unchanged.
   Windows functional actions and Restart stay disabled until all their
   independent native/service/lifecycle gates are met.
