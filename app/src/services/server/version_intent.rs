//! Read-only same-core version snapshots. Not used by Launch or publication yet.
//! Capture and revalidation perform blocking I/O. Neither acquires a reservation
//! nor authorizes a write; a successful observation is not a filesystem CAS.
use super::{
    config::METADATA_LIMIT,
    core_change::hash,
    display_name::UniqueJson,
    manager::{self, ServerMeta},
    process::ProcessManager,
    runtime::{self, ExactDirectory},
    worlds::link_like,
};
use crate::services::{catalog, provision, settings::Settings};
use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, AtomicU8, Ordering},
        Arc,
    },
};

const STALE: &str = "Version source changed; reopen the version dialog";
const INVALID: &str = "Cannot verify server metadata identity";
const EXPIRED: &str = "Version confirmation expired or already used";

#[cfg(target_os = "linux")]
type FileKey = (u64, u64, u64, i64, i64);
#[cfg(windows)]
type FileKey = super::mods::windows_file_id::FileId;

struct MetadataPin {
    // A numeric ID alone could be recycled between inspection and confirmation.
    file: File,
    key: FileKey,
}

impl MetadataPin {
    #[cfg(target_os = "linux")]
    fn open(directory: &ExactDirectory) -> Result<Self, String> {
        use super::backups::mount_id;
        use std::os::{
            fd::AsRawFd,
            unix::fs::{MetadataExt, OpenOptionsExt},
        };

        let root = directory.handle();
        let path =
            PathBuf::from(format!("/proc/self/fd/{}", root.as_raw_fd())).join(manager::META_FILE);
        // Pin without opening a FIFO or device for data access. Only read
        // through the checked object, never by looking up server.json again.
        let entry = File::options()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
            .open(path)
            .map_err(|_| INVALID)?;
        let md = entry.metadata().map_err(|_| INVALID)?;
        let mount = mount_id(&entry).map_err(|_| INVALID)?;
        if !md.is_file()
            || md.nlink() != 1
            || md.ino() == 0
            || mount != mount_id(root).map_err(|_| INVALID)?
        {
            return Err(INVALID.into());
        }
        let file =
            File::open(format!("/proc/self/fd/{}", entry.as_raw_fd())).map_err(|_| INVALID)?;
        let key = (mount, md.dev(), md.ino(), md.ctime(), md.ctime_nsec());
        Ok(Self { file, key })
    }

    #[cfg(windows)]
    fn open(path: &Path) -> Result<Self, String> {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        let file = File::options()
            .read(true)
            // FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE: keep the
            // object alive, not its name. This is not a writer or rename lock.
            .share_mode(0x1 | 0x2 | 0x4)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .map_err(|_| INVALID)?;
        // Existing disk-file, reparse, NTFS/ReFS and volume + FileId checks.
        // The display-only fallback (no identity) is never sufficient here.
        let (_, key) = super::mods::windows_file_id::inspect(&file).map_err(|_| INVALID)?;
        Ok(Self {
            file,
            key: key.ok_or(INVALID)?,
        })
    }
}

fn check_root(root: &Path) -> Result<(), String> {
    let md = fs::symlink_metadata(root).map_err(|_| INVALID)?;
    if !md.is_dir() || link_like(&md) {
        return Err(INVALID.into());
    }
    Ok(())
}

fn observe(
    directory: &ExactDirectory,
    settings: &Settings,
    id: &str,
) -> Result<(MetadataPin, Vec<u8>), String> {
    check_root(&settings.servers_dir())?;
    directory.recheck(settings, id)?;
    #[cfg(target_os = "linux")]
    let open = || MetadataPin::open(directory);
    #[cfg(windows)]
    let open = || MetadataPin::open(&manager::meta_path(&settings.server_folder(id)));

    let pin = open()?;
    let mut bytes = Vec::new();
    (&pin.file)
        .take(METADATA_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| INVALID)?;
    if bytes.len() as u64 > METADATA_LIMIT || open()?.key != pin.key {
        return Err(INVALID.into());
    }
    directory.recheck(settings, id)?;
    check_root(&settings.servers_dir())?;
    Ok((pin, bytes))
}

fn check_context(pm: &ProcessManager, settings: &Settings, epoch: u64) -> Result<(), String> {
    // Do not hold configuration across a metadata read or wait on a UI lock.
    let configuration = pm.configuration.try_lock().map_err(|_| STALE)?;
    pm.check_admission()?;
    runtime::check_directory(&configuration, settings)?;
    if configuration.is_none() || pm.directory_epoch.load(Ordering::Acquire) != epoch {
        return Err(STALE.into());
    }
    Ok(())
}

/// Sample at selection time, not on confirmation. Only the committed settings
/// and epoch acquired together can be supplied to a later blocking inspection.
pub struct VersionSnapshot {
    settings: Settings,
    epoch_owner: Arc<AtomicU64>,
    epoch: u64,
}

impl VersionSnapshot {
    pub fn from_core(core: &crate::app_core::CoreState) -> Result<Self, String> {
        Self::sample(&core.process, &core.settings)
    }

    fn sample(
        pm: &ProcessManager,
        committed: &tokio::sync::Mutex<Settings>,
    ) -> Result<Self, String> {
        // Same lock order as save_settings. No I/O while either guard is held.
        let settings = committed.try_lock().map_err(|_| STALE)?;
        let configuration = pm.configuration.try_lock().map_err(|_| STALE)?;
        pm.check_admission()?;
        if configuration.as_ref() != Some(&settings.servers_dir()) {
            return Err(STALE.into());
        }
        Ok(Self {
            settings: settings.clone(),
            epoch_owner: pm.directory_epoch.clone(),
            epoch: pm.directory_epoch.load(Ordering::Acquire),
        })
    }
}

