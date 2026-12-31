//! Independent test-only witness. Owns the physical root lock through
//! Registry's preflight and publication. The caller still controls the root
//! selection and placement and ownership of both external namespaces.

use super::{
    at, checked_body, fs, Attestation, Authority, Before, Binding, Enrollment, File, HoldError,
    Object, Registration, Result, Store, Uuid, DIGEST_LEN, MAX_GENERATION,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{fs::OpenOptions, io, os::unix::fs::DirBuilderExt};

mod root;
use root::{pin_child, PhysicalRoot, RootPin};

const STATE_HEADER: &[u8] = b"ZMCRW\x03";
const SEAL_HEADER: &[u8] = b"ZMCRS\x03";
const STEP_LIMIT: u32 = MAX_GENERATION + 3;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    attestation: Attestation,
    root: PhysicalRoot,
    // Every create attempt gets fresh bytes, even for the same binding and
    // phase. An old seal cannot match a different write at a reused inode.
    write_id: Uuid,
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Seal {
    binding: Binding,
    sequence: u32,
    object: Object,
    frame_sha256: [u8; DIGEST_LEN],
}

impl Seal {
    fn for_state(binding: Binding, sequence: u32, object: Object, frame: &[u8]) -> Self {
        Self {
            binding,
            sequence,
            object,
            frame_sha256: Sha256::digest(frame).into(),
        }
    }
}

#[derive(Clone, Copy)]
struct WitnessRegistration {
    binding: Binding,
    directory: Object,
    mount: u64,
}

struct FileAuthority<'a> {
    store: Store<'a>,
    binding: Binding,
    root: RootPin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    State,
    Seal,
}

impl<'a> FileAuthority<'a> {
    /// Explicit first enrollment only. `parent` is a separately trusted and
    /// durable app-owned namespace outside the index and the replaceable root.
    /// This never provisions into an existing namespace or reissues an old ID.
    /// `root` must come from explicit, trusted first-enrollment selection.
    /// The caller must register the returned identity outside either journal;
    /// an interrupted call is not permission to adopt what it left behind.
    fn provision(
        parent: &File,
        profile: Uuid,
        registered_root: Uuid,
        root: RootPin,
    ) -> Result<WitnessRegistration> {
        let binding = Binding {
            profile,
            registered_root,
            enrollment: Uuid::new_v4(),
        };
        if !binding.is_valid() {
            return Err(HoldError::WrongBinding);
        }
        let parent = Store::new(parent)?;
        if Object::from(&at("stat restore witness parent", parent.dir.metadata())?)
            == root.directory
        {
            return Err(HoldError::WrongBinding);
        }
        root.require_unmarked()?;
        let name = namespace_name(binding);
        at(
            "create new restore witness namespace",
            fs::DirBuilder::new()
                .mode(0o700)
                .create(parent.anchored_dir().join(&name)),
        )?;
        let dir = pin_child(&parent, &name)?;
        let store = Store::new(&dir)?;
        let directory = Object::from(&at("stat new restore witness namespace", dir.metadata())?);
        let mount = store.mount;
        let physical = root.mark(binding)?;
        let authority = FileAuthority {
            store,
            binding,
            root,
        };
        authority.publish_step(Enrollment::UnusedGrant, physical, |_, _| Ok(()))?;
        at("sync restore witness parent", parent.dir.sync_all())?;
        authority.root.check_selection()?;
        Ok(WitnessRegistration {
            binding,
            directory,
            mount,
        })
    }

    /// Pin the supplied selection with independently retained registration.
    /// No lookup or write is authorized until `observe` verifies the witness
    /// against the actual root. Nothing is provisioned on this path.
    fn open(
        dir: &'a File,
        registered: WitnessRegistration,
        index: Registration,
        root: RootPin,
    ) -> Result<Self> {
        let store = Store::new(dir)?;
        let directory = Object::from(&at("stat registered restore witness", dir.metadata())?);
        if !registered.binding.is_valid()
            || registered.binding != index.binding
            || directory == index.directory
            || root.directory == directory
            || root.directory == index.directory
            || directory != registered.directory
            || store.mount != registered.mount
        {
            return Err(HoldError::WrongBinding);
        }
        root.check_selection()?;
        Ok(Self {
            store,
            binding: registered.binding,
            root,
        })
    }

    fn observe(&self) -> Result<State> {
        self.store.check_dir()?;
        let root = self.root.observe(self.binding)?;
        let dir = self.store.anchored_dir();
        let mut leaves = 0u32;
        for entry in at("list restore witness", fs::read_dir(&dir))? {
            at("list restore witness entry", entry)?;
            leaves += 1;
            if leaves > 2 * STEP_LIMIT {
                return Err(HoldError::UnexpectedEntry);
            }
        }
        if leaves == 0 || !leaves.is_multiple_of(2) {
            return Err(HoldError::EnrollmentState);
        }
        // Requiring exactly two distinct expected names for each step rejects
        // gaps, orphan leaves and unrelated objects; do not pick a high name.
        let mut current: Option<State> = None;
        for seq in 0..leaves / 2 {
            let (frame, object) = self.store.read_bytes(&dir.join(state_name(seq)))?;
            let state: State = decode(&frame, STATE_HEADER)?;
            if state.attestation.binding != self.binding || state.root != root {
                return Err(HoldError::WrongBinding);
            }
            if state.write_id.is_nil() || sequence(state.attestation.enrollment) != Some(seq) {
                return Err(HoldError::EnrollmentState);
            }
            let (raw, _) = self.store.read_bytes(&dir.join(seal_name(seq)))?;
            if decode::<Seal>(&raw, SEAL_HEADER)?
                != Seal::for_state(self.binding, seq, object, &frame)
            {
                return Err(HoldError::UntrustedStorage);
            }
            if current.as_ref().is_some_and(|previous| {
                !next_step(
                    previous.attestation.enrollment,
                    state.attestation.enrollment,
                )
            }) {
                return Err(HoldError::EnrollmentState);
            }
            current = Some(state);
        }
        self.store.check_dir()?;
        self.root.check_selection()?;
        current.ok_or(HoldError::EnrollmentState)
    }

