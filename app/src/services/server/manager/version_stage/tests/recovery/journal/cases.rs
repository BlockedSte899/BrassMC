use super::super::{admits, snapshot, Barrier, Entry, Request, Selection};
use super::*;
use std::fs;

fn image(phase: Phase) -> Image {
    let mut image = snapshot(phase, phase != Phase::Prepared, phase == Phase::Committed);
    image.receipt = None; // only the journal may fill this in
    image
}

fn prefix(attempt: &mut Attempt, count: usize) -> Journal {
    let mut journal = attempt.start().unwrap();
    for &phase in &PHASES[..count] {
        journal.record(phase, Fault::None).unwrap();
    }
    journal
}

fn held(decision: Decision, reason: Hold) {
    assert_eq!(decision, Err(reason));
    for request in [Request::LaunchOld, Request::LaunchNew, Request::Retry] {
        assert!(!admits(decision, request));
    }
}

// Independent v1 oracle: printf '%s' "$raw" | sha256sum for the four
// EXPECTED byte literals in recovery.rs (no trailing newline or JSON rewrite).
const V1_DIGESTS: [(usize, &[u8; 64]); 4] = [
    (
        40,
        b"b509155c9665e512b1b7313e7523a5d49f5b20e4a1a011653f5fc28b023f6231",
    ),
    (
        112,
        b"f1255f663e4983346f845b312e4dc599c8ac0c64b08d05ba3e15e2fa8256ed62",
    ),
    (
        184,
        b"1b6b661832826e9d009e7868ea5d8b3fff3101f49ffeef3f25ec11f744436f9e",
    ),
    (
        256,
        b"0bc55aaa8c721ac35a10f58bdafab620fdd6fb7f03c8927199d0bb1142ef02dc",
    ),
];

fn format_controls() {
    let mut bytes = Vec::new();
    for (index, phase) in PHASES.into_iter().enumerate() {
        let block = frame(EXPECTED, phase);
        assert_eq!(
            &block[..8],
            &[b'Z', b'M', b'C', b'J', 1, index as u8 + 1, 0, 0]
        );
        for (offset, number) in [
            (8, 42_u64),
            (16, 1),
            (24, 2),
            (32, 3),
            (104, 4),
            (176, 5),
            (248, 6),
        ] {
            assert_eq!(&block[offset..offset + 8], &number.to_le_bytes());
        }
        for (offset, digest) in V1_DIGESTS {
            assert_eq!(&block[offset..offset + 64], digest);
        }
        bytes.extend(block);
        assert_eq!(verify(&bytes, None), Err(Hold::UntrustedReceipt));
        for witness in PHASES {
            let expected = if witness == phase {
                Ok(phase)
            } else {
                Err(Hold::UntrustedReceipt)
            };
            assert_eq!(verify(&bytes, Some(witness)), expected);
        }
    }
    assert_eq!(bytes.len(), LIMIT);
    // Every strict cut (including complete earlier frames), and one bit
    // changed at every byte offset, against a committed high-water mark.
    let reject = |raw: &[u8]| {
        assert_eq!(
            verify(raw, Some(Phase::Committed)),
            Err(Hold::UntrustedReceipt)
        );
    };
    for i in 0..LIMIT {
        reject(&bytes[..i]);
        bytes[i] ^= 1;
        reject(&bytes);
        bytes[i] ^= 1;
    }
    bytes.push(0);
    reject(&bytes);
}

fn inspections() {
    use Selection::{NewCommitted, OldPublished, OldStaged};
    for (index, phase) in PHASES.into_iter().enumerate() {
        let base = image(phase);
        let mut attempt = Attempt::new();
        let before = attempt.fixture.metadata();
        let mut journal = prefix(&mut attempt, index + 1);
        let saved = fs::read(attempt.fixture.dir.join(LEAF)).unwrap();
        let expected = Ok([OldStaged, OldPublished, NewCommitted][index]);
        for _ in 0..2 {
            let decision = journal.inspect(base);
            assert_eq!(decision, expected);
            assert!(!admits(decision, Request::Retry));
        }
        for next in PHASES {
            assert_eq!(journal.record(next, Fault::None), Err(Failure::Refused));
        }
        // No transition began: refusing a sealed writer preserves its witness.
        assert_eq!(journal.witnessed, Some(phase));
        assert_eq!(journal.inspect(base), expected);
        drop(journal);
        assert!(matches!(attempt.start(), Err(Failure::Refused)));
        assert_eq!(fs::read(attempt.fixture.dir.join(LEAF)).unwrap(), saved);
        assert_eq!(verify(&saved, None), Err(Hold::UntrustedReceipt));
        attempt.fixture.unchanged(&before);

        let other = PHASES[(index + 1) % 3];
        let drift = if phase == Phase::Committed {
            Hold::Contradiction
        } else {
            Hold::ReceiptBehind
        };
        for (observation, reason) in [
            (
                Image {
                    barrier: Barrier::Outstanding,
                    ..base
                },
                Hold::Outstanding,
            ),
            (
                Image {
                    barrier: Barrier::DurabilityUnknown,
                    ..base
                },
                Hold::DurabilityUnknown,
            ),
            (
                Image {
                    server: None,
                    ..base
                },
                Hold::WrongServer,
            ),
            (
                Image {
                    metadata: Entry::Unknown,
                    ..base
                },
                Hold::MetadataConflict,
            ),
            (
                Image {
                    receipt: Some((EXPECTED, other)),
                    ..base
                },
                Hold::UntrustedReceipt,
            ),
            (image(other), drift),
        ] {
            let mut attempt = Attempt::new();
            let mut journal = prefix(&mut attempt, index + 1);
            held(journal.inspect(observation), reason);
            // A later, more optimistic image cannot clear quarantine.
            held(journal.inspect(base), Hold::UntrustedReceipt);
            assert_eq!(journal.record(other, Fault::None), Err(Failure::Refused));
        }
    }
}

