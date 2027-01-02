# Full server Restore: Linux HOLD record and expected-operation registry

The HOLD primitive in `app/src/services/server/restore_hold.rs`, its
append-only registry in `restore_hold/registry.rs`, and its file-backed witness
and servers-root binding are compiled only in the Linux test target. **The
shipped manager does not open, initialize, read or write this registry,
witness or root marker and does not bar Start after an uncertain full Restore
across restarts.** Shipped full Restore and its cleanup, the Windows Worlds ZIP hold,
settings, CLI and UI are unchanged.

## What the record proves

For an already known operation, the record binds the profile ID, registered
root ID, exact logical server slot and operation UUID. Only the operation UUID
forms the filename. The v1 format has one meaning: intent to exchange the live
and staged trees for full Restore. It records the observed device/inode of
each role before exchange and SHA-256 digests of the source and recovery
receipts. For the retention fixture only, it also records the operation UUID
and the observed device/inode and mount ID of the retention container. It
contains no path; absent this binding, the canonical legacy intent bytes and
digest are unchanged. The record does not resolve either tree or validate
the receipts. Exchanging a directory, changing its `server.json` or reusing
its slot does not change the key by which the registry looks up a HOLD.

The caller must supply an already-open, durable, app-owned directory outside
the replaceable root and backup history. The component trusts Linux procfs:
`/proc/self/fd/<fd>` anchors lookup to that open directory and
`/proc/self/fdinfo/<fd>` supplies mount IDs. The directory and record are
checked for private access. Reads use `O_NOFOLLOW` on the record leaf, are
bounded and checked against the handle and name, and reject other mounts,
non-regular files and hard links. Exclusive creation rejects an existing
name, including a symlink. Write the record, sync the file, sync the
directory, then read the published name back and check the same object,
binding and contents. An error at any point is not an acknowledgment, even
if the bytes were written.
An interrupted create is not removed or overwritten. A later complete read
is only HOLD evidence, not proof that sync succeeded, that an exchange ran,
or that it is safe to retry or launch. A missing, stale, damaged or unreadable
expected record is an error, not a clean result. The HOLD primitive has no
release operation; the single-operation Linux fixture uses a separate index
entry and independent witness confirmation described below.

The HOLD primitive alone cannot find an expected operation whose key has been
lost, detect a rollback of the whole profile, or defend against a writer that
can replace trusted profile contents. The checksum detects corruption, not
forgery or freshness. The directory handle alone does not prove that the caller
opened the registered directory or that its name will survive a restart. The
device/inode observations are not reboot-stable authority.

## Expected-operation registry

The registry uses that same pinned directory as a **dedicated** namespace:
there are no unrelated files, and no HOLD or index is searched for under the
live root or backup history. The caller supplies known profile, registered-root
and enrollment UUIDs plus the directory's independently established device,
inode and mount ID. The physical check only models trusted parent selection within a
running kernel; it is not a production root registration or a reboot-stable
identifier. Inspection and writes read the independently confirmed enrollment
state from an authority bound to the same profile, root and enrollment.
Neither a caller-supplied generation nor the highest filename found on disk is
accepted as authority.

- Explicit initialization requires an empty namespace **and** an independent,
  unused provisioning grant. The grant is consumed before generation 0 (an
  explicit empty anchor) is written. Lookup requires completed enrollment and
  is read-only. Lack of readable authority, lack of settings, a missing
  registry and an empty directory are not grants.
- `restore-index-NNN.idx` is an immutable, versioned, checksummed file of at
  most 2 KiB. Generation 0 has no operation; an ordinary append at generations
  1–128 adds one exact HOLD key and a digest of its canonical validated intent.
  All entries repeat the registration binding and their own generation. Reads
  require every generation through the independently specified one and reject
  duplicate operations or slots and unexpected objects (including orphan
  HOLDs and later index entries). The release fixture recognizes a single
  terminal entry, not slot reuse. There is no overwrite, compaction or
  automatic cleanup; a full registry cannot append.
- Independently confirmed enrollment at generation 0 plus a validated empty
  anchor with no other objects is distinct from an unknown registry (including
  interrupted enrollment and missing, partial, corrupt, stale, foreign,
  gapped, or unsafe storage). A valid ordinary index enumerates expected keys
  even if some HOLDs are absent, invalid, unsafe or inconsistent with the
  indexed intent. Those slots remain
  blocked/unknown. A verified HOLD also blocks its exact logical slot,
  irrespective of what the current live directories or `server.json` say.
  These results are used only by tests, not for shipped application admission.

### Write boundary and independent trust

The independent authority must durably compare the **binding and current
state** before each transition. Tests exercise both the contract through a
fixture and the file-backed implementation described below. Registry
provisioning and appending have different acknowledgment rules:

1. **Provisioning:** transition from an unused grant to `Provisioning`
   before any local write. Exclusively create the anchor, sync the file and
   directory, and verify the same object and exact bytes by readback. Only
   after all of this succeeds may the original call ask the authority to
   persist `Enrolled(0)`. A readable anchor after a local error does not count.
   `Provisioning` cannot be resumed or automatically reinitialized, even if
   the anchor disappeared. If the acknowledgment of `Enrolled(0)` is lost,
   inspection may accept the anchor only if a fresh authority read reliably
   confirms that enrollment actually committed. An unavailable or uncertain
   authority must never report a grant or completed enrollment.
2. **Appending:** durably compare-and-advance the enrolled generation before
   writing the next index entry. Exclusively create, sync and read it back
   under the same rules as the anchor. Only then write the HOLD under the
   same rules. Only success of **both** writes in the original call
   acknowledges that exact intent. For the retained operation, advance only
   from `Enrolled(0)` to `RetainedPending` at generation 1: the witness must
   seal the canonical intent digest before either local write. The component
   never executes an exchange or cleanup. An explicit release is distinct from
   HOLD preparation and uses the opposite ordering: local publication and
   readback before witness confirmation.

