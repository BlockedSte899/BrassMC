//! Synthetic process table. Parentage, adoption of live *and zombie* probes,
//! and terminal wait semantics here are assumptions to test against Linux,
//! not observations of Linux. No process creation or signalling.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Actor {
    Manager,
    Guardian,
    Supervisor,
    Probe,
}

use Actor::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Exit {
    Normal,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Live,
    Zombie(Exit),
    Reaped,
}

// One incarnation per role per attempt. A key is not a PID and cannot be
// resolved from one. A new attempt gets a different table and key space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Key {
    attempt: u64,
    role: Actor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Fault {
    Interrupted,
    Denied,
    NoChild,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Wait {
    Pending,
    Error(Fault),
    Terminal(Exit),
}

pub(super) struct Table {
    attempt: u64,
    states: [State; 4],
    pub(super) parent_death_requested: bool,
    pub(super) fault: Option<Fault>,
}

impl Table {
    // Begin just after creation, with the probe still behind the exec gate.
    pub(super) fn new(attempt: u64) -> Self {
        Self {
            attempt,
            states: [State::Live; 4],
            parent_death_requested: false,
            fault: None,
        }
    }

    pub(super) fn key(&self, role: Actor) -> Key {
        Key {
            attempt: self.attempt,
            role,
        }
    }

    pub(super) fn live(&self, role: Actor) -> bool {
        self.states[role as usize] == State::Live
    }

    pub(super) fn reaped(&self, role: Actor) -> bool {
        self.states[role as usize] == State::Reaped
    }

    pub(super) fn exit(&mut self, role: Actor, status: Exit) {
        assert!(self.live(role), "duplicate synthetic exit");
        self.states[role as usize] = State::Zombie(status);
    }

    pub(super) fn parent(&self, role: Actor) -> Option<Actor> {
        match role {
            Guardian if self.live(Manager) => Some(Manager),
            Supervisor if self.live(Guardian) => Some(Guardian),
            Probe if self.live(Supervisor) => Some(Supervisor),
            Probe if self.live(Guardian) => Some(Guardian),
            _ => None, // external adopter: no authority in this model
        }
    }

    // Supervisor observes but NEVER consumes the probe status. Only the
    // guardian attempts that wait, after the supervisor has exited.
    pub(super) fn observe_probe(&self) -> bool {
        self.parent(Probe) == Some(Supervisor)
            && matches!(self.states[Probe as usize], State::Zombie(_))
    }

    pub(super) fn wait(&mut self, caller: Actor, target: Key) -> Wait {
        if target.attempt != self.attempt || self.parent(target.role) != Some(caller) {
            return Wait::Error(Fault::NoChild);
        }
        if let Some(fault) = self.fault {
            return Wait::Error(fault);
        }
        let state = &mut self.states[target.role as usize];
        match *state {
            State::Live => Wait::Pending,
            State::Reaped => Wait::Error(Fault::NoChild),
            State::Zombie(status) => {
                *state = State::Reaped;
                Wait::Terminal(status)
            }
        }
    }
}
