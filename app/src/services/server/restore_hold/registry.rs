//! Bounded append-only index in the same dedicated directory as the HOLDs.
//! A separately trusted authority supplies enrollment and the exact current
//! generation. The directory is never a source of that authority.

use super::{
    at, checked_body, hold_name, Before, HoldError, Intent, Key, Object, Result, Store, DIGEST_LEN,
    HEADER,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::{self, File},
    io,
};
use uuid::Uuid;

mod release;
use release::{ReleaseEntry, ReleaseRef};

const INDEX_HEADER: &[u8] = b"ZMCRI\x01";
const MAX_GENERATION: u32 = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    profile: Uuid,
    registered_root: Uuid,
    enrollment: Uuid,
}

impl Binding {
    fn is_valid(self) -> bool {
        !self.profile.is_nil() && !self.registered_root.is_nil() && !self.enrollment.is_nil()
    }
}

#[derive(Clone, Copy)]
struct Registration {
    binding: Binding,
    // Synthetic, independently established parent identity for this kernel.
    // Not a reboot-stable registration/authentication mechanism.
    directory: Object,
    mount: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Enrollment {
    UnusedGrant,
    Provisioning,
    Enrolled(u32),
    // The first and only retention operation; only its exact release may follow.
    RetainedPending {
        intent_digest: [u8; DIGEST_LEN],
    },
    Released(ReleaseRef),
    RetainedReleased {
        intent_digest: [u8; DIGEST_LEN],
        reference: ReleaseRef,
    },
}

impl Enrollment {
    fn terminal(self) -> bool {
        matches!(self, Self::Released(_) | Self::RetainedReleased { .. })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Attestation {
    binding: Binding,
    enrollment: Enrollment,
}

impl Attestation {
    // RetainedPending is not an ordinary generation from which to append.
    fn generation(self) -> Result<u32> {
        match self.enrollment {
            Enrollment::Enrolled(generation) => Ok(generation),
            _ => Err(HoldError::EnrollmentState),
        }
    }

    fn pending_generation(self) -> Result<u32> {
        match self.enrollment {
            Enrollment::RetainedPending { .. } => Ok(1),
            _ => self.generation(),
        }
    }
}

/// Independent of the directory, within the same exclusive writer fence.
/// `current` must report fresh, confirmed state, or an error; missing state
/// is not an unused grant. `transition` must durably compare the full
/// attestation (including binding) and acknowledge only a committed change.
trait Authority {
    fn current(&self) -> io::Result<Attestation>;
    fn transition(&mut self, expected: Attestation, next: Enrollment) -> io::Result<()>;
    // Check that the locked root is still selected when using the attestation
    // with the local index. This is not a compare-and-swap on the path.
    fn check_selection(&self) -> io::Result<()>;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExpectedHold {
    key: Key,
    intent_digest: [u8; DIGEST_LEN],
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct IndexEntry {
    binding: Binding,
    generation: u32,
    content: IndexContent,
}

#[derive(Serialize, Deserialize)]
enum IndexContent {
    Empty,
    Pending(ExpectedHold),
    Released(ReleaseEntry),
}

struct Pending {
    key: Key,
    verified: Result<Intent>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Index,
    Hold,
}

struct Registry<'a> {
    store: Store<'a>,
    binding: Binding,
}

impl<'a> Registry<'a> {
    fn new(dir: &'a File, registered: Registration) -> Result<Self> {
        let store = Store::new(dir)?;
        let parent = at("stat registered record directory", dir.metadata())?;
        let binding = registered.binding;
        if Object::from(&parent) != registered.directory
            || store.mount != registered.mount
            || !binding.is_valid()
        {
            return Err(HoldError::WrongBinding);
        }
        Ok(Self { store, binding })
    }

    fn initialize(&self, authority: &mut impl Authority) -> Result<()> {
        self.initialize_at(authority, |_| Ok(()))
    }

    fn initialize_at(
        &self,
        authority: &mut impl Authority,
        before: impl FnMut(Before) -> io::Result<()>,
    ) -> Result<()> {
        let grant = self.attestation(authority)?;
        if grant.enrollment != Enrollment::UnusedGrant {
            return Err(HoldError::EnrollmentState);
        }
        self.check_names(HashSet::new())?;
        let body = self.index_body(0, IndexContent::Empty)?;
        let provisioning = Attestation {
            enrollment: Enrollment::Provisioning,
            ..grant
        };
        at(
            "reserve trusted registry enrollment",
            authority.transition(grant, provisioning.enrollment),
        )?;
        // A readable anchor is not enrollment evidence. Never acknowledge
        // enrollment without the original local sync and readback success.
        Self::check_selection(authority)?;
        self.publish_index(0, &body, before)?;
        at(
            "acknowledge trusted registry enrollment",
            authority.transition(provisioning, Enrollment::Enrolled(0)),
        )
    }

    /// Observe an exact generation from the independent authority. An empty
    /// vector is validated empty. A failed scan leaves the entire root
    /// unknown. Every returned key blocks its slot. An ordinary slot can be
    /// pending without the HOLD; the retained digest requires the exact intent
    /// to corroborate its key. No result authorizes exchange/retry.
    fn inspect(&self, authority: &impl Authority) -> Result<Vec<Pending>> {
        let pending = self.inspect_attested(self.attestation(authority)?)?;
        Self::check_selection(authority)?;
        Ok(pending)
    }

    fn inspect_attested(&self, attestation: Attestation) -> Result<Vec<Pending>> {
        if attestation.binding != self.binding {
            return Err(HoldError::WrongBinding);
        }
        let retained_digest = match attestation.enrollment {
            Enrollment::RetainedPending { intent_digest } => Some(intent_digest),
            _ => None,
        };
        self.inspect_prefix(
            attestation.pending_generation()?,
            HashSet::new(),
            retained_digest,
        )
    }

    fn inspect_prefix(
        &self,
        generation: u32,
        mut names: HashSet<String>,
        retained_digest: Option<[u8; DIGEST_LEN]>,
    ) -> Result<Vec<Pending>> {
        if generation > MAX_GENERATION {
            return Err(HoldError::InvalidIndex);
        }
        let mut slots = HashSet::new();
        let mut expected = Vec::new();
        for seq in 0..=generation {
            let name = index_name(seq);
            let (raw, _) = self
                .store
                .read_bytes(&self.store.anchored_dir().join(&name))?;
            names.insert(name);
            let body = checked_body(&raw, INDEX_HEADER).map_err(|_| HoldError::InvalidIndex)?;
            let entry: IndexEntry =
                serde_json::from_slice(body).map_err(|_| HoldError::InvalidIndex)?;
            if entry.binding != self.binding {
                return Err(HoldError::WrongBinding);
            }
            if entry.generation != seq {
                return Err(HoldError::InvalidIndex);
            }
            match (seq, entry.content) {
                (0, IndexContent::Empty) => {}
                (1.., IndexContent::Pending(hold)) => {
                    hold.key.validate().map_err(|_| HoldError::InvalidIndex)?;
                    self.check_key(&hold.key)?;
                    if !names.insert(hold_name(&hold.key)) || !slots.insert(hold.key.slot.clone()) {
                        return Err(HoldError::OperationConflict);
                    }
                    expected.push(hold);
                }
                _ => return Err(HoldError::InvalidIndex),
            }
        }
        self.check_names(names)?;
        if retained_digest.is_some_and(
            |digest| !matches!(expected.as_slice(), [only] if only.intent_digest == digest),
        ) {
            return Err(HoldError::OperationConflict);
        }
        expected
            .into_iter()
            .map(|hold| {
                let read = self.store.read(&hold.key);
                // A regular pending or released prefix must not admit a
                // locally injected retention intent, even with a matching index.
                if retained_digest.is_none()
                    && read.as_ref().is_ok_and(|intent| intent.retention.is_some())
                {
                    return Err(HoldError::OperationConflict);
                }
                let verified = read.and_then(|intent| {
                    let digest: [u8; DIGEST_LEN] = Sha256::digest(intent.body()?).into();
                    if digest != hold.intent_digest
                        || retained_digest.is_some_and(|expected| {
                            intent.retention.is_none() || digest != expected
                        })
                    {
                        return Err(HoldError::OperationConflict);
                    }
                    Ok(intent)
                });
                let verified = match (retained_digest, verified) {
                    // Without the matching intent, the copied digest alone
                    // cannot authenticate the slot named by the local index.
                    // Leave the entire root unknown rather than trusting it.
                    (Some(_), Err(error)) => return Err(error),
                    (_, verified) => verified,
                };
                Ok(Pending {
                    key: hold.key,
                    verified,
                })
            })
            .collect()
    }

    fn prepare(&self, authority: &mut impl Authority, intent: &Intent) -> Result<()> {
        self.prepare_at(authority, intent, |_, _| Ok(()))
    }

    /// The independent generation advances before any local write. Only
    /// success from this in-flight write acknowledges this exact intent;
    /// callers must not treat a later read as that success.
    fn prepare_at(
        &self,
        authority: &mut impl Authority,
        intent: &Intent,
        mut before: impl FnMut(Target, Before) -> io::Result<()>,
    ) -> Result<()> {
        let current = self.attestation(authority)?;
        let generation = current.generation()?;
        if generation >= MAX_GENERATION {
            return Err(HoldError::IndexFull);
        }
        self.check_key(&intent.key)?;
        let hold_body = intent.body()?;
        let intent_digest = Sha256::digest(&hold_body).into();
        let next = generation + 1;
        let next_enrollment = if intent.retention.is_some() {
            if generation != 0 {
                return Err(HoldError::EnrollmentState);
            }
            Enrollment::RetainedPending { intent_digest }
        } else {
            Enrollment::Enrolled(next)
        };
        for pending in self.inspect_attested(current)? {
            pending.verified?;
            if pending.key.slot == intent.key.slot || pending.key.operation == intent.key.operation
            {
                return Err(HoldError::OperationConflict);
            }
        }
        let index_body = self.index_body(
            next,
            IndexContent::Pending(ExpectedHold {
                key: intent.key.clone(),
                intent_digest,
            }),
        )?;
        at(
            "advance trusted registry generation",
            authority.transition(current, next_enrollment),
        )?;
        Self::check_selection(authority)?;
        self.publish_index(next, &index_body, |step| before(Target::Index, step))?;
        Self::check_selection(authority)?;
        self.store
            .publish(&self.store.path(&intent.key), HEADER, &hold_body, |step| {
                before(Target::Hold, step)
            })?;
        Self::check_selection(authority)
    }

    fn check_selection(authority: &impl Authority) -> Result<()> {
        at("recheck selected servers root", authority.check_selection())
    }

    fn attestation(&self, authority: &impl Authority) -> Result<Attestation> {
        let attestation = at("read trusted registry enrollment", authority.current())?;
        if attestation.binding != self.binding {
            return Err(HoldError::WrongBinding);
        }
        Ok(attestation)
    }

    fn check_key(&self, key: &Key) -> Result<()> {
        if key.profile != self.binding.profile
            || key.registered_root != self.binding.registered_root
        {
            return Err(HoldError::WrongBinding);
        }
        Ok(())
    }

    fn index_body(&self, generation: u32, content: IndexContent) -> Result<Vec<u8>> {
        serde_json::to_vec(&IndexEntry {
            binding: self.binding,
            generation,
            content,
        })
        .map_err(|_| HoldError::InvalidIndex)
    }

    fn publish_index(
        &self,
        generation: u32,
        body: &[u8],
        before: impl FnMut(Before) -> io::Result<()>,
    ) -> Result<()> {
        self.store
            .publish(
                &self.store.anchored_dir().join(index_name(generation)),
                INDEX_HEADER,
                body,
                before,
            )
            .map(|_| ())
    }

    fn check_names(&self, mut known: HashSet<String>) -> Result<()> {
        self.store.check_dir()?;
        let entries = at(
            "list restore HOLD registry",
            fs::read_dir(self.store.anchored_dir()),
        )?;
        for entry in entries {
            let name = at("list restore HOLD registry entry", entry)?.file_name();
            // Do not follow or silently skip any unexpected object. Removing
            // names bounds traversal to the known set plus the first mismatch.
            if !name.to_str().is_some_and(|name| known.remove(name)) {
                return Err(HoldError::UnexpectedEntry);
            }
        }
        // The caller's exclusive fence keeps names stable across the scan.
        // Expected index leaves are read by generation. Expected HOLDs are
        // verified separately, so absence does not discard their logical keys.
        self.store.check_dir()
    }
}

fn index_name(generation: u32) -> String {
    format!("restore-index-{generation:03}.idx")
}

mod file_authority;
mod tests;
