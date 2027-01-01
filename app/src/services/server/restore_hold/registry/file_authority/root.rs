//! Same-boot physical root corroboration. Only the external witness can say
//! which physical root and marker were enrolled; the root cannot enroll itself.

use super::{at, decode, encode, fs, Binding, File, HoldError, Object, OpenOptions, Result, Store};
use crate::services::server::{backups, runtime::ExactDirectory};
use serde::{Deserialize, Serialize};
use std::{ffi::OsStr, fs::TryLockError, io, os::unix::fs::OpenOptionsExt, path::Path};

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
    // Fresh open file description. The owning descriptor stays private.
    dir: File,
    parent: File,
    anchor: Object,
    leaf: String,
    pub(super) directory: Object,
}

impl RootPin {
    /// Exclusively lock one exact child of a separately trusted private parent.
    /// The caller still owns the selection and placement of external storage.
    /// Dropping this pin unlocks the physical object, not its name.
    pub(super) fn open(anchor: &File, leaf: &str) -> Result<Self> {
        Self::open_checked(anchor, leaf, None)
    }

    /// The fixture retained this identity at provisioning, not from the
    /// current settings or a rediscovered name. Compare before flock.
    pub(super) fn open_registered(
        anchor: &File,
        leaf: &str,
        registered: (Object, u64),
    ) -> Result<Self> {
        Self::open_checked(anchor, leaf, Some(registered))
    }