If the reference advanced but the local index did not survive, the expected
generation is unknown rather than silently downgraded. If the index survived
but the HOLD did not, an ordinary index still blocks its expected slot. A
retained operation leaves the entire root unknown because its index slot
cannot be corroborated without the intent. If both files are readable after
an error or lost reply, they are evidence of a HOLD, not acknowledgment or
evidence of exchange, rollback, retry safety, or release.
Prior operations/slots cannot be reused; an inconclusive scan or missing HOLD
also prevents another append. A stale caller cannot write using an older
generation if the authority enforces the compare-and-advance contract.

### Linux file-backed witness (tests only)

- An explicit provisioning call uses a separately selected, pinned, private
  app-owned **parent outside the index, the replaceable root and backup
  history**. Placement, durable ancestors and the identity of this parent
  are trusted caller inputs, not derived from either journal or settings.
  Provisioning exclusively creates a dedicated namespace for the
  profile/root pair, mints a fresh enrollment UUID, publishes the marker
  described below, then writes and acknowledges the root-bound `UnusedGrant`
  in the witness. It syncs the parent before returning the binding and
  physical namespace identity. A second provisioning call for the same
  pair under that parent cannot reuse its existing namespace, even if empty.
  There is no operation to provision a supplied old enrollment, repair a
  failed provision, or adopt a discovered namespace. Absence of the entire
  namespace does not establish that first enrollment is authorized; that
  decision belongs to the external registration policy.
- The caller must retain that registration independently and supply it on
  reopen. Opening checks the pinned directory's device/inode and mount ID,
  private ownership, and exact profile/root/enrollment match with the
  separately registered index; the two directories cannot be the same
  object. Directory pins and these identifiers model process restart under
  the same kernel and unchanged mounts, not reboot-stable authentication.
  Missing storage, an empty witness or an invalid binding is never a grant.
- Each step uses two exclusively created, immutable, bounded and checksummed
  leaves. The v3 state contains the full binding, physical-root evidence,
  phase and a fresh per-write UUID. The seal checks the binding, step number,
  state device/inode and a digest of the exact state frame, including that
  UUID. A stale seal cannot
  certify a different write merely because the inode and logical state
  match. A byte-identical copy of the seal itself is not distinguishable.
  Inspection requires the entire contiguous sequence of pairs without extra
  objects; missing, malformed or mismatched evidence fails closed.
  Transitions compare the full attestation and may only advance
   `UnusedGrant → Provisioning → Enrolled(0) → Enrolled(1) → … → Enrolled(128)`.
  The retention fixture instead advances `Enrolled(0)` to `RetainedPending`
  at generation 1, bound to the exact intent digest. Its only successor is
  `RetainedReleased` at generation 2 with the same digest. The legacy release
  instead advances a regular enrolled generation to `Released` at the next
  generation. Both release states are terminal and seal the device/inode
  and frame digest of the verified release entry. The writer and reader
  enforce the predecessor and digest link; individually valid state/seal
  pairs in a different sequence do not authorize release.
  There is no overwrite, repair, reuse of an interrupted leaf or automatic cleanup.
- The seal is not even created until the state file **and its directory**
  have synced successfully and exact bytes and object have passed readback.
  Readable state bytes alone do not confirm a write. If the seal is complete
  and valid on a later scan, it is evidence of the **preceding state sync**,
  not of its own sync or the original call's acknowledgment. If an
  unacknowledged seal later disappears, the durable unsealed state blocks the
  namespace. Any error in the original transition still stops the caller
  before its next local write. The authority does not try to re-sync cached
  bytes to infer recovery after a writeback error or promote a local anchor
  or HOLD into an acknowledgment.

The physical root lock described below serializes callers using this protocol
for the same physical root through the entire inspection or transaction, not
just compare-and-advance. It does not lock root registration/selection or
either external namespace independently. The caller must keep the selection
stable and ensure exclusive ownership and correct placement of **both**
external pinned namespaces for that whole interval. This assumes trusted
cooperating writers and storage that honors file and directory sync. It detects
rollback of the local index to an older prefix **while the witness remains
current**.
Removing only one leaf of a pair or leaving gaps/extra leaves fails closed.
Removing a whole valid witness suffix can leave an indistinguishable valid
prefix when viewed from the witness alone. A newer intact local registry can
expose such a mismatch, but a matching rollback of both locations (or clean
loss of a witness tail with no newer local evidence) is not guaranteed to be
detected without a further trusted freshness reference. These checksums
detect corruption, not hostile edits by a writer who controls the namespace.
No production witness deployment/recovery policy, reboot-stable physical-root
registration or whole-profile rollback protection is included.

### Binding the registered servers root (tests only)

Bootstrap requires an explicitly authorized profile/root pair, separately
trusted storage outside the servers root and backup history, and a *known*
root supplied as one exact child of a pinned, trusted, private parent. Durable
ancestors and non-nested placement of index and witness remain trusted caller
inputs; the authority also refuses direct object aliases. The test pin accepts
only lowercase ASCII letters, digits and hyphens in the child name, checks
directory ownership and permissions, and follows neither a symlink nor a
mount crossing at the leaf. A caller obtaining the parent itself from a path
must already have authenticated it without aliases; `runtime::ExactDirectory`
and canonicalized settings are not root registration.

