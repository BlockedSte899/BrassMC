//! Test only. Share the decision, not a simulated wait, with the NT probe.
use super::{fs, pin, DirectoryId, Settings};
use crate::services::server::{process::ProcessManager, runtime};
use std::sync::Arc;

pub(super) const PENDING: i32 = 0x103;
pub(super) const WAIT_OBJECT_0: u32 = 0;

// In the native child the only callbacks are a non-alertable OS wait and
// a post-wait load. No Rust I/O, assertions or unwinding while pending.
// None is NEVER permission to resume or release the native request.
pub(super) fn completion(
    returned: i32,
    wait: impl FnOnce() -> u32,
    load: impl FnOnce() -> i32,
) -> Option<i32> {
    if returned != PENDING {
        return Some(returned);
    }
    if wait() != WAIT_OBJECT_0 {
        return None;
    }
    let status = load();
    (status != PENDING).then_some(status)
}

// Deterministic supervisor model below. No raw handles, kernel borrowers,
// timers, worker threads, or filesystem publication. A real pending request must
// NOT rely on this model's Box or on the supervisor surviving unwinding.
const TIMEOUT: u32 = 0x102;
const ID: &str = "fixture";

#[derive(Debug, PartialEq, Eq)]
enum Evidence {
    NotSubmitted,
    RenameStatus(i32),
}

#[derive(Debug, PartialEq, Eq)]
enum Phase {
    Opening,
    Ready,
    Submitted,
    Waiting,
    Quarantined,
    Finished(Evidence),
    Transferred,
}

struct Resources {
    // Synthetic stand-ins for the two records. The pins and stopped lease
    // are real, but neither pin is an outstanding NT file object.
    input: [u8; 16],
    status: i32,
    loads: usize,
    source: DirectoryId,
    lease: runtime::Reservation,
}

struct Supervisor {
    ticket: Arc<()>,
    resources: Option<Box<Resources>>,
    phase: Phase,
    stop_requested: bool,
}

struct Handoff {
    evidence: Evidence,
    stop_requested: bool,
    resources: Box<Resources>,
}

impl Supervisor {
    // Cancel and shutdown both withdraw interest. Neither cancels kernel I/O.
    fn stop(&mut self) {
        self.stop_requested = true;
        if self.phase == Phase::Ready {
            self.phase = Phase::Finished(Evidence::NotSubmitted);
        }
    }

    fn opened(&mut self, ticket: &Arc<()>, returned: i32) {
        if self.phase != Phase::Opening || !Arc::ptr_eq(ticket, &self.ticket) {
            return;
        }
        self.phase = match returned {
            PENDING => Phase::Quarantined, // no established handle to wait on
            0 if !self.stop_requested => Phase::Ready,
            _ => Phase::Finished(Evidence::NotSubmitted),
        };
    }

    // Record ownership BEFORE the call. A stop during a blocking submission
    // cannot be treated as cancellation before submission.
    fn submit(&mut self) -> bool {
        if self.phase != Phase::Ready {
            return false;
        }
        self.phase = Phase::Submitted;
        true
    }

    fn observe_return(&mut self, ticket: &Arc<()>, returned: i32) {
        if self.phase != Phase::Submitted || !Arc::ptr_eq(ticket, &self.ticket) {
            return;
        }
        self.phase = if returned == PENDING {
            Phase::Waiting
        } else {
            let status = completion(returned, || panic!("early wait"), || panic!("early load"));
            Phase::Finished(Evidence::RenameStatus(status.unwrap()))
        };
    }

    // Unconfirmed open (no waitable output), or lost worker before an
    // authoritative result. No assumption that process exit drained I/O.
    fn lose_completion(&mut self) {
        if matches!(
            self.phase,
            Phase::Opening | Phase::Submitted | Phase::Waiting
        ) {
            self.phase = Phase::Quarantined;
        }
    }

    fn observe_wait(&mut self, ticket: &Arc<()>, wait: u32) {
        if self.phase != Phase::Waiting || !Arc::ptr_eq(ticket, &self.ticket) {
            return;
        }
        let slot = self.resources.as_mut().unwrap();
        let result = completion(
            PENDING,
            || wait,
            || {
                slot.loads += 1;
                slot.status
            },
        );
        self.phase = match result {
            Some(status) => Phase::Finished(Evidence::RenameStatus(status)),
            // A modeled short wait slice, not the native child's fatal deadline.
            None if wait == TIMEOUT => Phase::Waiting,
            None => Phase::Quarantined,
        };
    }