    fn transition_at(
        &mut self,
        expected: Attestation,
        next: Enrollment,
        before: impl FnMut(Part, Before) -> io::Result<()>,
    ) -> io::Result<()> {
        let current = self.observe().map_err(witness_io)?;
        if current.attestation != expected || !next_step(current.attestation.enrollment, next) {
            return Err(io::Error::other(
                "stale or illegal restore witness transition",
            ));
        }
        self.publish_step(next, current.root, before)
            .map_err(witness_io)
    }

    fn publish_step(
        &self,
        enrollment: Enrollment,
        root: PhysicalRoot,
        mut before: impl FnMut(Part, Before) -> io::Result<()>,
    ) -> Result<()> {
        let seq = sequence(enrollment).ok_or(HoldError::EnrollmentState)?;
        let state = encode(&State {
            attestation: Attestation {
                binding: self.binding,
                enrollment,
            },
            root,
            write_id: Uuid::new_v4(),
        })?;
        let dir = self.store.anchored_dir();
        self.root.check_selection()?;
        let (frame, object) =
            self.store
                .publish(&dir.join(state_name(seq)), STATE_HEADER, &state, |step| {
                    before(Part::State, step)
                })?;
        // A seal can only become visible AFTER the state itself was synced,
        // its name synced and its exact bytes/inode read back. A failed seal
        // write still fails this call. A complete seal in a later scan is
        // evidence of the earlier state sync, not of the seal's own sync.
        // If that seal then disappears, the durable unsealed state blocks.
        self.root.check_selection()?;
        self.store.publish(
            &dir.join(seal_name(seq)),
            SEAL_HEADER,
            &encode(&Seal::for_state(self.binding, seq, object, &frame))?,
            |step| before(Part::Seal, step),
        )?;
        self.root.check_selection()
    }
}

impl Authority for FileAuthority<'_> {
    fn current(&self) -> io::Result<Attestation> {
        self.observe()
            .map(|state| state.attestation)
            .map_err(witness_io)
    }

    fn transition(&mut self, expected: Attestation, next: Enrollment) -> io::Result<()> {
        self.transition_at(expected, next, |_, _| Ok(()))
    }

    fn check_selection(&self) -> io::Result<()> {
        self.root.check_selection().map_err(witness_io)
    }
}

fn sequence(enrollment: Enrollment) -> Option<u32> {
    match enrollment {
        Enrollment::UnusedGrant => Some(0),
        Enrollment::Provisioning => Some(1),
        Enrollment::Enrolled(g) if g <= MAX_GENERATION => Some(g + 2),
        Enrollment::RetainedPending { .. } => Some(3),
        Enrollment::Released(r) if (2..=MAX_GENERATION).contains(&r.generation) => {
            Some(r.generation + 2)
        }
        Enrollment::RetainedReleased { reference, .. } if reference.generation == 2 => Some(4),
        Enrollment::Enrolled(_) | Enrollment::Released(_) | Enrollment::RetainedReleased { .. } => {
            None
        }
    }
}

/// Check the link as well as the sequence number, on both publication and
/// replay. A separately valid seal cannot give a release the wrong predecessor.
fn next_step(previous: Enrollment, next: Enrollment) -> bool {
    if previous.terminal()
        || !sequence(previous)
            .zip(sequence(next))
            .is_some_and(|(from, to)| from + 1 == to)
    {
        return false;
    }
    match (previous, next) {
        (
            Enrollment::RetainedPending { intent_digest },
            Enrollment::RetainedReleased {
                intent_digest: released,
                ..
            },
        ) => intent_digest == released,
        (Enrollment::RetainedPending { .. }, _) | (_, Enrollment::RetainedReleased { .. }) => false,
        _ => true,
    }
}

fn namespace_name(binding: Binding) -> String {
    format!(
        "restore-witness-{}-{}",
        binding.profile.simple(),
        binding.registered_root.simple()
    )
}

fn state_name(seq: u32) -> String {
    format!("witness-{seq:03}.state")
}

fn seal_name(seq: u32) -> String {
    format!("witness-{seq:03}.seal")
}

fn encode(value: &impl serde::Serialize) -> Result<Vec<u8>> {
    serde_json::to_vec(value).map_err(|_| HoldError::InvalidRecord)
}

fn decode<T: serde::de::DeserializeOwned>(raw: &[u8], header: &[u8]) -> Result<T> {
    serde_json::from_slice(checked_body(raw, header)?).map_err(|_| HoldError::InvalidRecord)
}

fn witness_io(error: HoldError) -> io::Error {
    match error {
        HoldError::Io(step, source) => io::Error::new(source.kind(), format!("{step}: {source}")),
        error => io::Error::new(io::ErrorKind::InvalidData, error.to_string()),
    }
}

mod tests;