Each bootstrap or open acquires a nonblocking exclusive kernel lock
(`File::try_lock`, Linux `flock`) on the freshly opened physical directory
itself, without a replaceable lockfile. A conflicting lock is `RootBusy`;
other acquisition failures stop the call without fallback. Neither outcome
classifies the registry as clean. `RootPin` owns the private close-on-exec
descriptor and `FileAuthority` owns that pin through registration checks,
marker and witness publication, and registry initialization, inspection and
intent preparation or explicit fixture release, including journal sync and
readback.
Use a fresh pin for a new inspection or transaction. Normal drop explicitly
unlocks before closing, so a duplicate inherited by a concurrent fork does
not prolong the lock until exec. Close-on-exec applies at successful exec, not
at fork. On abrupt exit without drop, the lock lasts until the last descriptor
for that open file description closes. Neither path clears persistent HOLD.
Distinct physical roots can be used concurrently; this is not a profile-wide lock.

The pin keeps the trusted parent handle. It reopens the exact leaf after
acquisition and rechecks selection before marker and journal publication and
before returning a successful inspection or write. These are point-in-time
checks against the pinned object and mount, not an atomic compare-and-swap on
the name, permission to move the root, or proof that a name never changed. A
renamed directory keeps its lock; a replacement can be locked independently
but does not inherit the old registration. A late change may leave recorded
but unacknowledged evidence, never an automatic repair. The advisory lock is
for cooperating users of this code on a local Linux filesystem with working
directory `flock`. It is not an ownership guarantee against old versions,
uncooperative writers, Java children or other external processes, and no
network, remount or cross-mount-namespace locking semantics are established.

Explicit bootstrap exclusively creates `.restore-hold-root` in that root,
using the existing bounded checked-file primitive. The marker contains the
profile, registered-root and freshly minted enrollment UUIDs. The original
call must sync and read it back before publishing the witness grant. The
sealed witness independently records the exact child name, parent and root
device/inode, mount ID and marker device/inode bound to those UUIDs. Reopen
requires independently retained witness and index registrations; inspection
and witness transitions check the actual pinned root and the marker against
each sealed state before treating any generation as authoritative. A path,
marker, current settings or `server.json` can never select the registration or
grant enrollment. Missing, malformed or mismatched evidence stops inspection
and writes; nothing attempts to repair a marker, pick a new root or enroll
automatically. Switching to an independently enrolled B does not alter A's
index or witness; reopening the original A under its original selection
recovers A's pending entries.

This corroborates directory identity across **process restart on the same
Linux boot and unchanged mounts** under the exclusive cooperating-writer
assumption above. Device/inode/mount numbers alone can be reused, but reuse
does not recreate the original checked marker with the matching enrollment
and marker identity. Plain copies at a different root or marker inode are
refused, including copies with identical metadata and marker bytes. It does
not establish that a reboot, remount or mount-namespace change did not happen,
and it cannot defend against deliberate replay/cloning of the marker and
registry evidence by a writer who can recreate the observed identities, or
whole-profile rollback.
There is no production marker placement, migration, reboot-stable identity,
writer fence or recovery policy here; the shipped app does not acquire this lock.

## Why production wiring remains blocked

| Boundary in the current code | Required before enabling the HOLD |
| --- | --- |
| `lib.rs` loads `Settings::load()` and creates `servers_dir`; `save_settings` may create and activate another root. A missing/malformed settings file falls back to defaults. The profile is currently the config directory (with a working-directory fallback), not a registered root authority. | Establish restart-stable external registration, witness placement and ownership, authorization of first enrollment, and failure/recovery policy. Establish that authority before trusting the registry; do not derive it from the registry or settings. Do not auto-register unknown or legacy roots as clean; resolve aliases, root replacement/remount and A→B→A before activating a root. If independent freshness cannot be established, refuse automatic admission. |
| `backups::restore_reserved` holds a process-local stopped lease. `restore_with` has a phase callback *before* final inventory/verification, then `ops.exchange`, parent sync and cleanup. Success or a warning is not independent reconciliation evidence. Linux CLI authority is a same-UID IPC endpoint, not physical-root ownership across profiles, launches/namespaces or other writers. | Own the physical root for the whole transition, fence all writers and live children, and durably link the pending operation to the known index before the first risky syscall. Check binding and the stopped lease at the actual boundary, after the final awaits/rechecks. Do not infer “not applied” after a lost response, sync error or worker exit. |
| GUI Start/Restart, `boot_autostart` and the scheduler call `process::start`; the watchdog and Linux CLI Start (with its reservation) also reach `start_admitted`. Quit admission and existing directory pins do not consult durable Restore state. Backup maintenance can already begin on its first interval tick. | Start in an unscanned state. Classify before IPC readiness, UI mutations or background work; check the common Start path both before Java discovery and immediately before `spawn` under the same authority. Fence `runtime::reserve` and mutation paths outside it (including root changes, delete, import/create, files and both backup/retention paths). Identify established process instances for Stop and shutdown without depending on readable metadata or a clean registry; do not use a permanent operation reservation as HOLD. |
| There is no shipped verified completion/unblock path. The current Restore result and warning are not a durable release. | Establish production authorization and independent outcome verification under the writer fence (both roles, restored contents/metadata and recovery evidence). Keep the intent immutable and persist separate release evidence tied to the exact operation and verified result, or apply an explicit review policy when proof is unavailable. A verified successful Restore must have a safe path back to ordinary Start; neither a warning dismissal nor apparent freshness clears uncertainty. No automatic Start as a side effect of release. |

## Verification

The seven original Linux unit tests use only fresh temporary fixtures. They cover
logical-slot round trips with a new leaf, missing/stale/conflicting records,
malformed or oversized data, unsafe file objects, same-bytes substitution at
readback, and injected errors immediately before the body write, file sync,
directory sync or readback. These injections do not observe failures returned
by the actual syscalls. An abruptly exiting child must have the exact test
invocation, a supported phase, and a private regular marker in its open
fixture directory matching the per-launch UUID the parent generated and
passed to it. Rejected launches report an error without creating a HOLD or
taking the abrupt exit. A verified child exits without unwinding at three points:
after writing the prefix, after both syncs but before readback, and after the
write is acknowledged but before any exchange. The parent opens the directory
anew and inspects the record. This is a process-exit test, not a power-loss
test or coverage of production Start, Java, scheduling, ownership or cleanup.

