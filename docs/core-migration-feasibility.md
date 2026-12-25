# Existing-server core migration: feasibility and design gate

**Historical analysis; practical implementation update 2026-11-28:** the user
accepted the external-writer micro-window. Linux Paper↔Purpur on the same
Minecraft release is now implemented with isolated retained runtime generations,
descriptor-relative publication, stopped reservations and explicit uncertainty.
Other transitions below remain design candidates, not supported features.
See the current `docs/ui-contract.md` contract and its limitations.

**Later same-core version fix:** the historical old-JAR cleanup described in
§§3 and 5 below was removed. A launch path is not proof of ownership. Retaining
those files does not add a version rollback transaction.

## Same-core directory handoff: experiment only, not a production fix

`manager/version_stage.rs` is compiled only for Linux/Windows unit tests.
The native version switch retains its existing behavior on both platforms.
There are no new version-history limits or automatic GC. The existing
path-based rename, recursive staging cleanup and path-based deletion of a
new runtime on metadata failure remain **risks**, not approved safety mechanisms.

The Windows probe uses the documented same-drive directory form of
[MoveFileExW](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-movefileexw)
with zero flags (no replacement request or cross-volume copy). The test-only
ABI declaration follows the locally cached `windows` 0.62.2 binding. The API
takes pathnames, **not** the checked source FileId. The probe holds volume/FileId
pins and opens the two immediate parent directories without delete sharing,
rejecting reparse points on the checked directories. This does not establish
protection of every ancestor, mount, tree member or configuration epoch.

The Windows CI filter `services::server::manager::version_stage::tests::`
requires twelve named tests. The user verified that this **MoveFileExW**
suite passed in run `51657286598` (`dc9fdbb`), including the counterexample
below. That run predates the handle-relative experiment.

- Move to a free name and check identity, bytes and callback order. Inject
  empty and occupied destinations after the last absence check and verify
  both original directory identities and contents. Test a subsequent move
  to a free name so blanket failure is not mistaken for no-replace.
- Swap in a byte-identical source after the last identity check. The negative
  control explicitly expects the **wrong object to move** and the postcheck
  to refuse the metadata callback too late to prevent that namespace change.
  A passing counterexample is evidence **against** production integration.
- Hold a non-delete-sharing source handle through the path call, then release
  it and retry in the disposable fixture. A lock that also prevents our own
  move is not a solution; releasing it before the call reopens the race.

The Linux probe checks mount IDs and calls `provision::publish_directory`
with absolute `/proc/self/fd/<wrapper>/<id>` and
`/proc/self/fd/<server>/.runtime-…` paths. `renameat2` uses `AT_FDCWD` twice
and `RENAME_NOREPLACE`, not the pinned handles as dirfd arguments. It does
not condition the move on an expected source inode.

### Windows handle-relative candidate — test only, NTFS error 87