fn illegal_transitions() {
    for (index, next) in PHASES.into_iter().enumerate() {
        for wrong in PHASES {
            if wrong == next {
                continue;
            }
            let mut attempt = Attempt::new();
            let mut journal = prefix(&mut attempt, index);
            let path = attempt.fixture.dir.join(LEAF);
            let saved = fs::read(&path).unwrap();
            assert_eq!(journal.record(wrong, Fault::None), Err(Failure::Refused));
            assert_eq!(journal.record(next, Fault::None), Err(Failure::Refused));
            held(journal.inspect(image(next)), Hold::UntrustedReceipt);
            assert_eq!(fs::read(path).unwrap(), saved);
        }
    }
}

fn transition_faults() {
    let mut counts = [0; 3];
    for (index, phase) in PHASES.into_iter().enumerate() {
        for fault in [
            Fault::Write(0),
            Fault::Write(1),
            Fault::Write(FRAME / 2),
            Fault::Write(FRAME - 1),
            Fault::Write(FRAME),
            Fault::Sync,
            Fault::LostAck,
            Fault::ReadbackIo,
            Fault::CorruptReadback,
        ] {
            let mut attempt = Attempt::new();
            let before = attempt.fixture.metadata();
            let path = attempt.fixture.dir.join(LEAF);
            let mut journal = prefix(&mut attempt, index);
            let mut expected = fs::read(&path).unwrap();
            assert_eq!(expected.len(), index * FRAME);
            let written = match fault {
                Fault::Write(n) => n,
                _ => FRAME,
            };
            expected.extend_from_slice(&frame(EXPECTED, phase)[..written]);
            let failure = match fault {
                Fault::CorruptReadback => Failure::InvalidReadback,
                _ => Failure::Injected(fault),
            };
            assert_eq!(journal.record(phase, fault), Err(failure));
            assert_eq!(fs::read(&path).unwrap(), expected);
            // Even a byte-perfect old or new prefix cannot settle the attempt.
            assert!(journal.sealed);
            assert_eq!(journal.witnessed, None);
            assert_eq!(journal.record(phase, Fault::None), Err(Failure::Refused));
            for possible in PHASES {
                held(journal.inspect(image(possible)), Hold::UntrustedReceipt);
            }
            assert_eq!(journal.witnessed, None);
            drop(journal);
            assert!(matches!(attempt.start(), Err(Failure::Refused)));
            assert_eq!(fs::read(&path).unwrap(), expected);
            attempt.fixture.unchanged(&before);
            counts[index] += 1;
        }
    }
    assert_eq!(counts, [9, 9, 9]);
}

fn untrusted_files() {
    let prepared = frame(EXPECTED, Phase::Prepared);
    let published = frame(EXPECTED, Phase::Published);
    let committed = frame(EXPECTED, Phase::Committed);
    for foreign in [b"foreign\0data".to_vec(), prepared.clone()] {
        let mut attempt = Attempt::new();
        let before = attempt.fixture.metadata();
        let path = attempt.fixture.dir.join(LEAF);
        let moved = attempt.fixture.dir.join("retained");
        fs::write(&path, &foreign).unwrap();
        assert!(matches!(
            attempt.start(),
            Err(Failure::Io(io::ErrorKind::AlreadyExists))
        ));
        assert_eq!(fs::read(&path).unwrap(), foreign);
        fs::rename(&path, &moved).unwrap();
        assert!(matches!(attempt.start(), Err(Failure::Refused)));
        assert_eq!(fs::read(moved).unwrap(), foreign);
        attempt.fixture.unchanged(&before);
    }

    let wrong = frame(
        Binding {
            operation: 43,
            ..EXPECTED
        },
        Phase::Published,
    );
    for bad in [
        vec![],
        prepared.clone(),
        [prepared.clone(), prepared.clone()].concat(),
        [published.clone(), prepared.clone()].concat(),
        [prepared.clone(), committed.clone()].concat(),
        [prepared.clone(), wrong].concat(),
        [prepared, published, committed].concat(),
        vec![0xff; LIMIT * 4],
    ] {
        for advance in [false, true] {
            let mut attempt = Attempt::new();
            let before = attempt.fixture.metadata();
            let mut journal = prefix(&mut attempt, 2);
            let path = attempt.fixture.dir.join(LEAF);
            // Test harness mutates only its own synthetic journal, between calls.
            fs::write(&path, &bad).unwrap();
            assert_eq!(
                bounded(&mut journal.file).unwrap().len(),
                bad.len().min(LIMIT + 1)
            );
            if advance {
                assert_eq!(
                    journal.record(Phase::Committed, Fault::None),
                    Err(Failure::InvalidPrefix)
                );
            }
            held(
                journal.inspect(image(Phase::Published)),
                Hold::UntrustedReceipt,
            );
            assert_eq!(
                journal.record(Phase::Committed, Fault::None),
                Err(Failure::Refused)
            );
            assert_eq!(fs::read(path).unwrap(), bad);
            attempt.fixture.unchanged(&before);
        }
    }
}

pub(super) fn run() {
    format_controls();
    inspections();
    illegal_transitions();
    transition_faults();
    untrusted_files();
}