    // Transfer once to a reconciler, never directly to Start or a metadata
    // writer. Even a definitive success does not mean server.json changed.
    fn take_finished(&mut self) -> Option<Handoff> {
        if !matches!(self.phase, Phase::Finished(_)) {
            return None;
        }
        let Phase::Finished(evidence) = std::mem::replace(&mut self.phase, Phase::Transferred)
        else {
            unreachable!()
        };
        Some(Handoff {
            evidence,
            stop_requested: self.stop_requested,
            resources: self.resources.take().unwrap(),
        })
    }
}

struct Fixture {
    pm: ProcessManager,
    settings: Settings,
    _tree: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let tree = tempfile::tempdir().unwrap();
        let settings = Settings {
            servers_dir: tree.path().join("servers").to_str().unwrap().to_owned(),
            ..Settings::default()
        };
        let server = settings.server_folder(ID);
        assert_eq!(server, tree.path().join("servers").join(ID));
        fs::create_dir_all(server.join("candidate")).unwrap();
        fs::write(server.join("server.json"), b"original").unwrap();
        fs::write(server.join("candidate/server.jar"), b"payload").unwrap();
        let pm = ProcessManager::default();
        *pm.configuration.try_lock().unwrap() = Some(settings.servers_dir());
        Self {
            pm,
            settings,
            _tree: tree,
        }
    }

    async fn prepare(&self) -> Supervisor {
        let lease = runtime::reserve(&self.pm, &self.settings, ID, true)
            .await
            .unwrap();
        let source = pin(&self.settings.server_folder(ID).join("candidate")).unwrap();
        Supervisor {
            ticket: Arc::new(()),
            resources: Some(Box::new(Resources {
                input: *b"synthetic-record",
                status: PENDING,
                loads: 0,
                source,
                lease,
            })),
            phase: Phase::Opening,
            stop_requested: false,
        }
    }

    async fn retained(&self, slot: &Resources, loads: usize) {
        assert!(self.pm.busy(ID));
        for stopped in [false, true] {
            assert!(runtime::reserve(&self.pm, &self.settings, ID, stopped)
                .await
                .is_err());
        }
        assert_eq!(slot.loads, loads);
        assert_eq!(slot.input, *b"synthetic-record");
        slot.lease.directory().recheck(&self.settings, ID).unwrap();
        let server = self.settings.server_folder(ID);
        assert_eq!(slot.source, pin(&server.join("candidate")).unwrap());
        assert_eq!(fs::read(server.join("server.json")).unwrap(), b"original");
        assert_eq!(
            fs::read(server.join("candidate/server.jar")).unwrap(),
            b"payload"
        );
    }
}

async fn before_submission(fixture: &Fixture) -> Arc<()> {
    let mut early = fixture.prepare().await;
    let ticket = early.ticket.clone();
    assert!(!early.submit());
    early.stop();
    assert!(early.take_finished().is_none());
    early.opened(&ticket, 0);
    assert!(!early.submit());
    let handoff = early.take_finished().unwrap();
    assert_eq!(handoff.evidence, Evidence::NotSubmitted);
    assert!(handoff.stop_requested);
    fixture.retained(&handoff.resources, 0).await;
    drop(handoff);
    assert!(!fixture.pm.busy(ID));

    let mut ready = fixture.prepare().await;
    ready.opened(&ready.ticket.clone(), 0);
    ready.stop();
    assert!(!ready.submit());
    assert_eq!(
        ready.take_finished().unwrap().evidence,
        Evidence::NotSubmitted
    );
    assert!(!fixture.pm.busy(ID));

    let mut denied = fixture.prepare().await;
    denied.opened(&denied.ticket.clone(), 0xc000_0022u32 as i32);
    assert!(!denied.submit());
    let handoff = denied.take_finished().unwrap();
    assert_eq!(handoff.evidence, Evidence::NotSubmitted);
    assert!(!handoff.stop_requested);
    fixture.retained(&handoff.resources, 0).await;
    drop(handoff);
    assert!(!fixture.pm.busy(ID));
    ticket
}