    fn open_checked(anchor: &File, leaf: &str, registered: Option<(Object, u64)>) -> Result<Self> {
        let parent = Store::new(anchor)?;
        let dir = pin_child(&parent, leaf)?;
        let directory = Object::from(&at("stat candidate servers root", dir.metadata())?);
        if registered.is_some_and(|expected| expected != (directory, parent.mount)) {
            return Err(HoldError::WrongBinding);
        }
        let parent = at("retain trusted servers-root parent", anchor.try_clone())?;
        let anchor = Object::from(&at("stat trusted servers-root parent", parent.metadata())?);
        let leaf = leaf.to_owned();
        match dir.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(HoldError::RootBusy),
            Err(TryLockError::Error(error)) => {
                return Err(HoldError::Io("lock physical servers root", error));
            }
        }
        let pin = Self {
            dir,
            parent,
            anchor,
            leaf,
            directory,
        };
        pin.check_selection()?;
        Ok(pin)
    }

    pub(super) fn identity(&self) -> Result<(Object, u64)> {
        Ok((self.directory, Store::new(&self.dir)?.mount))
    }

    /// Check the original parent/name and the current configured spelling.
    /// This is point-in-time evidence, not an atomic pathname publish.
    pub(super) fn check_configured_selection(&self, path: &Path) -> Result<()> {
        self.check_selection()?;
        let parent = path.parent().ok_or(HoldError::WrongBinding)?;
        if path.file_name().and_then(|name| name.to_str()) != Some(self.leaf.as_str()) {
            return Err(HoldError::WrongBinding);
        }
        let parent = at(
            "open configured servers-root parent",
            OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
                .open(parent),
        )?;
        let store = Store::new(&parent)?;
        let named = pin_child(&store, &self.leaf)?;
        if Object::from(&at(
            "stat configured servers-root parent",
            parent.metadata(),
        )?) != self.anchor
            || (
                Object::from(&at("stat configured servers root", named.metadata())?),
                store.mount,
            ) != self.identity()?
        {
            return Err(HoldError::WrongBinding);
        }
        Ok(())
    }

    pub(super) fn pin_provision_stage(&self, root: &Path, path: &Path) -> Result<File> {
        self.check_configured_selection(root)?;
        let leaf = path.file_name().ok_or(HoldError::WrongBinding)?;
        if path.parent() != Some(root) || !leaf.as_encoded_bytes().starts_with(b".new-job-") {
            return Err(HoldError::WrongBinding);
        }
        let parent = Store::new(&self.dir)?;
        let dir = pin_exact_child(&parent, leaf)?;
        let id = Object::from(&at("stat provision staging directory", dir.metadata())?);
        let named = parent.anchored_dir().join(leaf);
        if id == self.directory
            || Object::from(&at(
                "recheck provision staging directory",
                fs::symlink_metadata(named),
            )?) != id
        {
            return Err(HoldError::WrongBinding);
        }
        self.check_configured_selection(root)?;
        Ok(dir)
    }

    /// A point-in-time comparison, not an atomic fence against rename.
    /// Reopen the leaf only to compare it; never adopt it or change the lock.
    pub(super) fn check_selection(&self) -> Result<()> {
        let parent = Store::new(&self.parent)?;
        let named = pin_child(&parent, &self.leaf)?;
        if Object::from(&at("recheck selected servers root", named.metadata())?) != self.directory
            || Store::new(&self.dir)?.mount != parent.mount
        {
            return Err(HoldError::WrongBinding);
        }
        Ok(())
    }

    /// Pin the live slot relative to this lock's root and corroborate the
    /// backup target's handles without exposing the owning lock descriptor.
    pub(super) fn pin_live_for(
        &self,
        target: &backups::Target,
    ) -> std::result::Result<File, String> {
        self.check_selection().map_err(|e| e.to_string())?;
        let root = Store::new(&self.dir).map_err(|e| e.to_string())?;
        let live = pin_child(&root, &target.id).map_err(|e| e.to_string())?;
        backups::test_exchange::check_target(target, &self.dir, &live)?;
        Ok(live)
    }

    /// Corroborate both handles chosen by runtime admission. An equivalent
    /// inode through another mount is not the same enrolled selection.
    pub(super) fn check_operation_directory(
        &self,
        id: &str,
        directory: &ExactDirectory,
    ) -> Result<()> {
        self.check_selection()?;
        let root = Store::new(&self.dir)?;
        let live = pin_child(&root, id)?;
        let live = Object::from(&at("stat enrolled server slot", live.metadata())?);
        for (handle, expected) in [
            (directory.parent_handle(), self.directory),
            (directory.handle(), live),
        ] {
            let metadata = at("stat reserved server directory", handle.metadata())?;
            if Object::from(&metadata) != expected
                || at("identify reserved server mount", backups::mount_id(handle))? != root.mount
            {
                return Err(HoldError::WrongBinding);
            }
        }
        Ok(())
    }

    pub(super) fn require_unmarked(&self) -> Result<()> {
        self.check_selection()?;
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
        self.check_selection()?;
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
        self.check_selection()?;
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

impl Drop for RootPin {
    fn drop(&mut self) {
        // Closing alone waits for all duplicates of this open file description,
        // including a descriptor temporarily inherited between fork and exec.
        let _ = self.dir.unlock();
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
    pin_exact_child(parent, OsStr::new(leaf))
}

// The caller validated a single component; never open a path from a record.
fn pin_exact_child(parent: &Store<'_>, leaf: &OsStr) -> Result<File> {
    parent.check_dir()?;
    let dir = at(
        "pin private restore directory",
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(parent.anchored_dir().join(leaf)),
    )?;
    if Store::new(&dir)?.mount != parent.mount {
        return Err(HoldError::UntrustedStorage);
    }
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

    #[test]
    fn dropping_root_pin_unlocks_even_with_a_live_descriptor_duplicate() {
        let base = tempfile::tempdir().unwrap();
        fs::set_permissions(base.path(), fs::Permissions::from_mode(0o700)).unwrap();
        fs::DirBuilder::new()
            .mode(0o700)
            .create(base.path().join("servers"))
            .unwrap();
        let parent = File::open(base.path()).unwrap();
        let open = || RootPin::open(&parent, "servers");

        let owner = open().unwrap();
        let inherited = owner.dir.try_clone().unwrap();
        assert!(matches!(open(), Err(HoldError::RootBusy)));

        drop(owner);
        let next = open().expect("a live duplicate must not outlast the owner's lock");
        drop(inherited);
        assert!(matches!(open(), Err(HoldError::RootBusy)));
        drop(next);
    }
}