/// Immutable, process-local source. The raw digest includes unknown JSON
/// extensions and whitespace, unlike a hash of a reserialized ServerMeta.
pub struct VersionBaseline {
    root: PathBuf,
    directory: ExactDirectory,
    epoch_owner: Arc<AtomicU64>,
    epoch: u64,
    pin: MetadataPin,
    digest: String,
    meta: ServerMeta,
}

impl VersionBaseline {
    /// Use the original selection snapshot. Call outside the configuration
    /// lock and off the UI thread. Never resample to make a stale selection fit.
    pub fn capture(
        pm: &ProcessManager,
        snapshot: &VersionSnapshot,
        id: &str,
    ) -> Result<Self, String> {
        if !Arc::ptr_eq(&pm.directory_epoch, &snapshot.epoch_owner) {
            return Err(STALE.into());
        }
        let settings = &snapshot.settings;
        let epoch = snapshot.epoch;
        check_context(pm, settings, epoch)?;
        #[cfg(windows)]
        if id.contains(':') {
            return Err(INVALID.into());
        }
        let root = settings.servers_dir();
        check_root(&root)?;
        let directory = ExactDirectory::open(settings, id)?;
        let (pin, bytes) = observe(&directory, settings, id)?;
        if bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
            return Err(INVALID.into());
        }
        serde_json::from_slice::<UniqueJson>(&bytes).map_err(|_| INVALID)?;
        let meta: ServerMeta = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
        if meta.id != id
            || !provision::CORES.contains(&meta.core.as_str())
            || meta.is_proxy != (meta.core == "velocity")
        {
            return Err(INVALID.into());
        }
        let source = Self {
            root,
            directory,
            epoch_owner: pm.directory_epoch.clone(),
            epoch,
            pin,
            digest: hash(&bytes),
            meta,
        };
        source.check_current(pm, settings)?;
        Ok(source)
    }

    pub fn metadata(&self) -> &ServerMeta {
        &self.meta
    }

    /// Check physical objects AND contents. Detects observed drift, not an
    /// unobserved external edit which restored the very same object and bytes.
    pub fn check_current(&self, pm: &ProcessManager, settings: &Settings) -> Result<(), String> {
        if !Arc::ptr_eq(&pm.directory_epoch, &self.epoch_owner)
            || settings.servers_dir() != self.root
        {
            return Err(STALE.into());
        }
        check_context(pm, settings, self.epoch)?;
        let (pin, bytes) = observe(&self.directory, settings, &self.meta.id)?;
        if pin.key != self.pin.key || hash(&bytes) != self.digest {
            return Err(STALE.into());
        }
        check_context(pm, settings, self.epoch)
    }
}

const PENDING: u8 = 0;
const CONFIRMED: u8 = 1;
const CANCELLED: u8 = 2;

/// One dialog proposal. A different target requires a new proposal; retire
/// the old one even when navigating A -> B -> A. No compatibility inference.
pub struct VersionIntent {
    source: VersionBaseline,
    version: String,
    loader: Option<String>,
    state: AtomicU8,
}

impl VersionIntent {
    pub fn new(
        source: VersionBaseline,
        version: &str,
        loader: Option<String>,
    ) -> Result<Arc<Self>, String> {
        let version = version.trim();
        manager::validate_version(&source.meta, version, &loader)?;
        if !catalog::needs_loader(&source.meta.core) && loader.is_some() {
            return Err("This core does not use a loader".into());
        }
        Ok(Arc::new(Self {
            source,
            version: version.into(),
            loader,
            state: AtomicU8::new(PENDING),
        }))
    }

    pub fn source(&self) -> &VersionBaseline {
        &self.source
    }

    pub fn target(&self) -> (&str, Option<&str>) {
        (&self.version, self.loader.as_deref())
    }

    /// No I/O. Only one caller can take the confirmation. Cancellation still
    /// invalidates the returned observation token; this is not a commit ticket.
    pub fn confirm(self: &Arc<Self>) -> Result<ConfirmedVersion, String> {
        self.state
            .compare_exchange(PENDING, CONFIRMED, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| EXPIRED)?;
        Ok(ConfirmedVersion(self.clone()))
    }

    pub fn cancel(&self) {
        self.state.store(CANCELLED, Ordering::Release);
    }
}

/// No Clone, no serialized token, and no publish operation.
pub struct ConfirmedVersion(Arc<VersionIntent>);

impl ConfirmedVersion {
    pub fn intent(&self) -> &VersionIntent {
        &self.0
    }

    /// Fail closed: a failed observation retires this consent permanently.
    pub fn check_current(&self, pm: &ProcessManager, settings: &Settings) -> Result<(), String> {
        self.check_with(pm, settings, || {})
    }

    fn check_with(
        &self,
        pm: &ProcessManager,
        settings: &Settings,
        after_observation: impl FnOnce(),
    ) -> Result<(), String> {
        if self.0.state.load(Ordering::Acquire) != CONFIRMED {
            return Err(EXPIRED.into());
        }
        if let Err(error) = self.0.source.check_current(pm, settings) {
            self.0.cancel();
            return Err(error);
        }
        after_observation();
        if self.0.state.load(Ordering::Acquire) != CONFIRMED {
            return Err(EXPIRED.into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
