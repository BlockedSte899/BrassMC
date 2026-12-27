//! Synthetic, single-writer journal. Only the creator holds the witness and
//! open file. Never reconstruct ownership or a retry permit from disk bytes.
use super::{reconcile, Binding, Decision, Fixture, Hold, Image, Phase, EXPECTED};
use crate::services::server::core_change::hash;
use std::{
    fs::File,
    io::{self, Read, Seek, Write},
};

const LEAF: &str = "fixture.journal";
const FRAME: usize = 320;
const LIMIT: usize = 3 * FRAME;
const PHASES: [Phase; 3] = [Phase::Prepared, Phase::Published, Phase::Committed];

// Canonical v1: no input-dependent allocation, paths, optional fields or
// decoder accepting equivalent encodings. Digests bind bytes, NOT authority.
fn frame(binding: Binding, phase: Phase) -> Vec<u8> {
    let tag = match phase {
        Phase::Prepared => 1,
        Phase::Published => 2,
        Phase::Committed => 3,
    };
    let mut bytes = b"ZMCJ".to_vec();
    bytes.extend([1, tag, 0, 0]);
    for number in [binding.operation, binding.server.0, binding.server.1] {
        bytes.extend(number.to_le_bytes());
    }
    for object in [
        binding.previous,
        binding.candidate,
        binding.before,
        binding.after,
    ] {
        bytes.extend(object.identity.to_le_bytes());
        bytes.extend(hash(object.bytes).bytes());
    }
    assert_eq!(bytes.len(), FRAME);
    bytes
}

// The high-water mark comes from the live owner, not from the file. In
// particular a shorter, perfectly formed prefix is not a recovery fallback.
fn verify(bytes: &[u8], witnessed: Option<Phase>) -> Result<Phase, Hold> {
    let last = witnessed.ok_or(Hold::UntrustedReceipt)?;
    if bytes.len() > LIMIT {
        return Err(Hold::UntrustedReceipt);
    }
    let mut rest = bytes;
    for phase in PHASES {
        rest = rest
            .strip_prefix(frame(EXPECTED, phase).as_slice())
            .ok_or(Hold::UntrustedReceipt)?;
        if phase == last {
            break;
        }
    }
    if !rest.is_empty() {
        return Err(Hold::UntrustedReceipt);
    }
    Ok(last)
}

fn bounded(file: &mut File) -> io::Result<Vec<u8>> {
    file.rewind()?;
    let mut bytes = Vec::new();
    file.take((LIMIT + 1) as u64).read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
    None,
    Write(usize),
    Sync,
    LostAck,
    ReadbackIo,
    CorruptReadback,
}

#[derive(Debug, PartialEq, Eq)]
enum Failure {
    Injected(Fault),
    Io(io::ErrorKind),
    InvalidPrefix,
    InvalidReadback,
    Refused,
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self::Io(error.kind())
    }
}

// Inject at the file I/O boundary. Unexpected OS errors stay distinguishable
// from the requested fault and must fail the test, not count as coverage.
impl Fault {
    fn persist(self, file: &mut File, bytes: &[u8]) -> Result<(), Failure> {
        if let Self::Write(n) = self {
            file.write_all(&bytes[..n])?;
            return Err(Failure::Injected(self));
        }
        file.write_all(bytes)?;
        if self == Self::Sync {
            return Err(Failure::Injected(self)); // substitute for sync_all
        }
        file.sync_all()?;
        if self == Self::LostAck {
            return Err(Failure::Injected(self));
        }
        Ok(())
    }

    // Only called after sync_all succeeded. Substitute a read error or
    // corrupt the returned buffer, never the file or the initial prefix read.
    fn readback(self, file: &mut File) -> Result<Vec<u8>, Failure> {
        if self == Self::ReadbackIo {
            return Err(Failure::Injected(self));
        }
        let mut bytes = bounded(file)?;
        if self == Self::CorruptReadback {
            // An unexpected empty read must not count as a successful injection.
            *bytes.last_mut().expect("no frame to corrupt") ^= 1;
        }
        Ok(bytes)
    }
}

// One independent transaction per fresh temp tree. A missing leaf does not
// re-arm this attempt, even if the first create failed or the handle is gone.
struct Attempt {
    fixture: Fixture,
    spent: bool,
}

impl Attempt {
    fn new() -> Self {
        Self {
            fixture: Fixture::new(),
            spent: false,
        }
    }

    fn start(&mut self) -> Result<Journal, Failure> {
        if self.spent {
            return Err(Failure::Refused);
        }
        self.spent = true;
        let file = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(self.fixture.dir.join(LEAF))?;
        Ok(Journal {
            file,
            witnessed: None,
            sealed: false,
        })
    }
}

struct Journal {
    file: File,
    witnessed: Option<Phase>,
    sealed: bool,
}

impl Journal {
    fn record(&mut self, phase: Phase, fault: Fault) -> Result<(), Failure> {
        if self.sealed {
            return Err(Failure::Refused);
        }
        // Invalidate even the old prefix BEFORE any fallible I/O. A zero
        // byte failure and a lost sync acknowledgement both close the writer.
        self.sealed = true;
        let prior = self.witnessed.take();
        if !matches!(
            (prior, phase),
            (None, Phase::Prepared)
                | (Some(Phase::Prepared), Phase::Published)
                | (Some(Phase::Published), Phase::Committed)
        ) {
            return Err(Failure::Refused);
        }
        let prefix = bounded(&mut self.file)?;
        let valid = match prior {
            None => prefix.is_empty(),
            Some(last) => verify(&prefix, prior) == Ok(last),
        };
        if !valid {
            return Err(Failure::InvalidPrefix);
        }
        // A valid prefix is strictly shorter than the read cap; the cursor
        // is now at EOF. Single writer only, not an atomic conditional append.
        fault.persist(&mut self.file, &frame(EXPECTED, phase))?;
        let readback = fault.readback(&mut self.file)?;
        verify(&readback, Some(phase)).map_err(|_| Failure::InvalidReadback)?;
        self.witnessed = Some(phase);
        self.sealed = phase == Phase::Committed;
        Ok(())
    }

    // Inspection permanently retires the writer. It can supply a receipt to
    // the model but cannot upgrade the caller's independent barrier or image.
    fn inspect(&mut self, mut image: Image) -> Decision {
        self.sealed = true;
        let witnessed = self.witnessed.take();
        let bytes = bounded(&mut self.file).map_err(|_| Hold::UntrustedReceipt)?;
        let phase = verify(&bytes, witnessed)?;
        if image.receipt.is_some() && image.receipt != Some((EXPECTED, phase)) {
            return Err(Hold::UntrustedReceipt);
        }
        image.receipt = Some((EXPECTED, phase));
        let decision = reconcile(&image);
        if decision.is_ok() {
            self.witnessed = witnessed;
        }
        decision
    }
}

mod cases;

pub(super) fn exercise() {
    cases::run();
}
