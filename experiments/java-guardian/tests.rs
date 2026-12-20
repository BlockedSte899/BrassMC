use super::*;

fn check(a: &Attempt) {
    if a.supervisor.executed {
        assert!(a.supervisor.armed && a.guardian.registered);
    }
    if a.guardian.reported || a.released() {
        assert!(a.table.reaped(Supervisor) && a.table.reaped(Probe));
    }
    if a.released() {
        assert!(a.guardian.reported && a.table.reaped(Guardian));
    }
    if a.verdict == Verdict::Drained {
        assert!(a.supervisor.executed);
    }
}

fn advance(a: &mut Attempt, steps: usize) {
    for _ in 0..steps {
        a.step();
        check(a);
    }
}

fn running() -> Attempt {
    let mut a = Attempt::new(1);
    advance(&mut a, 2);
    assert!(a.supervisor.executed);
    a
}

#[test]
fn registration_precedes_exec_and_observation_is_not_reap() {
    let mut a = Attempt::new(1);
    a.supervisor_step();
    a.supervisor_step();
    assert!(!a.supervisor.executed);
    a.guardian_step();
    assert!(a.guardian.registered && !a.supervisor.executed);
    a.supervisor_step();
    a.exit(Probe, Exit::Normal);
    assert!(a.table.observe_probe());
    assert_eq!(a.table.parent(Probe), Some(Supervisor));
    let child = a.table.key(Probe);
    for foreign in [Manager, Guardian] {
        assert_eq!(a.table.wait(foreign, child), Wait::Error(Fault::NoChild));
    }
    a.supervisor_step();
    assert_eq!(a.table.parent(Probe), Some(Guardian));
    assert!(!a.table.reaped(Probe));
    a.guardian_step();
    assert_eq!(a.table.wait(Guardian, child), Wait::Error(Fault::NoChild));
    a.manager_step();
    assert_eq!(a.verdict, Verdict::Pending);
    advance(&mut a, 1);
    assert_eq!(a.verdict, Verdict::Drained);
}

#[test]
fn cancellation_before_grant_and_with_a_queued_grant() {
    for steps in 0..=1 {
        let mut a = Attempt::new(2);
        advance(&mut a, steps);
        a.cancel();
        a.guardian_step(); // cancellation observed before consuming the grant
        advance(&mut a, 4);
        assert!(!a.supervisor.executed);
        assert!(a.table.parent_death_requested);
        assert!(a.table.live(Probe) && !a.released());
        a.exit(Probe, Exit::Failed);
        advance(&mut a, 3);
        assert_eq!(a.verdict, Verdict::Aborted);
    }
}

#[test]
fn late_cancel_does_not_publish_even_with_normal_report_queued() {
    let mut a = running();
    a.exit(Probe, Exit::Normal);
    advance(&mut a, 1);
    assert!(a.guardian.reported);
    a.cancel();
    advance(&mut a, 2);
    assert_eq!(a.verdict, Verdict::Aborted);
}

#[test]
fn supervisor_loss_after_arm_adopts_live_or_zombie_without_inventing_exit() {
    for terminal in [false, true] {
        let mut a = running();
        if terminal {
            a.exit(Probe, Exit::Normal);
        }
        a.exit(Supervisor, Exit::Failed);
        assert_eq!(a.table.parent(Probe), Some(Guardian));
        advance(&mut a, 16);
        if !terminal {
            assert!(a.table.parent_death_requested);
            assert!(a.table.live(Probe) && !a.guardian.reported);
            assert_eq!(a.verdict, Verdict::Pending);
            a.exit(Probe, Exit::Failed);
            advance(&mut a, 3);
        }
        assert_eq!(a.verdict, Verdict::Aborted);
    }
}

#[test]
fn death_either_side_of_registration_is_distinct() {
    for sent in [false, true] {
        let mut a = Attempt::new(3);
        if sent {
            a.supervisor_step();
        }
        a.exit(Supervisor, Exit::Failed);
        a.exit(Probe, Exit::Failed);
        advance(&mut a, 4);
        assert!(!a.supervisor.executed);
        assert!(a.table.reaped(Supervisor));
        if sent {
            assert_eq!(a.verdict, Verdict::Aborted);
        } else {
            assert_eq!(a.verdict, Verdict::Blocked(Reason::MissingReport));
            assert!(!a.table.reaped(Probe) && !a.guardian.reported);
        }
    }
}

