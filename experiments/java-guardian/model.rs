//! Standalone test crate. See README.md for the trust boundary and omissions.
#![cfg(test)]
#![forbid(unsafe_code)]

mod ipc;
mod kernel;
mod tests;

use ipc::{Edge, Message, Read};
use kernel::{Actor::*, Exit, Fault, Table, Wait};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
    Pending,
    // Both mean the entire synthetic chain was collected. Neither is a
    // Java version, permission to publish, or permission to signal anything.
    Drained,
    Aborted,
    Blocked(Reason),
    ManagerGone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reason {
    GuardianLost,
    NoExclusiveWait,
    MissingReport,
}

#[derive(Default)]
struct SupervisorState {
    armed: bool,
    executed: bool,
}

#[derive(Default)]
struct GuardianState {
    registered: bool,
    cancelling: bool,
    supervisor_exit: Option<Exit>,
    reported: bool,
    uncertain: bool,
}

struct Attempt {
    id: u64,
    table: Table,
    supervisor: SupervisorState,
    guardian: GuardianState,
    verdict: Verdict,
    wait_retired: bool,
    control: Edge, // manager -> guardian: lifetime only, close = cancel
    armed: Edge,   // supervisor -> guardian
    gate: Edge,    // guardian -> supervisor: one grant, close = stop
    report: Edge,  // guardian -> manager
}

impl Attempt {
    fn new(id: u64) -> Self {
        assert_ne!(id, 0);
        Self {
            id,
            table: Table::new(id),
            supervisor: SupervisorState::default(),
            guardian: GuardianState::default(),
            verdict: Verdict::Pending,
            wait_retired: false,
            control: Edge::default(),
            armed: Edge::default(),
            gate: Edge::default(),
            report: Edge::default(),
        }
    }

    fn cancel(&mut self) {
        self.control.close();
    }

    // The only source of probe exit is an explicit event from the fixture.
    // Loss of an endpoint closes its outgoing edges, not its descendants.
    fn exit(&mut self, actor: kernel::Actor, status: Exit) {
        self.table.exit(actor, status);
        match actor {
            Manager => {
                self.verdict = Verdict::ManagerGone;
                self.control.close();
            }
            Guardian => {
                self.gate.close();
                self.report.close();
            }
            Supervisor => {
                self.armed.close();
                if self.supervisor.armed && self.table.live(Probe) {
                    self.table.parent_death_requested = true;
                }
            }
            Probe => {}
        }
    }

    fn supervisor_step(&mut self) {
        if !self.table.live(Supervisor) {
            return;
        }
        if !self.supervisor.armed {
            // Synthetic setup: no candidate code ran before registration.
            self.supervisor.armed = true;
            if !self.armed.send(self.id, Message::Armed) {
                self.exit(Supervisor, Exit::Failed);
            }
            return;
        }
        if self.gate.closed() {
            self.exit(Supervisor, Exit::Failed);
        } else if self.table.observe_probe() {
            // Non-consuming observation only. Adoption must work for zombies.
            let status = if self.supervisor.executed {
                Exit::Normal
            } else {
                Exit::Failed
            };
            self.exit(Supervisor, status);
        } else if !self.supervisor.executed {
            match self.gate.read(self.id) {
                Read::Record(Message::Grant) => self.supervisor.executed = true,
                Read::Pending => {}
                _ => self.exit(Supervisor, Exit::Failed),
            }
        }
    }

    fn guardian_wait(&mut self, role: kernel::Actor) -> Option<Exit> {
        match self.table.wait(Guardian, self.table.key(role)) {
            Wait::Terminal(status) => Some(status),
            Wait::Error(Fault::NoChild) => {
                // Never retry a lost identity, including after a foreign reap.
                self.guardian.uncertain = true;
                self.gate.close();
                self.report.close();
                None
            }
            Wait::Pending | Wait::Error(_) => None,
        }
    }