Thirteen Linux registry tests cover explicit empty versus lost initialization,
readable anchors left by interrupted sync/readback, lost enrollment replies
with and without independent confirmation, and foreign authorities and stale
grants. They also cover
reopen and enumeration despite live replacement, missing/corrupt/conflicting
HOLDs, orphans, wrong parent/binding, stale/copied/gapped generations, invalid
frames and unsafe file objects, same-bytes readback substitution, failures
injected at each index/HOLD write boundary, and loss of the independent
advance acknowledgment with the directory unchanged.

A focused root-lock test keeps a descriptor duplicate alive across owner drop,
without a child or timing dependency. A fresh open is blocked before drop and
succeeds after it; closing the old duplicate does not unlock the fresh pin.

Fifteen file-backed authority tests use two external on-disk namespaces and
independently reopened handles. A child independently opens the same root while
the parent owns it and receives `RootBusy`, without changes to the index,
witness or marker. A new child acquires the root once the parent drops its
authority, commits two operations and exits without unwinding. The parent
reacquires and verifies both persistent HOLDs. Child waits for this witness
test are bounded. The child shares the exact-invocation and private-marker
gate and runs with a cleared environment except explicit test inputs. It pins
one directory component at a time below the authenticated fixture root,
without following symlinks, checking private
ownership, mount and registered leaf identities before writing. An intermediate
symlink to the original witness and an unrelated physical registration are
rejected without writes or abrupt exit. Missing and damaged leaves and
stale/illegal transitions are refused. A genuine seal on the same observed
state inode is rejected when the bytes come from a distinct, unsynced write
of the same binding and phase. Deterministic cuts distinguish readable bytes
from durability evidence. An intact witness rejects a valid older local prefix.
Root tests cover same-spelling replacement with copied contents while the old
physical object is still locked, lost/damaged/substituted markers (including
before enrollment), root alias refusal, and A→B→A with separate on-disk
witness/index pairs and usable simultaneous locks. A moved unmarked pin cannot
provision; a deliberate rename during index readback stops before HOLD
publication and leaves the missing HOLD blocked on reopen under the restored
selection. These are controlled fixture scenarios, not proof of a production
ownership policy, crash durability across reboot, or behavior on network mounts.

Two further Linux tests join that same file-backed witness/index protocol to
the real `backups::restore_with` in fresh temporary directories.
They create a registered manual backup with the normal writer, then change the
original live data. A test-only checkpoint is directly before the live
exchange call, **after** the last normal inventory and freshness checks
(not the earlier `RestorePhase::Exchange` callback). It prepares an intent from
the actual pre-exchange live and staged device/inode pairs, the selected bundle's
`receipt.json` bytes and the recovery receipt published during that Restore.
The registered root remains exclusively locked up to each cut.

- `full_restore_hold_survives_exit_around_native_exchange`: two fresh fixtures
  use the authenticated, time-bounded child runner. Both require a successful
  witness/index/HOLD acknowledgment. The first exits at the checkpoint without
  exchanging; the second calls the real native live exchange and exits at the
  existing post-exchange callback, before syncing either exchange parent or
  trying cleanup. Distinct exit statuses identify the cuts. A fresh parent
  reopen must reacquire the root, confirm witness generation 1 and inspect
  exactly the expected verified HOLD. The observed live and retained trees have
  the original and staged identities and fixture bytes in the corresponding
  order. The fixture checks its known bytes independently, and the read-only
  assessor below checks both trees against their registered archives. After
  **each** cut and a positive assessment, new
  `CoreState`/`ProcessManager` instances invoke the real `process::start` and
  `boot_autostart`, respectively. The gate reacquires the root and reopens both
  namespaces using the independently retained fixture registrations, not the
  operation key or a cached pending flag. The witness-backed index identifies
  the blocked slot and operation. Manual Start returns that refusal; boot's
  trace proves that it checked the same slot and refused, rather than skipping
  a non-opted-in, invalid, or absent server. Neither reaches lookup or the
  spawn boundary. Both leave the evidence and the two trees in place.
- `full_restore_does_not_exchange_after_failed_hold_readback`: an injected
  HOLD readback error (after file and directory sync, before actual readback)
  must be returned through the test checkpoint as the exact fixture error.
  A tripwire fails on any attempt to call the live exchange, even if it would
  not succeed; the earlier scratch-directory probe still runs normally.
  The live identity and contents remain unchanged and ordinary error cleanup
  removes the stage. A fresh reopen still verifies the HOLD; readable bytes do
  not retroactively acknowledge the interrupted write or authorize exchange.
  With no retained tree, the outcome assessor reports unknown.

### Read-only outcome evidence (Linux fixture only)

Reacquire the registered `RootPin` and keep its exclusive cooperating-writer
lock through all reads. Require the precise operation key and verified
witness/index/HOLD, the exact live slot and a unique managed
`.restore-<uuid>` container whose only child is `live`. The raw `.restore-`
prefix is reserved even for non-UTF-8 names; malformed names fail closed
alongside an otherwise valid stage. The two trees' pinned
device/inode pairs must be distinct and match the intent's original/staged
roles in one of the two orders; confirm the operation and named roles again
before returning.
The fixture requires exactly one registered Manual and one Recovery bundle.
Read each raw `receipt.json` and match its digest to the corresponding intent
role; use Restore's receipt-bound reader to verify and consume the ZIP and its
manifest/layout. Compare the restored tree with the Manual payload and the
original tree with the Recovery payload, regardless of which is currently
live. Walk the entire pinned trees with the existing same-mount, no-link,
bounded inventory. Require a one-to-one match of paths, directory/file kind,
file lengths and streamed byte digests (including raw `server.json` and nested
files), explicit empty directories, and the fixture's normalized `0700`
directory and `0600` or owner-executable `0700` file modes.