#[test]
fn guardian_loss_always_quarantines_even_after_report() {
    for stage in 0..=3 {
        let mut a = Attempt::new(4);
        advance(&mut a, stage.min(2));
        if stage == 3 {
            a.exit(Probe, Exit::Normal);
            advance(&mut a, 1);
            assert!(a.guardian.reported);
        }
        a.exit(Guardian, Exit::Failed);
        advance(&mut a, 5);
        if a.table.live(Probe) {
            assert_eq!(a.table.parent(Probe), None);
            a.exit(Probe, Exit::Failed);
        }
        advance(&mut a, 5);
        assert_eq!(a.verdict, Verdict::Blocked(Reason::GuardianLost));
        assert!(a.table.reaped(Guardian));
        assert_eq!(a.table.reaped(Probe), stage == 3);
    }
}

#[test]
fn manager_loss_stops_the_attempt_but_cannot_claim_manager_cleanup() {
    let mut a = running();
    a.exit(Manager, Exit::Failed);
    advance(&mut a, 8);
    assert!(a.guardian.cancelling && a.table.parent_death_requested);
    assert!(!a.guardian.reported && a.table.live(Probe));
    a.exit(Probe, Exit::Failed);
    advance(&mut a, 3);
    assert!(a.table.reaped(Probe) && a.table.reaped(Supervisor));
    assert!(!a.table.live(Guardian) && !a.table.reaped(Guardian));
    assert_eq!(a.verdict, Verdict::ManagerGone);
}

#[test]
fn denied_or_interrupted_wait_never_counts_as_success() {
    for fault in [Fault::Denied, Fault::Interrupted] {
        let mut a = running();
        a.table.fault = Some(fault);
        a.exit(Probe, Exit::Normal);
        advance(&mut a, 16);
        assert!(!a.guardian.reported && !a.table.reaped(Probe));
        assert_eq!(a.verdict, Verdict::Pending);
        a.table.fault = None;
        advance(&mut a, 3);
        assert_eq!(a.verdict, Verdict::Drained);
    }
}

#[test]
fn foreign_reap_at_either_boundary_is_not_our_receipt() {
    let mut a = running();
    a.exit(Probe, Exit::Normal);
    a.supervisor_step();
    // Negative injection: another waiter inside the guardian breaks exclusivity.
    assert_eq!(
        a.table.wait(Guardian, a.table.key(Probe)),
        Wait::Terminal(Exit::Normal)
    );
    advance(&mut a, 4);
    assert!(a.guardian.uncertain && !a.guardian.reported);
    assert_eq!(a.verdict, Verdict::Blocked(Reason::MissingReport));

    let mut b = running();
    b.exit(Probe, Exit::Normal);
    advance(&mut b, 1);
    b.guardian_step();
    assert_eq!(
        b.table.wait(Manager, b.table.key(Guardian)),
        Wait::Terminal(Exit::Normal)
    );
    advance(&mut b, 4);
    assert_eq!(b.verdict, Verdict::Blocked(Reason::NoExclusiveWait));
}

#[test]
fn ipc_is_single_use_exact_length_versioned_and_attempt_bound() {
    for invalid in [&[][..], &[0; 11], &[0; 13], &[0; 4096]] {
        let mut edge = Edge::default();
        assert!(!edge.offer(invalid));
        assert_eq!(edge.read(1), Read::Invalid);
    }
    for invalid in [
        b"JG\x02\x01\0\0\0\0\0\0\0\x01",
        b"JG\x01\xff\0\0\0\0\0\0\0\x01",
    ] {
        let mut edge = Edge::default();
        assert!(edge.offer(invalid));
        assert_eq!(edge.read(1), Read::Invalid);
    }
    let mut edge = Edge::default();
    assert!(edge.send(1, Message::Grant));
    assert!(!edge.send(1, Message::Grant)); // no overwrite on full
    assert_eq!(edge.read(1), Read::Invalid);
    let mut edge = Edge::default();
    assert!(edge.send(1, Message::Armed));
    assert_eq!(edge.read(2), Read::Invalid);
    assert!(!edge.send(2, Message::Armed)); // drained is not reusable
}

#[test]
fn corrupt_or_missing_receipt_cannot_release_target() {
    for record in [None, Some((1, Message::Grant)), Some((2, Message::Drained))] {
        let mut a = running();
        a.exit(Probe, Exit::Normal);
        advance(&mut a, 1);
        a.report = Edge::default(); // fault between report and guardian exit
        if let Some((id, message)) = record {
            assert!(a.report.send(id, message));
        }
        advance(&mut a, 3);
        assert_eq!(a.verdict, Verdict::Blocked(Reason::MissingReport));
    }
}