`manager/version_stage/handle_rename.rs` probes
[SetFileInformationByHandle](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-setfileinformationbyhandle)
with `FileRenameInfo` (3), **not** `FileRenameInfoEx`. The
[FILE_RENAME_INFO documentation](https://learn.microsoft.com/en-us/windows/win32/api/winbase/ns-winbase-file_rename_info)
describes `ReplaceIfExists = FALSE` as an error for an existing target and
`RootDirectory` as a directory handle for a relative name. These statements
are not native test results or a proof of atomicity or race resistance.

**Observed baseline (`db5ec2f`, user-supplied Windows CI logs):** 3 of 11
tests passed and 8 failed. The layout model passed. Positive calls with a
non-null root on NTFS returned `ERROR_INVALID_PARAMETER` (87), including
the free-name controls. Failure on an occupied name in this run is **not**
evidence of no-replace. This does not identify which parameter was rejected,
which layer rejected it, or whether handle-relative rename is impossible.

**ABI audit, not a fresh documentation lookup.** The locally cached
`windows` 0.62.2 `Win32::Storage::FileSystem` binding declares `kernel32`
`SetFileInformationByHandle(HANDLE, FILE_INFO_BY_HANDLE_CLASS, const void*,
u32) -> BOOL` with system calling convention. The class and BOOL wrappers
are i32; HANDLE wraps a pointer. The binding's `FILE_RENAME_INFO` starts
with a union (`ReplaceIfExists` / 32-bit `Flags`), then HANDLE, a u32 byte
count and `WCHAR[1]`. The probe zeroes the entire union. Expected `repr(C)`
offsets and sizes, in bytes (only the runner's layout is tested):

| Pointer / alignment | Root | Length | FileName offset O | One-WCHAR struct S |
| --- | --- | --- | --- | --- |
| 8 | 8 | 16 | 20 | 24 |
| 4 | 4 | 8 | 12 | 16 |

The cached `Wdk::Storage::FileSystem` declaration is **different**:
`ntdll!NtSetInformationFile(HANDLE, IO_STATUS_BLOCK*, const void*, u32,
FILE_INFORMATION_CLASS) -> NTSTATUS`, `FileRenameInformation` **10**, not
Win32 class **3**. Its `FILE_RENAME_INFORMATION` has a similar field layout.
This does **not** establish that the Win32 wrapper forwards a non-null
root unchanged, that either API accepts the same length, or that a Win32
error is a native status. The Win32 suite does not switch classes or APIs.
The separately documented NT experiment below is not a Win32 fallback.

The test keeps the initial observation handles alive, then opens the actual
source with `DELETE | FILE_READ_ATTRIBUTES` and the destination directory
with list, traverse, add-subdirectory and read-attributes access. Both
normally share read/write but not delete. It checks the opened objects,
not just the spelling: directory, non-reparse leaf, NTFS/ReFS name, nonzero
128-bit ID and matching volume/ID against each pin. It rechecks those same
handles before the call. The strict tests still use a borrowed root and a
single relative component. `FileNameLength` **N** counts UTF-16 **bytes**
excluding NUL, including both units in a surrogate pair. The independent
fourth argument `dwBufferSize` now uses **S + N**, two initialized bytes
more than the original **O + N + 2**. This tests a possible size check,
not a claim about the minimum. No path fallback, delete-first, replacement
retry, or close of a borrowed handle.

**Observed matrix (`afa4813`, user-supplied Windows CI logs):** NTFS, x64;
`RootDirectory` offset 8, `FileNameLength` offset 16, `O = 20`, `S = 24`.
Each row below had the same outcome at all four buffer sizes:

| Request | Destination | Observations |
| --- | --- | --- |
| `HeldRoot` + leaf | Free | 4 × 87 |
| `HeldRoot` + leaf | Occupied | 4 × 87 |
| `NullAbsolute` | Free | 4 moves; original FileId and payload verified |
| `NullAbsolute` | Occupied | 4 × 183 (`ERROR_ALREADY_EXISTS`) |
| `NullLeaf` | Pinned CWD decoy present | 4 × 183 |

The suite **failed: 3 passed, 9 failed out of 12**. Eight original tests
still failed on non-null-root calls. The ninth failure was the matrix test:
both `HeldRoot` cells failed its `S + N` requirement. The other three sizes
were recorded, not counted as additional tests. The two `S + N` failures
do not mean the other sizes worked.

**Matrix design.** `RENAME_ABI` reports the measured layout.
`RENAME_CELL` reports one of **20** independent calls, each with fresh
temporary fixtures, a verified source handle, zero replacement flags,
byte count, supplied buffer size and raw Win32 error (`None` on success).
The four sizes are `O + N`, `O + N + 2`, `S + N`, `S + N + 2`. All have
initialized storage through a physical NUL even in the counted-only case.
The five cells at each size are:

- Held root + relative leaf, free and occupied (pinned empty directory).
- Null root + absolute local temporary destination, free and occupied.
  This is a Win32 source-handle control, **never** a substitute for an
  anchored destination or a retry on the same fixture.
- Null root + the same bare leaf, with a pinned CWD decoy. This distinguishes
  possible bare-name handling from the non-null root case. A same-parent
  move here is diagnostic only. The decoy must remain intact in every cell.

Both free-name `S + N` controls must move the original object. Occupied
controls must preserve both objects and reject the move; 87 is not accepted
for these `S + N` cells. Other errors are logged, not classified as proof
of collision semantics.

**Decision: no Win32 production handoff.** Varying the
buffer size did not fix the failure. The distinction tracks the root/name
form in these fixtures. It does not isolate the rejecting layer or rule
out root-handle access or other platform constraints. `NullLeaf` is
consistent with a CWD collision, not proof of how the name was resolved.
`NullAbsolute` used the verified source handle but supplied the target by
path. Holding a separate handle to the expected parent does not bind that
path to the parent. A redirected ancestor could send the move elsewhere;
detecting that after the move would be too late. Neither 183 nor an intact
fixture proves atomic no-replace under concurrent changes.

Separate Windows CI filter:
`services::server::manager::version_stage::handle_rename::tests::`.
It requires **12 named tests**, none ignored: the matrix above plus the
original 11, retaining their positive handle-relative requirements:

- Correct layout, bounded names (including a surrogate pair), capability
  refusals and a real move to a free name with the original directory ID.
  Win32 rename calls run in a child test process with an initially empty disposable
  CWD so an unexpected CWD-relative move cannot pass as root-relative.
- Reject a byte-identical substitution before acquiring either endpoint,
  exercise conflicting source access, and try competing path renames while
  the handles are held. Of the two Win32 request handles, only the source
  shares delete in the source-swap control; only the destination root shares
  delete in the root-swap control. Require the original objects,
  not their replacements, to participate. These controls test object
  selection, **not** permission to commit to a relocated server.
- Inject an empty directory, populated directory, hard-linked file or
  junction after observing absence. Require preservation of IDs and bytes,
  then a free-name move on the same handles. Reject junctions and regular
  files as directory endpoints. A blanket failure, missing junction support
  or failure of a positive control is **not** accepted as no-replace evidence.

### Independent NT class-10 experiment — Windows tests only, not yet run

`manager/version_stage/handle_rename/native.rs` is a sibling of the Win32
tests. The NT CI step runs after either a failed or a successful Win32 step,
not after a skip or cancellation. Neither step has `continue-on-error`.
**A passing NT experiment cannot turn the Win32 failure into a passing job.**
No real server, installer, metadata commit, delete-first or cross-API retry
is involved.

Microsoft Learn contracts reviewed for this experiment:

- [NtOpenFile](https://learn.microsoft.com/en-us/windows/win32/api/winternl/nf-winternl-ntopenfile)
  and [NtCreateFile options and access](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/nf-ntifs-ntcreatefile):
  open the fixed `candidate` directory relative to its staging parent,
  using a NUL-terminated [UNICODE_STRING](https://learn.microsoft.com/en-us/windows/win32/api/ntdef/ns-ntdef-_unicode_string)
  (`Length` = 18 bytes excluding NUL, `MaximumLength` = 20 including NUL)
  and [OBJECT_ATTRIBUTES](https://learn.microsoft.com/en-us/windows/win32/api/ntdef/ns-ntdef-_object_attributes)
  with `OBJ_DONT_REPARSE`, no inheritance and no kernel handle. The private
  source has `DELETE | FILE_READ_ATTRIBUTES | SYNCHRONIZE`, neither synchronous
  I/O option, and normally read/write sharing only. Check the actual handle's
  [attributes and volume/FileId](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-getfileinformationbyhandleex)
  against the still-live NTFS/ReFS observation, before and after the request.
- [NtSetInformationFile](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/nf-ntifs-ntsetinformationfile)
  and [FILE_RENAME_INFORMATION](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/ns-ntifs-_file_rename_information):
  class 10, not `Ex`, zeroed replacement union, verified same-volume
  destination handle opened for traverse/read attributes, one simple leaf.
  Its ACL must permit the new entry. The native length is **S + N**, not
  the smaller Win32 diagnostic sizes. The filename byte count excludes NUL.
  Open descendants can prevent renames; do not infer that holding an open
  file anywhere inside a candidate is harmless.
- [IO_STATUS_BLOCK](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/ns-wdm-_io_status_block):
  use the returned NTSTATUS directly unless it is `STATUS_PENDING`. Only
  exact `STATUS_SUCCESS` passes a positive control. Do not read the status
  block for a direct success or error.
- [File-object signaling](https://learn.microsoft.com/en-us/windows/win32/fileio/synchronous-and-asynchronous-i-o)
  and [WaitForSingleObject](https://learn.microsoft.com/en-us/windows/win32/api/synchapi/nf-synchapi-waitforsingleobject):
  on pending rename, wait non-alertably on the **asynchronous source**, not
  the root or a synchronous observation handle. There is no event parameter.
  The source is not duplicated, shared with another thread or bound to a
  completion port. All inspection and injection finish before submission.
  Only one request can be outstanding; no other operation on this file
  object can account for a signal. Load `IO_STATUS_BLOCK.Status` only after
  `WAIT_OBJECT_0`. The OS wait, not the volatile load, provides synchronization.

Both owned handles and both stack records stay live at stable addresses
through completion. No assertions, logging, callbacks into test code or
unwinding during the pending wait. A 30-second timeout, failed/unexpected
wait or still-pending block **does not** establish completion. Abort the
isolated child without returning through those frames or releasing their
storage. Likewise abort on an unexpected pending open: there is no established
output handle to wait on. This is a failed test, not cancellation, a normal
error return, or a recovery strategy for an application. The parent owns
the disposable tree and requires both a successful child exit and a completion
marker. The CI step also has a separate time limit for blocking calls.

Filter `services::server::manager::version_stage::handle_rename::native::tests::`
requires **10 named tests, 18 rename observations**. One test models ABI and
completion decisions; it does not prove a kernel request actually pended.
The nine child tests exercise Unicode publication, late empty/populated
directory collisions with and without an open target pin, early substitution,
sharing conflicts, a source junction back to the original object, late source
and root swaps, an open descendant, and late hard-link/junction collisions.
For the NT request handles, `nt_late_source_substitution_selects_held_object`
adds `SHARE_DELETE` only to the source; `nt_relocated_root_does_not_select_new_occupant`
adds it only to the destination root. The other request handle retains
`SHARE_RW` in each case. Separate observation pins share delete in both
controls. Relocating the original object is **not** consent to update a server
after configuration changes. Exact status expectations are strict experiment
criteria, not promises that every filesystem will return those codes.

The tests never publish metadata. A successful run would describe only
the observed runner, architecture and filesystem, not both NTFS and ReFS;
the name allowlist is not a locality or capability guarantee. There is no
coverage claim for all ancestor reparse points, remote volumes, links or
concurrent edits inside installer output, or the kernel's interleavings.
The original server path/epoch, metadata CAS, cancellation, backup and
recovery gates remain mandatory before production use. The existing version
operation is neither redirected to this experiment nor disabled.

**Resource gate:** the fixture alone owns its entire temporary tree. Its
inner probe tries only checked empty-directory removal; even this is not a
conditional unlink. Retaining every failed payload indefinitely is not a
production policy. Before replacing the current staging lifetime, separate
private download spools from installer output, track original file handles
and generation receipts across failures, and establish ownership-safe
retirement of unreferenced artifacts including after interrupted publication.
Unknown occupants or ambiguous metadata require explicit recovery, not
deletion by prefix, inferred ownership or silent eviction. This is unresolved.

## Same-core version intent: read-only, not enforced by Launch

`app/src/services/server/version_intent.rs` provides a blocking inspection
service for Linux and Windows. **Launch, `runtime::apply`, `VersionBackend` and
the version publisher do not use it yet.** It does not change the supported
transitions, create backups, reserve a server, install anything or authorize a
write. The tests use disposable directories, not real servers or catalogs.

- At selection time `VersionSnapshot::from_core` samples committed Settings,
  directory epoch and its owner together under Settings → configuration locks.
  The fields are private. `VersionBaseline::capture` takes that snapshot, not a
  separately supplied epoch. It rejects an old epoch or different epoch owner.
  Resampling after a root switch starts a **new** selection; callers must never
  use it to rebind a pending dialog. The baseline retains the epoch owner,
  parent/leaf directory handles,
  an open metadata file, parsed source (including ID, core, version, loader and
  proxy flag) and a digest of the complete bounded JSON bytes. Duplicate keys
  are rejected. Rechecks compare physical identities and raw content, including
  unknown fields. A busy configuration lock or unavailable identity is a refusal.
  Pass `check_current` the same process manager and committed settings for the
  selected root. Only the root is used from that Settings argument; the original
  epoch and pins remain authoritative. Other settings (e.g. Java overrides) are
  not checked by this observation.
- Linux opens metadata relative to the pinned directory via `/proc/self/fd`,
  checks mounts and rejects symlinks and multiply linked metadata. Windows
  reopens by path between directory checks, reuses the disk-file, NTFS/ReFS,
  volume and FileId checks from Mods on the retained file handle, and rejects
  reparse points at the checked root, server leaf and metadata file. Sharing
  allows read, write and delete; a pin is not an exclusion lock. The Windows
  hard-link swap test requires a real second file with equal bytes and a distinct
  FileId, without symlink privileges. It does not test native reparse points or
  imply Windows handle-relative publication or a hard-link count check.
- `VersionIntent` binds one same-core target version and optional loader;
  `confirm` can issue one read-only `ConfirmedVersion`. Cancel or a failed
  confirmed recheck retires that consent. Cancellation ordered before confirmation
  prevents issuance. Concurrent confirmation may win once, but a cancellation
  observed by the final state check still invalidates the token. A successful
  check provides no protection after it returns. The caller must cancel obsolete
  proposals, including on A→B→A navigation. No compatibility, artifact
  availability or downgrade decision follows from syntactic validation.

An epoch change detects a configured root switch and return; a different
metadata object is stale even with identical bytes. These observations cannot
prove absence of intervening external edits that restored the same object and
bytes, exclude external writers, or close a final check/rename race.

**Next integration gate:** capture off the UI thread with the settings epoch,
bind the visible source and target to the proposal, and invalidate it on
selection, target or dialog changes. Under a stopped reservation compare its
directory with the pinned source and recheck before preparation and immediately
before publication. First provide guarded no-clobber runtime publication,
ownership-checked cleanup and a separate cancellation/commit boundary with
explicit uncertain outcomes on each enabled platform. Do not substitute
`check_current()` followed by the existing path-only `save_meta` for this gate.

### Remaining transaction decisions and order (not enabled)

1. Carry the original `VersionSnapshot` and immutable source/target through
   Launch. Invalidate on close, navigation or any target edit, including ABA.
   Pass the non-cloneable `ConfirmedVersion` through `runtime::apply` and the
   backend rather than rereading the target from controls. Compare the stopped
   lease's exact directory, epoch owner/value and raw source *before* network
   or installer work. Keep that lease in the worker until the final outcome.
2. Proposed policy: a persisted full pre-change backup requirement, default
   **on** for missing settings. Bind the effective policy to the confirmation;
   a policy change needs fresh consent, not a silent opt-out. Back up under
   the same lease before staging; require a verified, durable receipt and
   recheck source afterwards. Refuse on failure/unavailability when required.
   Linux `backups::Target` currently rejects proxy metadata; the service is
   Linux-only. Windows and Velocity need verified full backup/restore coverage.
   Neither scheduled world ZIPs nor retained runtimes substitute for this.
   No inactive setting or new backup promise is exposed now.
3. Validate the complete installed tree, retain the original metadata bytes,
   record generation/manifest identities and sync the payload and receipt.
   Recheck source, generation, admission and cancellation immediately before
   a single transition to committing. Prepare a narrow metadata patch that
   does not discard unknown nested fields. Late cancellation cannot mean
   "unchanged". Reconcile ambiguous replace/sync failures before allowing Start;
   rollback must verify the current receipt and both generations, never restore
   worlds automatically or delete a directory merely because its name matches.
4. Before enabling this contract, verify Windows directory no-replace and
   metadata replacement semantics on the supported filesystems. Ancestor
   no-delete-sharing pins (see `icon_import`) address a different problem
   than replacing a particular `server.json`. FileId plus a prior byte check
   does not bind the destination at rename; excluding delete sharing on the
   destination can also block the application's own replacement. Require a
   reviewed platform protocol and native fault tests, or explicit agreement
   on residual external-writer races for **this** operation. Do not inherit
   the Linux Paper↔Purpur exception or substitute delete-then-rename.

## Decision / решение

**Not implemented in this stage.** The user requested changing the core *type*,
not merely its Minecraft/loader version. The existing Launch version operation
does **not** satisfy that request. No fake Core picker, metadata-only reassignment
or claim of completed migration is introduced.

**Смена типа ядра существующего сервера пока не реализована.** Текущая операция
Launch меняет версию того же ядра. Нельзя обещать сохранность и полноценный Undo
между разными ядрами, просто изменив `server.json`. Существующие файлы миров,
конфигураций, mods/plugins в этом этапе не удаляются и не переименовываются:
исполняемый migration workflow вообще не добавлен.

Implementing a safe subset is architecturally possible, but the present runtime
transaction lacks the durable, ownership-checked generation/undo/recovery layer
and compatibility semantics required below. Extending it under the current
no-loss/no-renaming requirement would be more than wiring a catalog selector.
The safe outcome is this concrete design gate, the accurate Wizard hint, and
headless font-layout regressions—not a partially functional migration UI.

## What is available now

Creation/resolution supports these exact IDs (not a live upstream availability
claim; no catalogs were queried for this analysis):

| Mode | Core IDs | Artifact / selection |
|---|---|---|
| Minecraft, direct JAR | vanilla, paper, purpur, spigot, bukkit | Minecraft version; no loader |
| Minecraft, installer | fabric, quilt, forge, neoforge | Minecraft + compatible loader version |
| Proxy | velocity | Velocity release, not a Minecraft version |

Paper/Purpur use their existing latest-build resolution; vanilla uses the
official server URL. Spigot/CraftBukkit use **prebuilt GetBukkit JARs**, not local
BuildTools. Upstream availability for a chosen version is not guaranteed.
There is no Folia/Bungee/Waterfall resolver here, even if another screen or
capability recognizes additional labels.

Новый сервер: Vanilla, Paper, Purpur, Spigot, CraftBukkit, Fabric, Quilt, Forge,
NeoForge либо прокси Velocity. Это перечень backend, не гарантия доступности
каждой версии. Изменение версии текущего ядра уже есть; изменение типа — нет.

## Source-based architecture findings

These are read-only source findings, not new destructive/fault-injection tests
and not evidence that a real installer/server was run.

### 1. Catalog and async selection

- `services/catalog.rs::{version_source,core_versions,loaders,Catalog}` already
  provides injectable catalog futures. Spigot/Bukkit/Purpur **version lists**
  currently share Paper's catalog; that is not proof of a corresponding
  GetBukkit artifact. Fabric/Quilt use vanilla MC lists and core-specific loaders.
- `launch_view.rs::{open_versions,load_loaders,select_version,request,apply}`
  snapshots the *current* metadata core; generation/dialog/request/apply tickets
  reject stale UI results and protect newer draft revisions. There is no
  requested target-core field and no core-change compatibility decision.
- A future request key must include directory epoch/root identity, server ID
  and exact directory identity, baseline metadata revision/hash, target core,
  MC, loader and operation ID. Changing any target invalidates loader lists,
  confirmation and pending completion. Closing the UI must not release an
  in-progress worker's reservation.

### 2. Admission / stopped status / target identity

- `server/runtime.rs::{reserve,Reservation,ExactDirectory,apply}` uses
  configuration→operations→running lock ordering. `apply` requests
  `reserve(...,true)` and reloads matching-ID metadata. Reservations block
  same-ID app operations and directory settings switches; Drop releases them.
- This protects app-mediated concurrency, **not external filesystem writers**.
  `ExactDirectory::recheck` and Linux descriptor-relative identity machinery
  exist, notably for delete/backup restore, but the version manager's
  path-based commit does not consume that pinned directory capability or
  recheck it at every artifact/metadata publication boundary.
- New migration must own the reservation through staging, cancellation cleanup,
  commit/undo and crash-recovery admission. Watchdog/autostart/scheduled/manual
  Start and same-ID Save/Delete/restore/import must all refuse a reserved target.
  UI status alone is never admission. Unexpected external identity/content
  changes must abort rather than follow a replacement/symlink.

### 3. Staging / publication / metadata

- `server/manager.rs::{change_version_cancellable,
  change_version_resolved_with_cancel}` stages inside `.core-staging-*`,
  installs away from live runtime, renames to `.runtime-<uuid>` and then
  `save_meta` replaces `server.json` via a synced temporary file.
- `save_meta` merges unknown top-level JSON extension fields, but can lose
  nested extensions inside reserialized typed fields. A
  cross-core change must also deliberately update core, mode, MC/loader/build,
  Java requirement/runtime descriptor and source provenance coherently, while
  preserving ID/name/created_at/RAM/schedules/user flags and unknown fields.
  Reusing `updated = meta.clone()` without a target-core plan is insufficient.
- Current version commit checks `safe_relative` and `is_file`; it does not
  fully validate every installed artifact ancestor/tree, symlink/reparse/hardlink
  ownership, target collisions and same-mount identity. `is_file` follows links.
  Before the same-core version fix, cleanup could delete a regular file at
  the old `meta.jar` path inside the server directory without proving ownership.
  Version changes no longer delete files based on that path.
- File `sync_all` plus rename is not a demonstrated durable transaction for
  runtime files, their directories and metadata directory across power loss.
  There is no migration recovery journal or compare-and-swap on the confirmed
  metadata bytes. A current operation can detect cancellation before commit,
  but a new contract must define the non-cancellable commit boundary explicitly.
- `services/provision.rs::{CoreIo,NativeCoreIo,validate_tree,publish_directory}`
  has a useful injectable resolve/download/install seam and stricter artifact
  validation, archive integrity/limits, metadata-last no-clobber publication.
  It publishes **new server directories** and writes default eula/properties
  or Velocity config: calling it on an existing server is not a safe migration.
  Its new-directory transaction must not be mistaken for an existing-tree
  merge/rollback capability. Native installers may themselves write more than
  their declared artifacts; staging cwd is not a security sandbox.

### 4. Launcher, worlds/configs/mods/plugins and mode

- `server/jvm.rs::{runtime_args,full_command}` keeps server cwd unchanged;
  staged Fabric/Quilt explicitly point at the private new game JAR, and
  manager rewrites Forge library argfile paths. Correct loader-specific
  launch arguments must follow target core, not previous metadata.
- `ServerMeta::is_proxy()` is `is_proxy || core=="velocity"`; changing just one
  field can leave inconsistent behavior. Proxy↔Minecraft transitions are
  **excluded**, not a checkbox hidden behind a warning. Proxy listeners,
  forwarding secrets, player state, configs and nonexistent world semantics
  require a separate design/consent.
- Preserving bytes is not semantic compatibility. Vanilla and Bukkit-family
  dimension layouts may differ; loaders share a `mods` directory but accept
  incompatible artifacts; plugins/config formats and world data versions may
  change. Keeping everything and starting the new runtime can still load the
  wrong world, fail or irreversibly upgrade data.
- A migration service must never delete, move or rename any existing worlds,
  configs, mods/plugins, properties, eula, icon or unrelated root files. No
  auto-loader conversion, "disable by renaming", dimension relocation or
  implicit config regeneration. If safe startup needs any such operation,
  reject the transition and explain why; do not reinterpret no-loss consent.
  Runtime rollback cannot undo world/config mutation after the new server runs.

### 5. Undo is not presently a runtime transaction

- Same-core version changes previously attempted to delete the old JAR after
  metadata publication. They now retain it but still record neither the old
  metadata bytes nor a migration receipt, so they do not provide Undo.
- `server/backups.rs::restore_with` has substantial **Linux-only** descriptor,
  inventory, recovery snapshot and `RENAME_EXCHANGE` logic, plus durability/
  cleanup warnings. It replaces the entire live tree and may clean the old
  tree: that conflicts with this task's never-rename-worlds requirement and
  could revert later user data. It is not reusable as a silent runtime Undo.
- Undo must be a narrow, admission-checked metadata/runtime-generation switch,
  preserving later unrelated metadata edits where possible or refusing a stale
  receipt. Never restore old worlds/configs as "Undo core".

## Proposed implementation strategy (not active behavior)

1. **Explicit support policy first.** Candidate smallest subset:
   Paper↔Purpur on the *same MC version*, after verified identical world-layout
   expectations, deliberate plugin/config warning and explicit confirmation.
   This is a candidate, **not currently supported migration**. Same-core
   version change remains the existing operation. Cross-loader transitions,
   vanilla↔Bukkit layout changes and MC downgrades stay unsupported until their
   no-file-move/no-startup-mutation semantics are decided. Proxy crossing stays
   excluded. A generic "I understand" cannot establish compatibility.
2. Introduce a service-only `CoreChangePlan` with immutable old identity/hash,
   target core/MC/loader/Java/mode and policy evidence; injectable catalogs and
   a preparation seam equivalent to `CoreIo`, not fake UI success callbacks.
   Never construct a "new server" request that regenerates live files.
3. Stage a new **owned immutable runtime generation** in a fresh private
   no-clobber directory, isolated from user paths. Validate bounded nonempty
   regular artifacts/JARs/argfiles, all ancestors/tree entries, relative paths,
   no links/reparse points/mount escapes and exact launch dependencies.
   Keep old runtime and raw metadata receipt; no old-JAR cleanup in migration.
   External installers are trusted-code execution, not file-preservation proof;
   restrict the initial subset to direct JARs or provide an appropriate sandbox.
4. Publish/sync the generation and ownership receipt, then atomically switch
   the existing complete `server.json` to the new coherent runtime descriptor.
   Recheck exact directory identity, confirmed metadata bytes and admission at
   commit; preserve unknown fields. Sync files and parent directories; define
   supported filesystems/platform primitives and fail closed when unavailable.
   A pre-commit error/cancel leaves live metadata/runtime and protected
   inventories unchanged. Post-commit outcomes must report applied/warning,
   never pretend that an already-published operation was cancelled.
5. Journal/recovery: prepared→published→committed receipts with owned names,
   hashes and generation IDs. On restart, before any Start, reconcile raw
   metadata pointer with receipt. Remove only provably owned *unreferenced*
   staging generations; never follow links or clean foreign occupants.
   Crash before metadata switch leaves old runnable state; after switch leaves
   new runnable state. Prove each failure/sync boundary with injected ops.
6. Undo: while stopped and reserved, verify receipt identity/current metadata
   and both runtime generations; atomically switch runtime fields back without
   touching user data. Refuse stale/replaced/missing/corrupt generations.
   Explain that post-start world upgrades cannot be undone this way.
   Retention/cleanup needs explicit policy and must never delete user artifacts.
7. Only then add actual UI: target core→MC→loader, exact supported policy
   explanation, preflight summary, explicit target-bound confirmation, busy/
   progress/cancel/error/applied states; generation/epoch-safe completions.
   No "core picker" until the real service transaction is available.

## Required proof before enabling any transition

All future tests must use temp fixtures, fake catalog/preparer/installers and
injected filesystem faults; no actual downloads, real server roots, Java or
installer launch:

- Supported/rejected pairs, unknown IDs, proxy crossings and malformed mode;
  exact target MC/loader/Java requirement and source provenance.
- Hash/inode/name inventories of nested worlds (including custom level-name
  and dimension siblings), configs, mods, plugins, eula/properties/icons and
  unknown files before/after success, cancel, failure and Undo: unchanged.
- Original `server.json` unknown extensions and unrelated settings preserved;
  atomic coherent target core/loader/runtime pointer and correct launch argv.
- Pending/running/stopping/starting/watchdog/autostart/scheduled operations,
  same-ID edits/delete/restore, directory switches/retargets and external
  replacement; no leaked reservation after failure/cancel/worker lifetime.
- Late catalog/loader/prepare completions, target changes during confirmation,
  same-version different-core plans, stale metadata and second windows.
- Traversal/absolute paths, symlinked ancestors/files/runtime, reparse/mount/
  hardlink cases, generated-name collisions, foreign occupant replacement,
  oversized/invalid/empty artifacts and forged installer output.
- Failure at every stage/rename/write/fsync boundary; restart reconciliation
  before/after publication and pointer switch; no missing active runtime.
- Undo before/after unrelated metadata edits or new user files, missing
  generation, repeated Undo, unsupported filesystem and durability warning.
  No whole-directory restore; data written after startup must never be erased.
- EN/RU small/normal UI, exact compatibility acknowledgment, keyboard/focus,
  cancel/progress/failure, changed server selection and captured native review.

**Next decision needed:** agree the first allowed pair/MC/Java/world-layout
policy and durable generation/Undo/platform design. Until that is approved and
tested, only the listed creation types and current-core version operation are
available. This document does not close the user's original core-type request.