Only then report `OriginalLive` or `RestoredLive`. All errors mean unknown.
The mutation test exercises a wrong operation, a busy root, a stale witness
prefix with a newer index, missing/corrupt/conflicting HOLD, same-inode
metadata and nested file edits, both directions of the owner execute-bit
change, entry-kind edits, a symlink,
wrong raw receipts and same-size modified ZIPs
for both bundles, a non-UTF-8 reserved sibling of a valid stage, and a missing
stage or a same-content substitute at its live leaf. The assessment writes no
record, moves or deletes nothing, neither
retries Restore nor clears HOLD, and grants no permission to Start. The test
Start gate still refuses manual and boot Start after either verified outcome.

This is evidence of **observed** same-boot, same-mount placement and the
archived content projection, not of which syscall ran, whether it or either
exchange-parent sync was acknowledged, durability after power loss, or
Minecraft readiness. The stage container's historical name/identity is not
in the intent: a moved role outside the required layout is rejected, but a
prior rename that still leaves the intended object in that layout is not
distinguishable. The format does not describe arbitrary permissions,
ownership, timestamps, ACLs or xattrs, and a compatible byte-identical
replacement of a bundle is not historical identity evidence. This assumes the
documented fence and trusted namespace selection, not protection against
concurrent uncooperative edits, deliberate replay or inode reuse. Before
any production release, explicit user authorization and a production writer
fence are still required.

### Explicit operation-bound release (Linux fixture only)

A review returns the verified intent, enrolled attestation and observed
placement. The fixture separately approves that exact assessment; the read
alone conveys no authorization. Release reopens the registered journals and
acquires a fresh exclusive `RootPin`. Under **that same pin** it repeats the
assessment and requires the same registration, witnessed generation, exact
key and intent (including both receipt digests and tree identities), and
`OriginalLive` or `RestoredLive` placement. For a retained intent, the
assessment checks the sealed intent digest, exact slot and operation-derived
container identity/mount in addition to both tree roles and receipts. Unknown
or changed evidence means no write. Approval is not a production user
interaction or a persisted grant.

Under the uninterrupted fence, release exclusively creates a separate entry
at the next index generation, recording the previous generation, exact key,
canonical intent digest and approved placement. It syncs the file and directory
and reads back the exact frame and device/inode **before** asking the independent
witness to compare-and-advance. The retained release reuses the same local
release entry format. Its terminal reference must follow the matching sealed
`RetainedPending`; a legacy `Released` reference cannot follow or clear it.
The original HOLD and prior index/witness
entries, both trees and their receipts are retained. Nothing launches, rolls
back, retries Restore or does cleanup. This fixture supports exactly one
operation and one terminal release; it does not reopen a slot for new operations.

A missing, altered or orphan release entry is unknown, not clean. If local
publication/readback fails, no witness transition is attempted. If witness
publication fails, the release call reports failure without resuming or
promoting readable local bytes. On reopen, an unsealed witness is unknown.
A complete matching witness state and seal may corroborate the release even
if the final acknowledgment was lost; this does not retroactively acknowledge
the original call or establish that the seal's own sync was acknowledged.
If the seal subsequently disappears, the unsealed state blocks again.

Only the exact selected slot can use this reference in the per-manager test
Start gate. Both before Java lookup and immediately before the spawn sentinel,
the gate verifies the witness, full index prefix, immutable HOLD and both
trees against the two receipts, including that the approved placement still
matches. It selects the retained or legacy layout from the verified intent,
not from names present on disk. A retained release always requires both the
original sealed intent digest and the release frame and object. The ordinary
HOLD reader cannot interpret a release as an empty
registry. The gate never uses the previous call's acknowledgment or an
in-memory cleared flag as evidence. None of this establishes power-loss
durability, reboot-stable identity, or protection against hostile rollback.

Four legacy Linux regressions cover both approved outcomes, independently reopened
manual and boot Start attempts, refusal after stale approval, same-inode data
edits or a verified role swap, and loss of the original HOLD, release entry,
retained tree or either receipt.
They also cover a stale witnessed prefix, conflicting checksummed release
bytes or replacement of the witnessed object, release-entry loss between
checks, local partial writes and readback errors, and witness state/seal
readback errors. The latter distinguishes an unsealed state from a fresh
corroborated read after a lost final reply.

Five retained-release tests separately approve each placement left by
authenticated child exit and exercise the real manual and boot entry points
through the pre-spawn sentinel. They reject changed payload, placement or
container before release, and reject a legacy successor, changed digest
or ordinary predecessor even when independently shaped state/seal pairs
are present. They also cover lost HOLD, binding, release entry, retained
tree or either receipt, a changed file mode or placement after release,
and retained payload loss between the two admission checks. Local and
witness publication fault cases share the legacy matrix: orphan/unsealed
evidence blocks; a fresh explicit Start can use a matching state and seal
after a lost final reply but the failed release call is not acknowledged.

Two Linux admission controls use the same opted-in metadata and jar path:

- `full_restore_start_requires_registered_disk_evidence`: an explicitly
  enrolled generation-0 root lets manual and boot Start pass the first check,
  reach the fixture lookup and pass the final disk check. A sentinel deliberately
  stops both immediately before `spawn`. With either the empty index anchor
  or the enrolled witness seal missing (separate cases), both Start paths
  refuse before lookup. Reads do not re-enroll, repair or clear the storage.
