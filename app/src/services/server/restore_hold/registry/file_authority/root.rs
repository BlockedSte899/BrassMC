//! Same-boot physical root corroboration. Only the external witness can say
//! which physical root and marker were enrolled; the root cannot enroll itself.

use super::{at, decode, encode, fs, Binding, File, HoldError, Object, OpenOptions, Result, Store};
use serde::{Deserialize, Serialize};
use std::{io, os::unix::fs::OpenOptionsExt};

pub(super) const ROOT_MARKER: &str = ".restore-hold-root";
const MARKER_HEADER: &[u8] = b"ZMCRR\x01";

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PhysicalRoot {
    anchor: Object,
    leaf: String,
    directory: Object,
    mount: u64,
    marker: Object,
}

pub(super) struct RootPin {
    dir: File,
    anchor: Object,
    leaf: String,
    pub(super) directory: Object,
}

impl RootPin {
    /// One exact child of a separately trusted private directory. The caller
    /// must fence this selection, the root and both external namespaces.
    /// Open a fresh pin under that fence and drop it before releasing the
    /// fence: it identifies the opened object, not future occupants of its path.
    pub(super) fn open(anchor: &File, leaf: &str) -> Result<Self> {
        let parent = Store::new(anchor)?;
        let dir = pin_child(&parent, leaf)?;
        let directory = Object::from(&at("stat candidate servers root", dir.metadata())?);
        Ok(Self {
            dir,
            anchor: Object::from(&at("stat trusted servers-root parent", anchor.metadata())?),
            leaf: leaf.into(),
            directory,
        })
    }

    pub(super) fn require_unmarked(&self) -> Result<()> {
        let store = Store::new(&self.dir)?;
        match fs::symlink_metadata(store.anchored_dir().join(ROOT_MARKER)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(HoldError::Io(
                "check for existing servers-root marker",
                error,
            )),
            Ok(_) => Err(HoldError::WrongBinding),
        }
    }

    pub(super) fn mark(&self, binding: Binding) -> Result<PhysicalRoot> {
        let store = Store::new(&self.dir)?;
        // The witness enrollment nonce is fresh for this explicit bootstrap.
        // A reused directory inode without the original marker is not enough.
        let (_, marker) = store.publish(
            &store.anchored_dir().join(ROOT_MARKER),
            MARKER_HEADER,
            &encode(&binding)?,
            |_| Ok(()),
        )?;
        Ok(self.physical(&store, marker))
    }

    pub(super) fn observe(&self, binding: Binding) -> Result<PhysicalRoot> {
        let store = Store::new(&self.dir)?;
        let (frame, marker) = store.read_bytes(&store.anchored_dir().join(ROOT_MARKER))?;
        if decode::<Binding>(&frame, MARKER_HEADER)? != binding {
            return Err(HoldError::WrongBinding);
        }
        Ok(self.physical(&store, marker))
    }

    fn physical(&self, store: &Store<'_>, marker: Object) -> PhysicalRoot {
        PhysicalRoot {
            anchor: self.anchor,
            leaf: self.leaf.clone(),
            directory: self.directory,
            mount: store.mount,
            marker,
        }
    }
}

/// Deliberately narrower than path resolution through settings, and never
/// follows a symlink or permits a mount traversal. Walk trusted parents
/// one component at a time before calling this on the configured leaf.
pub(super) fn pin_child(parent: &Store<'_>, leaf: &str) -> Result<File> {
    if leaf.is_empty()
        || !leaf
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(HoldError::UntrustedStorage);
    }
    parent.check_dir()?;
    let dir = at(
        "pin private restore directory",
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(parent.anchored_dir().join(leaf)),
    )?;
    if Store::new(&dir)?.mount != parent.mount {
        return Err(HoldError::UntrustedStorage);
    }
    Ok(dir)
}