async fn definitive_returns(fixture: &Fixture, stale: &Arc<()>) {
    #[derive(PartialEq)]
    enum StopAt {
        Never,
        DuringCall,
        AfterReturn,
    }
    for status in [0, 0xc000_0035u32 as i32, 0xc000_0022u32 as i32] {
        for delayed in [false, true] {
            for stop in [StopAt::Never, StopAt::DuringCall, StopAt::AfterReturn] {
                let mut owner = fixture.prepare().await;
                let ticket = owner.ticket.clone();
                let address = std::ptr::from_ref(owner.resources.as_deref().unwrap());
                owner.opened(stale, 0);
                assert!(!owner.submit());
                owner.opened(&ticket, 0);
                assert!(owner.submit());
                if stop == StopAt::DuringCall {
                    owner.stop();
                }
                owner.observe_return(stale, 0);
                owner.observe_wait(&ticket, WAIT_OBJECT_0);
                assert_eq!(owner.phase, Phase::Submitted);
                assert!(owner.take_finished().is_none());
                fixture.retained(owner.resources.as_ref().unwrap(), 0).await;
                owner.observe_return(&ticket, if delayed { PENDING } else { status });
                owner.observe_return(&ticket, 0);
                if stop == StopAt::AfterReturn {
                    owner.stop();
                    owner.stop();
                }
                assert!(!owner.submit());
                if delayed {
                    // Even a final-looking status cannot be read on timeout
                    // or on a signal associated with the previous operation.
                    owner.resources.as_mut().unwrap().status = status;
                    owner.observe_wait(stale, WAIT_OBJECT_0);
                    for _ in 0..2 {
                        owner.observe_wait(&ticket, TIMEOUT);
                        assert_eq!(owner.phase, Phase::Waiting);
                        assert!(owner.take_finished().is_none());
                        fixture.retained(owner.resources.as_ref().unwrap(), 0).await;
                    }
                }
                owner.observe_wait(&ticket, WAIT_OBJECT_0);
                owner.observe_wait(&ticket, WAIT_OBJECT_0);
                let handoff = owner.take_finished().unwrap();
                assert_eq!(handoff.evidence, Evidence::RenameStatus(status));
                assert_eq!(handoff.stop_requested, stop != StopAt::Never);
                assert_eq!(address, std::ptr::from_ref(handoff.resources.as_ref()));
                assert!(owner.take_finished().is_none());
                assert!(!owner.submit());
                fixture
                    .retained(&handoff.resources, usize::from(delayed))
                    .await;
                drop(handoff);
                assert!(!fixture.pm.busy(ID));
            }
        }
    }
}

async fn unresolved() {
    // Each permanently uncertain scenario owns a separate disposable tree.
    // Only fixture teardown drops these models; there is no live OS request.
    for (phase, wait) in [
        (Phase::Opening, None),   // pending open
        (Phase::Submitted, None), // worker lost before return
        (Phase::Waiting, None),   // worker lost after pending
        (Phase::Waiting, Some(u32::MAX)),
        (Phase::Waiting, Some(0x80)),
        (Phase::Waiting, Some(WAIT_OBJECT_0)), // signaled, but status still pending
    ] {
        let f = Fixture::new();
        let mut owner = f.prepare().await;
        let ticket = owner.ticket.clone();
        if phase == Phase::Opening {
            owner.stop();
            owner.opened(&ticket, PENDING);
        } else {
            owner.opened(&ticket, 0);
            assert!(owner.submit());
            if phase == Phase::Waiting {
                owner.observe_return(&ticket, PENDING);
            }
            assert_eq!(owner.phase, phase);
            match wait {
                None => owner.lose_completion(),
                Some(value) => owner.observe_wait(&ticket, value),
            }
        }
        assert_eq!(owner.phase, Phase::Quarantined);
        owner.stop();
        owner.opened(&ticket, 0);
        owner.observe_return(&ticket, 0);
        owner.resources.as_mut().unwrap().status = 0;
        owner.observe_wait(&ticket, WAIT_OBJECT_0);
        assert_eq!(owner.phase, Phase::Quarantined);
        assert!(!owner.submit());
        assert!(owner.take_finished().is_none());
        f.retained(
            owner.resources.as_ref().unwrap(),
            usize::from(wait == Some(WAIT_OBJECT_0)),
        )
        .await;
    }
}

// Linux: ordinary workspace test. Windows: invoked by the required layout
// and completion test so the native filter and observation counts stay exact.
#[cfg_attr(target_os = "linux", test)]
pub(super) fn exercise_lifetime() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(async {
            let fixture = Fixture::new();
            let stale = before_submission(&fixture).await;
            definitive_returns(&fixture, &stale).await;
            unresolved().await;
        });
}