- `full_restore_start_rechecks_disk_evidence_before_spawn`: the fixture lookup
  removes the enrolled anchor after initial admission. Both Start paths
  refuse at the final disk check instead of returning the clean sentinel.
  This is deliberate file loss by the fixture, not a cooperating writer
  acquiring a second lock. A clean first check carries the same owning pin
  into the final check; the lock is observed at lookup and immediately before
  the final read, and a fresh open can acquire it after the attempt returns.

The probe is installed per manager and compiled only for Linux unit tests.
The entry points and their shared `start_admitted` path are real, but lookup
returns a nonexistent fixture executable and the pre-spawn branch never invokes
`spawn`. These tests do not cover real Java discovery, real spawn/publication,
lock lifetime during actual Java IO or production recovery/admission. They
neither start the app nor change the user profile. The process exit and injected
errors are not simulations of power loss or kernel I/O failure. Production
still needs the independent registration and startup scan, a fence spanning
Restore and all competing writers/Start through native spawn and publication,
and a verified recovery/release policy described above. Stop and shutdown
are not gated by this probe.

### Opt-in full Restore retention (Linux fixture only)

This separate fixture uses the actual `restore_with` extraction, recovery
publication, final checks and native exchange. The existing test and shipped
Restore flows keep their existing stage location, results and cleanup. The
retention fixture exclusively creates an operation-bound
`<selected servers root>/.new-job-retained-<operation UUID>/live` stage.
The name is in the already reserved server-discovery namespace and is outside
the live server, the registered full-backup store and Worlds ZIP history. A
collision is a refusal, not an adoption. The fixture keeps the cooperating
`RootPin`, checks the private same-mount root, container and payload leaf,
and syncs the container followed by the servers root before preparing HOLD.
Only after HOLD is acknowledged and the named roles are rechecked does it
disarm **both** cleanup guards, before entering the native exchange wrapper.
Past this boundary it never rolls back or removes either tree, whether
the exchange result is known or unknown or either post-exchange parent
sync fails. Before the boundary, the checked unused stage may still be
removed; failed HOLD acknowledgment never authorizes the live exchange.

The Restore call acknowledges exchange plus both parent syncs or returns an
error without a result path. A separate read-only assessment reacquires the
registered `RootPin`. The sealed witness digest must match both the single
pending index entry and the canonical, validated HOLD intent. A legacy
witness cannot corroborate an injected retention binding. A coordinated
rewrite of both local records cannot change what the intact witness confirms.
Nor can a local index reuse the witnessed digest and substitute a different
slot: an absent or unverifiable retained HOLD leaves the entire root unknown
rather than trusting the uncorroborated index key.
The assessor derives the only candidate name from the verified operation
and opens it against the witnessed device/inode and mount ID carried by HOLD.
It checks both physical roles and their payloads against the registered
Manual and Recovery bundles. Only observing the original tree at that
checked retained leaf produces an absolute path and logical byte count.
The count is the sum of regular file lengths from the bounded, same-mount,
no-link verification walk, not disk allocation, an archive size or a guessed
zero. These are observations under the cooperating-writer lock on the same
boot and mounts, not proof of the syscall result or of durability. The binding
is never reconstructed from a name. Missing or incompatible evidence means
no report and no Start for the affected slot (or root if the scan is unknown).
Only the separately approved and witnessed fixture release can permit a
later Start check. There is no automatic cleanup or explicit retained-tree
deletion operation, and no change to legacy bytes or shipped admission.

Three synthetic tests exercise successful native exchange and sync, a
refused exchange wrapper and one that actually exchanges then returns an
injected error, injected failure at each post-exchange parent sync, failed
HOLD readback and name collision before the boundary, and refusal to report
substituted names/objects or damaged payloads. They check both tree roles,
ordinary discovery/history, and immutable still-pending HOLD on reopen. These
error cases are injections, not abrupt exits or tests of power loss.

`full_restore_retention_survives_exit_at_native_boundary` separately uses
three fresh synthetic fixtures and the authenticated, time-bounded child
runner. The child exits without unwinding while owning the registered
`RootPin`: after both pre-exchange directory syncs and acknowledged HOLD but
before native live exchange (92); after successful native exchange but before
either post-exchange parent sync (93); or after both post-exchange syncs
return successfully to the child, without sending a Restore result to the
parent (94). The unique statuses identify the cuts. While still holding the
pin and before exchanging, the child reads back the corroborated intent and
checks both named trees. No intent or container binding is sent back through
child output; the log is only for failed-invocation diagnostics.

The parent knows the selected registration, operation key and original
fixture tree. It reacquires the original registered `RootPin` and obtains
the retention binding and role evidence only from the on-disk witness,
index and HOLD, then checks both receipt-bound payloads. The first
cut shows `OriginalLive` with no retained-old report; the latter two show
`RestoredLive` with the verified absolute retained path and logical byte
count. Discovery and both histories remain unchanged by the assessment or
the following Start attempts. Fresh manual and boot Start attempts both
refuse the pending slot before Java lookup; checks after both attempts
confirm the journals and tree identities and fixture bytes are unchanged.
The earlier authenticated child still tests the legacy stage separately.
Additional regressions cover the unchanged legacy encoding and invalid
retention bindings. They also replace the container while preserving the
genuine old tree and rewrite both local records with valid checksums, strip
the binding, inject a different index slot with the original digest, and lose
HOLD or corrupt, remove or roll back the witness tail.
Those cases cannot report retention or admit Start. An ordinary witness
rejects the injected retention binding. A retained witness blocks new appends
and does not allow any release other than the exact approved transition above.
This is same-boot process-exit evidence, not power-loss durability,
production restart registration, or production release or Start wiring.