    fn guardian_step(&mut self) {
        if !self.table.live(Guardian) {
            return;
        }
        if self.guardian.uncertain {
            return;
        }
        if self.guardian.reported {
            // Separate scheduling point: even a queued receipt is insufficient
            // if the guardian crashes before its own normal terminal wait.
            self.exit(Guardian, Exit::Normal);
            return;
        }
        if self.control.closed() {
            self.guardian.cancelling = true;
            self.gate.close();
        }
        if !self.guardian.registered && !self.report.closed() {
            match self.armed.read(self.id) {
                Read::Record(Message::Armed) => {
                    self.guardian.registered = true;
                    if !self.guardian.cancelling && !self.gate.send(self.id, Message::Grant) {
                        self.guardian.cancelling = true;
                        self.gate.close();
                    }
                }
                Read::Pending => return,
                _ => {
                    // Loss before registration: no authorized probe identity.
                    self.gate.close();
                    self.report.close();
                }
            }
        }
        if self.guardian.supervisor_exit.is_none() {
            let Some(status) = self.guardian_wait(Supervisor) else {
                return;
            };
            self.guardian.supervisor_exit = Some(status);
        }
        if !self.guardian.registered {
            self.guardian.uncertain = true;
            return;
        }
        let Some(status) = self.guardian_wait(Probe) else {
            return;
        };
        let message = if !self.guardian.cancelling
            && self.guardian.supervisor_exit == Some(Exit::Normal)
            && status == Exit::Normal
        {
            Message::Drained
        } else {
            Message::Aborted
        };
        if self.report.send(self.id, message) {
            self.guardian.reported = true;
        } else {
            self.exit(Guardian, Exit::Failed);
        }
    }

    fn manager_step(&mut self) {
        if !self.table.live(Manager) || self.wait_retired {
            return;
        }
        // The terminal wait and the private, matching report are BOTH mandatory.
        // Neither a foreign reap nor a clean channel close can replace either.
        let wait = self.table.wait(Manager, self.table.key(Guardian));
        self.wait_retired = matches!(wait, Wait::Terminal(_) | Wait::Error(Fault::NoChild));
        if matches!(self.verdict, Verdict::Blocked(_)) {
            return; // Keep draining our helper, never clear a quarantine.
        }
        self.verdict = match wait {
            Wait::Terminal(Exit::Normal) => match self.report.read(self.id) {
                Read::Record(Message::Drained) if !self.control.closed() => Verdict::Drained,
                Read::Record(Message::Drained | Message::Aborted) => Verdict::Aborted,
                _ => Verdict::Blocked(Reason::MissingReport),
            },
            Wait::Terminal(Exit::Failed) => Verdict::Blocked(Reason::GuardianLost),
            Wait::Error(Fault::NoChild) => Verdict::Blocked(Reason::NoExclusiveWait),
            Wait::Pending if self.report.closed() => Verdict::Blocked(Reason::MissingReport),
            Wait::Pending | Wait::Error(_) => Verdict::Pending,
        };
        if matches!(self.verdict, Verdict::Blocked(_)) {
            self.cancel();
        }
    }

    fn step(&mut self) {
        self.supervisor_step();
        self.guardian_step();
        self.manager_step();
    }

    fn released(&self) -> bool {
        matches!(self.verdict, Verdict::Drained | Verdict::Aborted)
    }
}

// Two synthetic server slots. Neither polling nor cancellation waits on the
// other slot. No background thread, wall-clock deadline, or production locks.
#[derive(Default)]
struct Registry {
    slots: [Option<Attempt>; 2],
    last_id: u64,
    quitting: bool,
}

impl Registry {
    fn start(&mut self, slot: usize) -> Option<&mut Attempt> {
        let entry = self.slots.get_mut(slot)?;
        if self.quitting || entry.as_ref().is_some_and(|a| !a.released()) {
            return None;
        }
        self.last_id = self.last_id.checked_add(1)?;
        Some(entry.insert(Attempt::new(self.last_id)))
    }

    fn shutdown(&mut self) {
        self.quitting = true;
        for attempt in self.slots.iter_mut().flatten() {
            attempt.cancel();
        }
    }

    fn complete(&self) -> bool {
        self.quitting && self.slots.iter().flatten().all(Attempt::released)
    }
}
