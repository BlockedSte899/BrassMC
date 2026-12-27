//! Read-only recovery model for ONE known outstanding transaction. The
//! separate journal fixture exercises bytes, not restart discovery or CAS.
use super::{Fixture, ID};
use crate::services::server::{process::ProcessManager, runtime};
use std::fs;

mod journal;

// Symbolic, independently trusted facts. For a runtime, bytes stand for the
// entire verified tree manifest. For metadata they are the exact raw image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Object {
    identity: u64,
    bytes: &'static [u8],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Binding {
    operation: u64,
    server: (u64, u64), // configured parent and server directory
    previous: Object,
    candidate: Object,
    before: Object,
    after: Object,
}

const EXPECTED: Binding = Binding {
    operation: 42,
    server: (1, 2),
    previous: Object {
        identity: 3,
        bytes: b"old/server.jar:original",
    },
    candidate: Object {
        identity: 4,
        bytes: b"new/server.jar:candidate",
    },
    before: Object {
        identity: 5,
        bytes: br#"{"id":"fixture","jar":"old/server.jar","extra":{"keep":1}}"#,
    },
    after: Object {
        identity: 6,
        bytes: br#"{"id":"fixture","jar":"new/server.jar","extra":{"keep":1}}"#,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Entry {
    Absent,
    Unknown,
    Seen(Object),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Prepared,
    Published,
    Committed,
}

// Independent input, never inferred from a pathname, a return code, a
// cancellation request, a lost worker or the contents of the receipt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Barrier {
    Outstanding,
    DurabilityUnknown,
    Settled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Image {
    barrier: Barrier,
    receipt: Option<(Binding, Phase)>,
    server: Option<(u64, u64)>,
    previous: Entry,
    staging: Entry,
    published: Entry,
    metadata: Entry,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hold {
    Outstanding,
    DurabilityUnknown,
    WrongLease,
    WrongServer,
    UntrustedReceipt,
    PreviousRuntime,
    CandidatePlacement,
    MetadataConflict,
    ReceiptBehind,
    Contradiction,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Selection {
    OldStaged,
    OldPublished,
    NewCommitted,
}

type Decision = Result<Selection, Hold>;

fn reconcile(image: &Image) -> Decision {
    use Entry::{Absent, Seen};
    use Phase::{Committed, Prepared, Published};
    match image.barrier {
        Barrier::Outstanding => return Err(Hold::Outstanding),
        Barrier::DurabilityUnknown => return Err(Hold::DurabilityUnknown),
        Barrier::Settled => {}
    }
    if image.server != Some(EXPECTED.server) {
        return Err(Hold::WrongServer);
    }
    let (binding, phase) = image.receipt.ok_or(Hold::UntrustedReceipt)?;
    if binding != EXPECTED {
        return Err(Hold::UntrustedReceipt);
    }
    if image.previous != Seen(EXPECTED.previous) {
        return Err(Hold::PreviousRuntime);
    }
    // Unknown is not absence. Neither name may have a foreign occupant.
    let published = match (image.staging, image.published) {
        (Seen(obj), Absent) if obj == EXPECTED.candidate => false,
        (Absent, Seen(obj)) if obj == EXPECTED.candidate => true,
        _ => return Err(Hold::CandidatePlacement),
    };
    let switched = match image.metadata {
        Seen(obj) if obj == EXPECTED.before => false,
        Seen(obj) if obj == EXPECTED.after => true,
        _ => return Err(Hold::MetadataConflict),
    };
    match (phase, published, switched) {
        (Prepared, false, false) => Ok(Selection::OldStaged),
        (Published, true, false) => Ok(Selection::OldPublished),
        (Committed, true, true) => Ok(Selection::NewCommitted),
        // A crash can leave a receipt one operation behind. Do not repair
        // it, silently retry, or claim that a visible switch never happened.
        (Prepared, true, false) | (Published, true, true) => Err(Hold::ReceiptBehind),
        _ => Err(Hold::Contradiction),
    }
}

// Hypothetical admission only, not a Start permit. No observation revives
// the consumed confirmation or authorizes another attempt.
enum Request {
    LaunchOld,
    LaunchNew,
    Retry,
}

fn admits(decision: Decision, request: Request) -> bool {
    matches!(
        (decision, request),
        (
            Ok(Selection::OldStaged | Selection::OldPublished),
            Request::LaunchOld
        ) | (Ok(Selection::NewCommitted), Request::LaunchNew)
    )
}

fn snapshot(phase: Phase, published: bool, switched: bool) -> Image {
    use Entry::{Absent, Seen};
    let candidate = Seen(EXPECTED.candidate);
    Image {
        barrier: Barrier::Settled,
        receipt: Some((EXPECTED, phase)),
        server: Some(EXPECTED.server),
        previous: Seen(EXPECTED.previous),
        staging: if published { Absent } else { candidate },
        published: if published { candidate } else { Absent },
        metadata: Seen(if switched {
            EXPECTED.after
        } else {
            EXPECTED.before
        }),
    }
}

fn check(image: &Image, expected: Decision) {
    let saved = *image;
    // Recovery has no mutable input, repair callback or cached prior result.
    for _ in 0..2 {
        let actual = reconcile(image);
        assert_eq!(actual, expected, "{image:?}");
        assert!(!admits(actual, Request::Retry));
        let launches = (
            admits(actual, Request::LaunchOld),
            admits(actual, Request::LaunchNew),
        );
        assert_eq!(
            launches,
            match expected {
                Ok(Selection::OldStaged | Selection::OldPublished) => (true, false),
                Ok(Selection::NewCommitted) => (false, true),
                Err(_) => (false, false),
            }
        );
        assert_eq!(*image, saved);
    }
}

fn crash_boundaries() {
    use Hold::{Contradiction, ReceiptBehind};
    use Phase::{Committed, Prepared, Published};
    use Selection::{NewCommitted, OldPublished, OldStaged};

    // Independent oracle. Columns: staged/old, staged/new, published/old,
    // published/new. Include impossible orders and both sides of a lost ack.
    let rows = [
        (
            Prepared,
            [
                Ok(OldStaged),
                Err(Contradiction),
                Err(ReceiptBehind),
                Err(Contradiction),
            ],
        ),
        (
            Published,
            [
                Err(Contradiction),
                Err(Contradiction),
                Ok(OldPublished),
                Err(ReceiptBehind),
            ],
        ),
        (
            Committed,
            [
                Err(Contradiction),
                Err(Contradiction),
                Err(Contradiction),
                Ok(NewCommitted),
            ],
        ),
    ];
    let mut counts = [0; 3];
    for (phase, outcomes) in rows {
        let columns = [(false, false), (false, true), (true, false), (true, true)];
        for ((published, switched), outcome) in columns.into_iter().zip(outcomes) {
            let mut image = snapshot(phase, published, switched);
            for (index, (barrier, expected)) in [
                (Barrier::Outstanding, Err(Hold::Outstanding)),
                (Barrier::DurabilityUnknown, Err(Hold::DurabilityUnknown)),
                (Barrier::Settled, outcome),
            ]
            .into_iter()
            .enumerate()
            {
                image.barrier = barrier;
                check(&image, expected);
                counts[index] += 1;
            }
        }
    }
    assert_eq!(counts, [12, 12, 12]);
}

fn conflicts() {
    use Entry::{Absent, Seen, Unknown};
    use Hold::{
        CandidatePlacement, MetadataConflict, PreviousRuntime, UntrustedReceipt, WrongServer,
    };
    let mut counts = [0; 3];
    for (index, phase) in [Phase::Prepared, Phase::Published, Phase::Committed]
        .into_iter()
        .enumerate()
    {
        let base = snapshot(phase, phase != Phase::Prepared, phase == Phase::Committed);
        let mut reject = |image: Image, reason| {
            check(&image, Err(reason));
            counts[index] += 1;
        };
        // No receipt for an independently known transaction is not "clean".
        reject(
            Image {
                receipt: None,
                ..base
            },
            UntrustedReceipt,
        );
        for binding in [
            Binding {
                operation: 43,
                ..EXPECTED
            },
            Binding {
                server: (1, 99),
                ..EXPECTED
            },
            Binding {
                previous: EXPECTED.candidate,
                ..EXPECTED
            },
            Binding {
                candidate: EXPECTED.previous,
                ..EXPECTED
            },
            Binding {
                before: EXPECTED.after,
                ..EXPECTED
            },
            Binding {
                after: EXPECTED.before,
                ..EXPECTED
            },
        ] {
            reject(
                Image {
                    receipt: Some((binding, phase)),
                    ..base
                },
                UntrustedReceipt,
            );
        }
        for server in [None, Some((99, 2)), Some((1, 99))] {
            reject(Image { server, ..base }, WrongServer);
        }

        let meta = if phase == Phase::Committed {
            EXPECTED.after
        } else {
            EXPECTED.before
        };
        for (object, reason) in [
            (EXPECTED.previous, PreviousRuntime),
            (EXPECTED.candidate, CandidatePlacement),
            (meta, MetadataConflict),
        ] {
            for entry in [
                Absent,
                Unknown,
                Seen(Object {
                    identity: 0,
                    ..object
                }), // bytes without usable identity
                Seen(Object {
                    identity: 99,
                    ..object
                }), // byte-identical substitution
                Seen(Object {
                    bytes: b"foreign",
                    ..object
                }), // same ID, different bytes
            ] {
                let mut image = base;
                match reason {
                    PreviousRuntime => image.previous = entry,
                    CandidatePlacement if phase == Phase::Prepared => image.staging = entry,
                    CandidatePlacement => image.published = entry,
                    MetadataConflict => image.metadata = entry,
                    _ => unreachable!(),
                }
                reject(image, reason);
            }
        }
        for occupant in [
            Unknown,
            Seen(EXPECTED.candidate),
            Seen(Object {
                identity: 99,
                bytes: b"user data",
            }),
        ] {
            let mut image = base;
            if phase == Phase::Prepared {
                image.published = occupant;
            } else {
                image.staging = occupant;
            }
            reject(image, CandidatePlacement);
        }
        // Change only an unknown nested field; the apparent launch path agrees.
        let bytes: &[u8] = if phase == Phase::Committed {
            br#"{"id":"fixture","jar":"new/server.jar","extra":{"keep":2}}"#
        } else {
            br#"{"id":"fixture","jar":"old/server.jar","extra":{"keep":2}}"#
        };
        reject(
            Image {
                metadata: Seen(Object { bytes, ..meta }),
                ..base
            },
            MetadataConflict,
        );
    }
    assert_eq!(counts, [29, 29, 29]);
}

// Separate process-local control. A real pin can be retained in this test;
// neither that pin nor the manager's busy bit would survive a real crash.
fn inspect_reserved(
    fixture: &Fixture,
    pm: &ProcessManager,
    lease: &runtime::Reservation,
    original: &runtime::ExactDirectory,
    image: &Image,
) -> Decision {
    if !lease.authorizes_control(pm, ID)
        || lease.directory() != original
        || original.recheck(&fixture.settings, ID).is_err()
    {
        return Err(Hold::WrongLease);
    }
    reconcile(image)
}

async fn admission() {
    let f = Fixture::new();
    let before = f.metadata();
    let foreign = f.dir.join(".runtime-foreign");
    fs::create_dir(&foreign).unwrap();
    fs::write(foreign.join("user"), b"\0foreign\xff").unwrap();
    let foreign_pin = super::pin(&foreign).unwrap();
    let original = runtime::ExactDirectory::open(&f.settings, ID).unwrap();
    let pm = ProcessManager::default();
    *pm.configuration.try_lock().unwrap() = Some(f.settings.servers_dir());
    let lease = runtime::reserve(&pm, &f.settings, ID, true).await.unwrap();
    let other = Fixture::new();
    let other_pm = ProcessManager::default();
    let different = runtime::ExactDirectory::open(&other.settings, ID).unwrap();
    let committed = snapshot(Phase::Committed, true, true);
    let uncertain = snapshot(Phase::Published, true, true);
    let mut checked = 0;
    for (fixture, manager, directory, image, expected) in [
        (&f, &pm, &original, &committed, Ok(Selection::NewCommitted)),
        (&f, &pm, &original, &uncertain, Err(Hold::ReceiptBehind)),
        (&f, &pm, &different, &committed, Err(Hold::WrongLease)),
        (&f, &other_pm, &original, &committed, Err(Hold::WrongLease)),
        (&other, &pm, &original, &committed, Err(Hold::WrongLease)),
    ] {
        let result = inspect_reserved(fixture, manager, &lease, directory, image);
        assert_eq!(result, expected);
        assert!(!admits(result, Request::Retry));
        if result.is_err() {
            assert!(!admits(result, Request::LaunchOld));
            assert!(!admits(result, Request::LaunchNew));
        }
        assert!(pm.busy(ID));
        for stopped in [false, true] {
            assert!(runtime::reserve(&pm, &f.settings, ID, stopped)
                .await
                .is_err());
        }
        f.unchanged(&before);
        other.unchanged(&before);
        assert_eq!(super::pin(&foreign).unwrap(), foreign_pin);
        assert_eq!(fs::read(foreign.join("user")).unwrap(), b"\0foreign\xff");
        checked += 1;
    }
    assert_eq!(checked, 5);
    drop(lease);
    assert!(!pm.busy(ID));
}

#[cfg_attr(target_os = "linux", test)]
pub(super) fn recovery_matrix() {
    crash_boundaries();
    conflicts();
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(admission());
    journal::exercise();
}
