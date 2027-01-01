//! Own the temporary directory and its admission across every worker handoff.
use super::{Admission, Path, PathBuf};
use tempfile::TempDir;

pub(super) struct Staging {
    // Fields are dropped in declaration order, including on worker errors
    // and cancellation: finish TempDir cleanup before releasing admission.
    temp: Option<TempDir>,
    _admission: Admission,
    path: PathBuf,
    #[cfg(all(test, target_os = "linux"))]
    root: PathBuf,
    #[cfg(all(test, target_os = "linux"))]
    identity: Option<std::fs::File>,
}

impl Staging {
    pub(super) fn allocate(root: PathBuf, admission: Admission) -> Result<Self, String> {
        #[cfg(all(test, target_os = "linux"))]
        if let Some(pin) = &admission.restore_pin {
            pin.check_root(&root)?;
        }
        #[cfg(all(test, target_os = "linux"))]
        let create_root = admission.restore_pin.is_none();
        #[cfg(not(all(test, target_os = "linux")))]
        let create_root = true;
        if create_root {
            std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
        }
        if std::fs::symlink_metadata(&root)
            .map_err(|e| e.to_string())?
            .file_type()
            .is_symlink()
        {
            return Err("Servers directory cannot be a symlink".into());
        }
        let mut builder = tempfile::Builder::new();
        builder.prefix(".new-job-");
        #[cfg(all(test, target_os = "linux"))]
        if admission.restore_pin.is_some() {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        let temp = builder.tempdir_in(&root).map_err(|e| e.to_string())?;
        let owned = Self {
            path: temp.path().to_owned(),
            temp: Some(temp),
            _admission: admission,
            #[cfg(all(test, target_os = "linux"))]
            root,
            #[cfg(all(test, target_os = "linux"))]
            identity: None,
        };
        #[cfg(all(test, target_os = "linux"))]
        let owned = {
            let mut owned = owned;
            owned.capture()?;
            owned
        };
        Ok(owned)
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    #[cfg(target_os = "linux")]
    pub(super) fn keep(&mut self) {
        if let Some(temp) = self.temp.take() {
            let _retained = temp.keep();
        }
    }

    // The fixture uses the original pinned directory for direct finalization
    // and metadata writes, not a fresh pathname resolution after the check.
    pub(super) fn io_path(&self) -> PathBuf {
        #[cfg(all(test, target_os = "linux"))]
        if let Some(dir) = &self.identity {
            use std::os::fd::AsRawFd;
            return Path::new("/proc/self/fd").join(dir.as_raw_fd().to_string());
        }
        self.path.clone()
    }

    #[cfg(all(test, target_os = "linux"))]
    fn capture(&mut self) -> Result<(), String> {
        let Some(pin) = &self._admission.restore_pin else {
            return Ok(());
        };
        // Compare the freshly created spelling with the independent no-follow,
        // private, same-mount pin before authorizing work or pathname cleanup.
        let captured = (|| {
            let before = std::fs::symlink_metadata(&self.path).map_err(|e| e.to_string())?;
            let dir = pin.pin_stage(&self.root, &self.path)?;
            let named = dir.metadata().map_err(|e| e.to_string())?;
            if !before.is_dir() || object(&before) != object(&named) {
                return Err(STAGE_CHANGED.into());
            }
            Ok(dir)
        })();
        match captured {
            Ok(dir) => {
                self.identity = Some(dir);
                Ok(())
            }
            Err(error) => {
                self.keep();
                Err(error)
            }
        }
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn recheck(&mut self) -> Result<(), String> {
        let Some(pin) = &self._admission.restore_pin else {
            return Ok(());
        };
        let checked = (|| {
            let original = self.identity.as_ref().ok_or(STAGE_CHANGED)?;
            let current = pin.pin_stage(&self.root, &self.path)?;
            let current = current.metadata().map_err(|e| e.to_string())?;
            let original = original.metadata().map_err(|e| e.to_string())?;
            if object(&current) != object(&original) {
                return Err(STAGE_CHANGED.into());
            }
            Ok(())
        })();
        if checked.is_err() {
            // Once uncertain, never resume cleanup, even if the original name
            // reappears before this object is dropped.
            self.keep();
        }
        checked
    }
}

#[cfg(all(test, target_os = "linux"))]
const STAGE_CHANGED: &str = "Provision staging directory changed";

#[cfg(all(test, target_os = "linux"))]
fn object(m: &std::fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (m.dev(), m.ino())
}

impl Drop for Staging {
    fn drop(&mut self) {
        #[cfg(all(test, target_os = "linux"))]
        if self.temp.is_some() {
            // Best effort: unverifiable names are preserved, not repaired.
            let _ = self.recheck();
        }
        drop(self.temp.take());
    }
}