### Mutation reservation and automatic backup admission (Linux fixture only)

An opt-in per-`ProcessManager` probe runs at the real `runtime::reserve`
boundary for both stopped and non-stopped mutation reservations. Under the
existing configuration admission, a blocking worker opens the independently
registered journals and acquires a fresh nonblocking `RootPin`. It reads
the witness, index and HOLD from disk and refuses the pending slot, unreadable
or unknown evidence, an unexpected selection or a competing root owner.
Terminal release is deliberately **not** authority for mutation; the
existing Start probe can still independently use a verified release.

Before a clean reservation can be published, the probe corroborates the
selected root and exact slot's pinned device/inode and mount against
`ExactDirectory`. The worker also rechecks the configured path while
holding the pin. The pin moves into the ordinary reservation and hence
into any worker that owns it. Cancelling an async waiter does not release
a blocking worker's pin. A refusal creates no reservation; a persistent
HOLD is not a permanent in-memory lease. The lock is for cooperating
writers only and does not make later pathname writes atomic against
external replacement.

Linux CLI Start and Stop use the same ordinary local reservation checks
without the mutation probe. Start keeps its own checks; Stop does not
depend on journal readability or reacquire the mutation root lock. This
does not bypass existing local busy or directory checks. A synthetic
control test exercises reserved dispatch without IPC or a child: Stop
reaches the normal “not running” result, pending Start refuses, released
Start reaches only the pre-spawn sentinel, and empty-manager shutdown
completes even while another owner holds the root lock.

Four synthetic tests cover a retained HOLD after authenticated child exit,
both `stopped` flags and refusal of a valid runtime metadata save without
byte changes, fresh scans after disk evidence loss, unrelated and substituted
directory selection, lock contention and blocking-worker ownership after
caller cancellation. The two real periodic tick entry points each encounter
the probe with an eligible, due schedule. A clean control publishes an
actual Worlds ZIP and a registered automatic full bundle and prunes aged
fixture copies on both tracks. With HOLD or unknown evidence, neither tick
creates or prunes a copy; the fixture compares the server tree, both histories
and journal bytes before and after.

### Provisioning admission (Linux fixture only)

Real Create and Import share a root-only check on the same per-manager
mutation probe. There is no exact destination yet: the existing publication
loop can select a suffix. The check therefore requires an independently
verified empty registry and refuses even an unrelated pending slot. A
release is still Start-only. Under the existing settings/configuration
admission, a blocking worker corroborates the selected root against the
fixture's independently retained directory identity and mount before taking
the nonblocking `RootPin`, then verifies the registered witness and index.
It does not enroll a root or lock a same-spelling substitute. A denial comes
before the `new-job` operation reservation, package inspection, stage
creation or core I/O. The pre-existing shutdown job registration remains
unchanged and is released on denial.

The detached worker holds `Admission` during import inspection. It moves
that owner into the staging allocation worker and groups it with the
temporary directory from creation through finalization and native
no-clobber publication. For a known temporary directory, the cleanup attempt
finishes before the owner releases admission, including when a worker returns
an error. This does not change the production cancellation rules.

The guarded variant independently pins the original private, same-mount
staging directory without following links. It compares both the root and
the named staging leaf with the pinned objects before finalization,
before writing metadata, and immediately before each rename attempt.
Direct finalization and metadata writes enter through the pinned staging
directory; the Velocity config helper resolves it back to a pathname.
An uncertain root or staging name permanently disarms pathname cleanup and
leaves the occupants untouched. These are point-in-time checks under a
cooperating-writer lock, not a pathname compare-and-swap; earlier package
extraction, download and installer interfaces still take paths, and
standalone GUI pack preview does not enter the provisioning gate.

Six synthetic tests exercise the real Create and Import entry points.
They refuse both before work on a retained HOLD after authenticated child
exit, on its separately witnessed release, and on missing witness evidence.
They check no stage events or backend calls, no changed fixture bytes and
no leftover jobs or operations. Clean cases materialize an embedded pack
and publish a new server with a suffix without overwriting the occupied
slot. The latter aborts the async caller at the fake installer gate;
the detached job still owns the lock and reaches publication, while a
second manager's Import is refused without inspecting its package. At the
`publishing` checkpoint, separate tests replace only the stage or replace
the root with a foreign stage at the same name; both must leave the original
and replacement identities and bytes intact without publishing. A fresh
request will not lock the substitute root. Another test observes temporary
directory cleanup before unlock on transfer error, blocking finalization
error, and cancellation in the publication worker. No Java, network
backend, UI or native notifications are used.

### Settings root selection (Linux fixture only)

The real `save_settings` uses the per-manager root-only probe for a changed
`servers_dir`. For this fixture, independently supplied registrations route
exact destination spellings before any path is opened. The destination must
already exist, match the registered physical root and mount, and have a fresh
verified empty registry. HOLD, terminal release, unknown or missing evidence,
aliases, substitutions and a busy destination refuse before login startup or
settings persistence. Existing running and local-operation checks still
apply. The source is not acquired, updated or released: a manager can leave
a held A for independently clean B, but cannot return to A while held,
unknown or terminally released. Clean switches increment the epoch once
each, including a return to the original root.

Same-root preference saves do not activate a root or consult its journals.
They still save preferences and any explicit login change, but under the
probe they do not recreate an absent root and return no root-health verdict.
Later admission checks diagnose missing or held roots independently.

The fixture classifies on a read-only blocking worker, then holds the
destination pin across login and disk/configuration/epoch publication,
rechecking the physical destination before login and before the settings
write. Its small synchronous fixture commit has no async cancellation point
from the first side effect through memory publication. A failed recheck after
login attempts the same login rollback as a failed persistence. It does not
claim a pathname CAS or rollback of a change by an uncooperative writer
after that final check. The shipped transaction and its cancellation behavior
are unchanged.

