//! Terminal release evidence for the single-operation Linux fixture. The
//! ordinary HOLD reader cannot consume a release as an empty registry.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ReleaseRef {
    pub(super) generation: u32,
    object: Object,
    frame_sha256: [u8; DIGEST_LEN],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Observed {
    OriginalLive,
    RestoredLive,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ReleaseEntry {
    pub(super) previous_generation: u32,
    pub(super) hold: ExpectedHold,
    pub(super) observed: Observed,
}

impl Registry<'_> {
    // Publish local evidence only. A successful readback here isn't a release.
    pub(super) fn publish_release(
        &self,
        entry: ReleaseEntry,
        before: impl FnMut(Before) -> io::Result<()>,
    ) -> Result<ReleaseRef> {
        if entry.previous_generation >= MAX_GENERATION {
            return Err(HoldError::IndexFull);
        }
        let generation = entry.previous_generation + 1;
        let body = self.index_body(generation, IndexContent::Released(entry))?;
        let (frame, object) = self.store.publish(
            &self.store.anchored_dir().join(index_name(generation)),
            INDEX_HEADER,
            &body,
            before,
        )?;
        Ok(ReleaseRef {
            generation,
            object,
            frame_sha256: Sha256::digest(frame).into(),
        })
    }

    /// Validate the release and the immutable original HOLD under a fresh
    /// witnessed reference. The caller must still revalidate the outcome.
    pub(super) fn inspect_release(
        &self,
        authority: &impl Authority,
    ) -> Result<Option<(ReleaseEntry, Intent)>> {
        let Enrollment::Released(reference) = self.attestation(authority)?.enrollment else {
            return Ok(None);
        };
        let generation = reference.generation;
        if !(2..=MAX_GENERATION).contains(&generation) {
            return Err(HoldError::InvalidIndex);
        }
        let name = index_name(generation);
        let (frame, object) = self
            .store
            .read_bytes(&self.store.anchored_dir().join(&name))?;
        let digest: [u8; DIGEST_LEN] = Sha256::digest(&frame).into();
        if object != reference.object || digest != reference.frame_sha256 {
            return Err(HoldError::OperationConflict);
        }
        let body = checked_body(&frame, INDEX_HEADER).map_err(|_| HoldError::InvalidIndex)?;
        let index: IndexEntry =
            serde_json::from_slice(body).map_err(|_| HoldError::InvalidIndex)?;
        let IndexContent::Released(entry) = index.content else {
            return Err(HoldError::InvalidIndex);
        };
        if index.binding != self.binding
            || index.generation != generation
            || entry.previous_generation != generation - 1
        {
            return Err(HoldError::InvalidIndex);
        }
        let [pending] = <[_; 1]>::try_from(
            self.inspect_prefix(entry.previous_generation, HashSet::from([name]))?,
        )
        .map_err(|_| HoldError::OperationConflict)?;
        let intent = pending.verified?;
        let intent_digest: [u8; DIGEST_LEN] = Sha256::digest(intent.body()?).into();
        if entry.hold.key != pending.key || entry.hold.intent_digest != intent_digest {
            return Err(HoldError::OperationConflict);
        }
        Self::check_selection(authority)?;
        Ok(Some((entry, intent)))
    }
}
