# Java probe guardian — standalone test model, **BLOCKED for production**

This directory stands alone, including on the accepted baseline. No application
module, Cargo target, workflow, package, Java executable, server data or running
manager is needed. `model.rs` is a `cfg(test)` crate with no external dependencies
and no unsafe code. It does not run subprocesses, send signals, open files or
sockets, use pidfds, or read the environment. All actors and events are synthetic.

The `checks` job in `.github/workflows/build.yml` compiles this standalone
model from the repository checkout into `$RUNNER_TEMP/guardian-tests` and runs
it single-threaded with a two-minute step timeout. A compile or test failure
fails the step. No native probes, user data or package artifacts are involved.

For a separately authorized local check from the repository root, compile
only this test crate into a fresh scratch directory outside the source tree:

```sh
(
    set -eu
    work=$(mktemp -d)
    trap 'rm -f "$work/guardian-tests"; rmdir "$work"' EXIT
    rustc --edition=2021 --test experiments/java-guardian/model.rs -o "$work/guardian-tests"
    "$work/guardian-tests" --test-threads=1
)
```

This is not part of `cargo test`. No native harness is supplied. The steps and
assertions below describe the design, **not** a successful compile, test run or
Linux compatibility result. External API documentation was not verified.

## CI-only PID namespace availability (not a native harness)

The separate `checks` step compiles `pidns_availability.rs` in `$RUNNER_TEMP`
and replaces its shell with that diagnostic. It refuses root or mismatched
real/effective UIDs. The one-minute step budget includes compilation. The
diagnostic makes **one** `unshare(CLONE_NEWPID)` request under the runner's
existing credentials, not a check for a utility or a kernel version. It does
not request a user namespace, elevate privileges, inspect other processes,
touch cgroups, send signals, or create a child to populate the namespace.
There is no guardian, Java, crash injection or cleanup process.

Read the step log, not its green check:

- `accepted` means only that the call returned zero for this caller. No PID 1
  was started; no child placement, isolation, adoption or cleanup was verified.
- `unavailable errno=N` records the actual failure number, without inferring
  whether the kernel, credentials or sandbox caused it. No fallback is tried.
- Both observations complete the diagnostic normally. A compilation error,
  abnormal exit, timeout or missing observation is not evidence of permission.

Neither outcome enables anything: `teardown=NOT_TESTED native_harness=BLOCKED`.
The step exports no authorization flag. Its timeout is **not** a guarantee of
physical teardown. The model and the production admission policy are unchanged.

## What the experiment changes

The supervisor is the probe's original parent, but deliberately **never
consumes its terminal status**, even on normal exit. This avoids a handoff gap
where a supervisor could reap and then disappear before sending a receipt.
Instead, the guardian must adopt even an already terminated probe. This is a
strong assumption, not a demonstrated kernel guarantee.

```text
manager -- lifetime --> guardian -- grant / lifetime --> supervisor --> gated probe
manager <-- report ---- guardian <-- armed ------------- supervisor
                            |
                            +-- after supervisor exit: sole probe reaper
```

1. Start with one live guardian, one live supervisor and one already created
   probe behind a closed execution gate. No replacement child within an attempt.
   Setup before this point, including the fork-to-registration window in a real
   process, is not implemented. Losing the supervisor before the `Armed` record
   leaves the probe unregistered; the model refuses to guess its identity.
2. The guardian consumes `Armed` before granting execution. A grant is not
   evidence of exec. A cancellation closes the manager's lifetime edge. On
   observing that closure the guardian closes the grant edge. An already
   delivered grant can race with cancellation. No step requires a blocking send.
3. The supervisor exits after observing probe termination without consuming it,
   on cancellation, or by injected failure. A parent-death request is **only a
   flag**: the probe may stay live forever. Only the fixture supplies probe exit.
4. The guardian collects the supervisor, then the registered adopted probe.
   Only two actual synthetic terminal waits permit a final report. Transient
   wait errors do not release the attempt. Loss of wait identity quarantines it.
5. A live manager requires both its own normal guardian wait and a matching
   report. `Drained` and `Aborted` release a slot; neither publishes a server
   or a Java result. `Pending`, `Blocked(reason)` and `ManagerGone` never do.
   Guardian loss is deliberately **BLOCKED**, even after sending the report.
   There is no timeout-to-success, PID lookup, takeover or reset operation.

## Bounds and trust

- `ipc.rs`: one fixed 12-byte record per directional edge (`JG`, version 1,
  message kind, nonzero big-endian u64 attempt). Wrong length, magic, version,
  kind, phase, attempt or a second write cannot authorize a new operation.
  Closure needs no queue space. A queued registration/report can be read after
  sender death; the gate checks closure before consuming a grant. This assumes
  atomic records and observable lifetime edges, **not** stream framing, peer
  authentication or a proof that an OS transport has those properties.
- `kernel.rs`: four role slots. Keys mean `(attempt, role)` in a trusted table,
  not a kernel primitive. The table assumes unique incarnations, parent-only
  waits and adoption of live and zombie direct probes. Tests also inject a
  competing waiter *inside* an authorized parent. The model cannot establish
  these conditions in a real multithreaded manager. No signal-by-PID path exists.
- `model.rs`: two independent target slots with checked attempt allocation.
  Shutdown closes admission and requests cancellation before checking every
  slot. A blocked target retains its slot without preventing progress elsewhere.
  Manager loss is per modeled chain; the guardian can collect its children,
  but the dead manager cannot collect the guardian or transfer its reservation.
- `tests.rs`: deterministic schedules with finite step counts, including
  cancellation, malformed/stale/full edges, wait faults, foreign reaps, crash
  windows, stuck probes, retry and shutdown. The interleaving test enumerates
  32,768 five-event prefixes plus five fixed drain rounds. This is **bounded**
  safety exploration, not proof of fairness, liveness or all interleavings.

## Still unverified

Linux subreaper and non-consuming wait semantics; PID reuse and foreign
`SIGCHLD` handling, especially for the manager's own guardian; parent-death
setup races, credentials, signal masks, seccomp, descriptor inheritance and
real IPC backpressure; recovery after manager restart; wrapper descendants,
output parsing and discovery compatibility. The model does not solve any of
these by giving its keys real-world authority. A missing registration can leave
an adopted zombie uncollected. Guardian loss can leave a live orphan. Neither
case permits pretending cleanup succeeded.

Do not connect this to Start or package it. A future native experiment would
need independently reviewed containment, an external hard deadline and cleanup
that remains safe after losing the test guardian itself. A timeout around an
uncontained subprocess tree is not that guarantee.