#[test]
fn stale_registration_and_early_final_record_do_not_authorize_anything() {
    let mut a = Attempt::new(10);
    assert!(a.armed.send(9, Message::Armed));
    a.guardian_step();
    advance(&mut a, 4);
    assert!(!a.supervisor.executed && !a.guardian.registered);
    assert_eq!(a.verdict, Verdict::Blocked(Reason::MissingReport));

    let mut b = running();
    assert!(b.report.send(b.id, Message::Drained));
    advance(&mut b, 4);
    assert_eq!(b.verdict, Verdict::Pending);
    b.exit(Probe, Exit::Normal);
    advance(&mut b, 4);
    assert_eq!(b.verdict, Verdict::Blocked(Reason::GuardianLost));
}

#[test]
fn simultaneous_manager_and_guardian_loss_has_no_recovery_by_key() {
    let mut a = running();
    a.exit(Manager, Exit::Failed);
    a.exit(Guardian, Exit::Failed);
    advance(&mut a, 3);
    assert_eq!(a.table.parent(Probe), None);
    a.exit(Probe, Exit::Failed);
    let key = a.table.key(Probe);
    for caller in [Manager, Guardian, Supervisor] {
        assert_eq!(a.table.wait(caller, key), Wait::Error(Fault::NoChild));
    }
    assert!(!a.table.reaped(Probe) && !a.released());
}

#[test]
fn stuck_target_does_not_block_other_attempts_or_allow_shutdown_success() {
    let mut registry = Registry::default();
    let a = registry.start(0).unwrap();
    advance(a, 2);
    a.cancel();
    advance(a, 32);
    assert!(a.table.live(Probe));
    assert!(registry.start(0).is_none());
    let b = registry.start(1).unwrap();
    advance(b, 2);
    let old = b.table.key(Probe);
    b.exit(Probe, Exit::Normal);
    advance(b, 3);
    assert_eq!(b.verdict, Verdict::Drained);
    let next = registry.start(1).unwrap();
    advance(next, 2);
    next.exit(Probe, Exit::Normal);
    next.supervisor_step();
    assert_eq!(next.table.wait(Guardian, old), Wait::Error(Fault::NoChild));
    advance(next, 3);
    assert_eq!(next.verdict, Verdict::Drained);
    registry.shutdown();
    assert!(registry.start(1).is_none());
    assert!(!registry.complete());
    let a = registry.slots[0].as_mut().unwrap();
    a.exit(Probe, Exit::Failed);
    advance(a, 3);
    assert!(registry.complete());
}

#[test]
fn lost_guardian_retains_slot_across_shutdown() {
    let mut registry = Registry::default();
    let a = registry.start(0).unwrap();
    advance(a, 2);
    a.exit(Guardian, Exit::Failed);
    advance(a, 4);
    assert!(registry.start(0).is_none());
    assert!(registry.start(1).is_some());
    registry.shutdown();
    for attempt in registry.slots.iter_mut().flatten() {
        advance(attempt, 3);
        attempt.exit(Probe, Exit::Failed);
        advance(attempt, 8);
    }
    assert!(registry.slots[1].as_ref().unwrap().released());
    assert!(!registry.complete());
}

#[test]
fn bounded_interleavings_never_release_live_or_uncollected_chain() {
    // All 8^5 five-event prefixes, then a fixed drain window. No fairness or
    // eventual exit assumption. Disabled transitions are stutters.
    for mut schedule in 0..8usize.pow(5) {
        let mut a = Attempt::new(1);
        let mut guardian_lost = false;
        for _ in 0..5 {
            match schedule % 8 {
                0 => a.supervisor_step(),
                1 => a.guardian_step(),
                2 => a.manager_step(),
                3 => a.cancel(),
                4 if a.table.live(Probe) => a.exit(Probe, Exit::Normal),
                5 if a.table.live(Supervisor) => a.exit(Supervisor, Exit::Failed),
                6 if a.table.live(Guardian) => {
                    guardian_lost = true;
                    a.exit(Guardian, Exit::Failed);
                }
                7 if a.table.live(Manager) => a.exit(Manager, Exit::Failed),
                _ => {}
            }
            schedule /= 8;
            check(&a);
            assert!(!guardian_lost || !a.released());
        }
        advance(&mut a, 5);
        assert!(!guardian_lost || !a.released());
    }
}