Four synthetic tests use temp settings and fake login only. They check clean
A→B→A, held-source departure and fresh Start refusal on A, rejected return
after HOLD or release, missing/unknown/unregistered/aliased/busy/substituted
destinations and local lease refusal. They also inject a destination
replacement during fake login and check rollback, and show that same-root
preference saving leaves a missing root absent. No production registration,
settings load, startup scan or boot admission is added.

### Scheduled Start (Linux fixture only)

Three synthetic tests call the real `scheduler_tick` at fixed local times.
Both receipt-bound trees contain the same due `every` Start rules before
either backup is written. The tests require the exact `fired` key and Start
probe trace, not just an empty running map. A retained HOLD after an
authenticated child exit refuses before Java, a second tick in the same
minute does not reattempt, and the next due rule sees a deliberately missing
HOLD from disk and refuses before Java. A verified empty registry and a
separately witnessed release both reach only the pre-spawn sentinel.
Release itself does not launch anything. In a released fixture, losing a
payload file at substituted Java lookup is detected by the final check
under the same pin. The tests compare fixture identities and bytes, allowing
only the test's explicit removals or the release's append-only records.

These tests do not run the scheduler loop, scheduled Stop, watchdog, Java,
or a server.

### Headless root activation (Linux fixture only)

A fixture-only initializer reads one explicit `settings.json` leaf relative
to a caller-pinned private configuration directory. It reuses the existing
2 KiB fixture record reader: no symlink, hard link, special file, mount
crossing or unchecked substitution. Missing, malformed or invalid settings
fail; `servers_dir` must be explicitly present and must not be normalized
into an allowed selection. Other preference fields use normal settings
validation. The settings file selects a root; it supplies no registration.

Independently supplied fixture registrations route the exact spelling and
reuse the provisioning gate: it refuses unregistered, aliased, missing or
substituted roots, lock contention, pending HOLD, unknown evidence or
terminal release. An acquired pin spans fresh empty-registry verification,
`CoreState` construction, installing both per-manager probes and the final
physical selection check. Initialization does not create roots, change
settings, enroll a registry, start a server or schedule backups. It returns
the guarded state, not a cached authorization for later work.

Three synthetic tests compare private fixture data and journals across
activation and refusal. They include HOLD after authenticated child exit,
its witnessed release, missing or unsafe settings and loss of either local
index or independent witness evidence. A clean activation selects one of
two independently registered roots. After deliberate loss of its local index anchor, the
first real `boot_autostart` refuses before Java and the first stopped
mutation reservation fails without a lease. The intact control reaches
only the pre-spawn sentinel and obtains a root-lock-owning reservation.

### Fresh-process registration reopen (Linux fixture only)

The parent explicitly enrolls one v2 (`ZMCRB\x02`) registration in a dedicated
`bootstrap/registration` namespace, a sibling of configuration, the servers
root and the journal namespaces. The record carries the logical binding,
same-boot device/inode/mount observations of the root, index, witness and
bootstrap directory, and a synthetic epoch: two separately typed, distinct,
non-nil UUIDs for the boot and mount namespace. It contains no serialized
paths. Enrollment exclusively creates the namespace and leaf, syncs the
record and directory, checks exact readback, then syncs the namespace's
parent. Reopen rejects v1 (`ZMCRB\x01`) and unknown versions; it never
creates, upgrades, repairs or adopts a registration.

The fresh child uses the exact authenticated fixture invocation and a
separately supplied bootstrap-directory identity and current synthetic epoch.
The harness selects the bootstrap store independently of settings and the
journals, and supplies the current epoch without consulting any records.
Only the store identity, current synthetic epoch and harness phase/token
cross the environment; no root/index/witness identity or logical binding is
passed this way. The child refuses missing or invalid observations, or a
change to either identity, before examining or locking the selected root,
opening configuration or writing. The epoch comparison can only reject; a
match does not authorize registration or recovery. The child still checks
the root identity before flock and reuses the existing activation checks
for the root marker, witness and empty index. The child does not print the
epoch values.

One test starts 14 fresh activation children serially: a clean reopen with
the same epoch; five epoch denials (boot only changed, mount namespace only
changed, missing observation, malformed UUID, nil UUID); missing settings;
missing registration; legacy v1; an unknown version; a retained HOLD;
cross-fixture registration substitution; a same-spelling bootstrap
replacement with a byte-identical private record; and a same-spelling
replacement root. The matching child reaches a synthetic stopped
reservation and releases its root lock without starting a server. For the
five epoch denials the parent holds the original clean root locked, so the
child must report an epoch error rather than lock contention. In-process
checks with the root path absent also require epoch errors before root
lookup. Fixture directory entries and bytes are compared around each child.

The registration namespace is trusted fixture storage, not a
cryptographically authenticated or rollback-resistant store. The test
assumes the same Linux boot and unchanged mounts. It does not read real
boot or mount-namespace identifiers, change namespaces, or attest to reboot,
power loss or production registration recovery.

No shipped HOLD or mutation probe is enabled. This does not call `lib.rs`
startup, claim IPC/GUI readiness, or change production settings loading,
boot admission or restart/recovery. Other direct mutators that bypass
`runtime::reserve`, enrollment changes, GUI Kill, and external writers
such as long-lived Java children are not covered. Same-boot fixture only;
no power-loss guarantee.

Run the suites through the existing Linux `cargo test --workspace --locked` CI
gate; it has not run for this increment. No Windows record backend or new
Windows native test is introduced; the existing Windows Worlds ZIP hold
regressions remain applicable and unchanged.
