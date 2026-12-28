# Full server Restore: durable intent record, not yet a Start gate

This increment implements and tests a Linux record primitive in
`app/src/services/server/restore_hold.rs`. It is compiled only in the test
target. **The shipped manager does not write or read these records and does not
yet bar Start after an uncertain full Restore across restarts.** Full Restore,
its cleanup, the Windows Worlds ZIP hold, settings, CLI and UI are unchanged.

## What the record proves

For an already known operation, the record binds the profile ID, registered
root ID, exact logical server slot and operation UUID. Only the operation UUID
forms the filename. The v1 format has one meaning: intent to exchange the live
and staged trees for full Restore. It records the observed device/inode of
each role before exchange and SHA-256 digests of the source and recovery
receipts. It does not resolve either tree or validate the receipts. Exchanging
a directory, changing its `server.json` or reusing its slot must not change the
key by which a future registry looks up a HOLD.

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
expected record is an error, not a clean result. There is no release operation.

The check is limited to a trusted, stable profile under an exclusive writer on
storage with suitable sync semantics. The component cannot find an expected
operation whose key has been lost, detect a rollback of the whole profile, or
defend against a writer that can replace trusted profile contents. The checksum
detects corruption, not forgery or freshness. The directory handle does not
prove that the caller opened the registered directory or that its name will
survive a restart. The device/inode observations are not reboot-stable
authority. Nothing treats an empty directory or legacy settings as evidence
of a clean history.

## Why production wiring remains blocked

| Boundary in the current code | Required before enabling the HOLD |
| --- | --- |
| `lib.rs` loads `Settings::load()` and creates `servers_dir`; `save_settings` may create and activate another root. A missing/malformed settings file falls back to defaults. The profile is currently the config directory (with a working-directory fallback), not a registered root authority. | Establish explicit profile and physical-root registration outside the replaceable tree, and a durable expected-operation index that detects missing records, gaps and stale generations. Do not auto-register unknown or legacy roots as clean; resolve aliases, root replacement/remount and A→B→A before activating a root. If the whole profile can roll back, require independent trusted freshness or refuse automatic admission. |
| `backups::restore_reserved` holds a process-local stopped lease. `restore_with` has a phase callback *before* final inventory/verification, then `ops.exchange`, parent sync and cleanup. Success or a warning is not independent reconciliation evidence. Linux CLI authority is a same-UID IPC endpoint, not physical-root ownership across profiles, launches/namespaces or other writers. | Own the physical root for the whole transition, fence all writers and live children, and durably link the pending operation to the known index before the first risky syscall. Check binding and the stopped lease at the actual boundary, after the final awaits/rechecks. Do not infer “not applied” after a lost response, sync error or worker exit. |
| GUI Start/Restart, `boot_autostart` and the scheduler call `process::start`; the watchdog and Linux CLI Start (with its reservation) also reach `start_admitted`. Quit admission and existing directory pins do not consult durable Restore state. Backup maintenance can already begin on its first interval tick. | Start in an unscanned state. Classify before IPC readiness, UI mutations or background work; check the common Start path both before Java discovery and immediately before `spawn` under the same authority. Fence `runtime::reserve` and mutation paths outside it (including root changes, delete, import/create, files and both backup/retention paths). Identify established process instances for Stop and shutdown without depending on readable metadata or a clean registry; do not use a permanent operation reservation as HOLD. |
| There is no verified completion/unblock path. The current Restore result and warning are not a durable release. | Keep the intent immutable. Independently verify the outcome under the writer fence (both roles, restored contents/metadata and recovery evidence) and persist a separate release tied to the exact operation and verified result, or apply an explicit review policy when proof is unavailable. A verified successful Restore must have a safe path back to ordinary Start; neither a warning dismissal nor apparent freshness clears uncertainty. No automatic Start as a side effect of release. |

## Verification

The seven Linux unit tests use only fresh temporary fixtures. They cover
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

Run them through the existing Linux `cargo test --workspace --locked` CI
gate. No Windows record backend or new Windows native test is introduced;
the existing Windows Worlds ZIP hold regressions remain applicable and
unchanged. CI for this increment must still run.
