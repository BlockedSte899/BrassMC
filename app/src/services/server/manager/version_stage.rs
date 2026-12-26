//! Test-only directory handoff probe. In particular, the Windows path call
//! can move an impostor *before* a post-move identity check detects it.
use super::Settings;
use crate::services::{
    provision,
    server::{
        runtime::ExactDirectory,
        worlds::{directory_id, link_like, DirectoryId},
    },
};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

const CHANGED: &str = "Version staging directory changed; retry";
const STAGING_PREFIX: &str = ".core-staging-";
const RUNTIME_PREFIX: &str = ".runtime-";

#[cfg(target_os = "linux")]
fn handoff(source: &Path, destination: &Path) -> Result<(), String> {
    // Both names are /proc/self/fd/<pin>/leaf. publish_directory passes
    // AT_FDCWD twice, not the pinned descriptors as renameat2 arguments.
    provision::publish_directory(source, destination).map_err(|e| e.to_string())
}

#[cfg(windows)]
fn handoff(source: &Path, destination: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;

    // WinBase.h: https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-movefileexw
    // ABI cross-check: windows 0.62.2, Win32::Storage::FileSystem::MoveFileExW.
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(existing: *const u16, new: *const u16, flags: u32) -> i32;
    }
    fn wide(path: &Path) -> Vec<u16> {
        assert!(path.is_absolute());
        let mut units: Vec<_> = path.as_os_str().encode_wide().collect();
        assert!(!units.contains(&0));
        units.push(0);
        units
    }
    let source = wide(source);
    let destination = wide(destination);
    // SAFETY: both terminated UTF-16 buffers outlive the synchronous call.
    // Zero flags: no replacement request, copy fallback or delayed operation.
    if unsafe { MoveFileExW(source.as_ptr(), destination.as_ptr(), 0) } == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(())
}

fn pin(path: &Path) -> Result<DirectoryId, String> {
    let md = fs::symlink_metadata(path).map_err(|_| CHANGED)?;
    if !md.is_dir() || link_like(&md) {
        return Err(CHANGED.into());
    }
    directory_id(path, &md)
}

#[cfg(windows)]
fn deny_delete(path: &Path) -> Result<fs::File, String> {
    use std::os::windows::fs::OpenOptionsExt;
    // Same data-access sharing probe as icon_import::Target::pin_path.
    let handle = fs::OpenOptions::new()
        .access_mode(0x1 | 0x80) // LIST_DIRECTORY | READ_ATTRIBUTES
        .share_mode(0x1 | 0x2) // READ | WRITE, not DELETE
        .custom_flags(0x0200_0000 | 0x0020_0000) // BACKUP_SEMANTICS | OPEN_REPARSE_POINT
        .open(path)
        .map_err(|e| e.to_string())?;
    let md = handle.metadata().map_err(|e| e.to_string())?;
    if !md.is_dir() || link_like(&md) {
        return Err(CHANGED.into());
    }
    Ok(handle)
}

#[cfg(target_os = "linux")]
fn server_path(server: &ExactDirectory) -> PathBuf {
    use std::os::fd::AsRawFd;
    Path::new("/proc/self/fd").join(server.handle().as_raw_fd().to_string())
}

struct Scratch {
    // Installers need the normal pathname, not a parent-process procfd.
    path: PathBuf,
    // On Linux the parent pin must outlive this field's cleanup (see Stage).
    entry: PathBuf,
    pin: DirectoryId,
    remove_empty: bool,
}

impl Scratch {
    fn create(path: PathBuf, entry: PathBuf) -> Result<Self, String> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new()
                .mode(0o700)
                .create(&entry)
                .map_err(|e| e.to_string())?;
        }
        #[cfg(not(unix))]
        fs::create_dir(&entry).map_err(|e| e.to_string())?;
        Ok(Self {
            pin: pin(&entry)?,
            path,
            entry,
            remove_empty: false,
        })
    }

    fn check_at(&self, path: &Path) -> Result<(), String> {
        let current = pin(path)?;
        if current != self.pin {
            return Err(CHANGED.into());
        }
        #[cfg(target_os = "linux")]
        {
            use crate::services::server::backups::mount_id;
            let mount = |id: &DirectoryId| mount_id(id.handle()).map_err(|_| CHANGED);
            if mount(&current)? != mount(&self.pin)? {
                return Err(CHANGED.into());
            }
        }
        Ok(())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // Never recurse. Even an unchanged directory ID says nothing about
        // ownership of the files an installer or another writer put inside.
        if self.remove_empty && self.check_at(&self.entry).is_ok() {
            let _ = fs::remove_dir(&self.entry);
        }
    }
}

struct Stage<'a> {
    settings: &'a Settings,
    id: &'a str,
    // Drop the child (including its handle) before the empty parent.
    work: Scratch,
    wrapper: Scratch,
    server: ExactDirectory,
    runtime: String,
}

impl Drop for Stage<'_> {
    fn drop(&mut self) {
        // A matching child under a substituted parent is not our scratch path.
        if self.server.recheck(self.settings, self.id).is_err()
            || self.wrapper.check_at(&self.wrapper.path).is_err()
        {
            self.work.remove_empty = false;
            self.wrapper.remove_empty = false;
        }
    }
}

impl<'a> Stage<'a> {
    fn new(settings: &'a Settings, id: &'a str) -> Result<Self, String> {
        Self::new_with(settings, id, |_| Ok(()))
    }

    fn new_with(
        settings: &'a Settings,
        id: &'a str,
        after_wrapper: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<Self, String> {
        #[cfg(windows)]
        if id.contains(':') {
            return Err(CHANGED.into());
        }
        let server = ExactDirectory::open(settings, id)?;
        server.recheck(settings, id)?;
        #[cfg(target_os = "linux")]
        let root = server_path(&server);
        #[cfg(not(target_os = "linux"))]
        let root = settings.server_folder(id);
        // Only the enclosing test fixture owns the entire disposable tree.
        let name = format!("{STAGING_PREFIX}{}", uuid::Uuid::new_v4().simple());
        let mut wrapper =
            Scratch::create(settings.server_folder(id).join(&name), root.join(&name))?;
        let path = wrapper.path.join(id);
        #[cfg(target_os = "linux")]
        let entry = wrapper.pin.fd_path().join(id);
        #[cfg(not(target_os = "linux"))]
        let entry = path.clone();
        let setup = after_wrapper(&wrapper.path)
            .and_then(|()| server.recheck(settings, id))
            .and_then(|()| wrapper.check_at(&wrapper.path))
            .and_then(|()| Scratch::create(path, entry));
        let work = match setup {
            Ok(work) => work,
            Err(error) => {
                // Only a verified, empty wrapper may be retired. Failed pinning,
                // a substituted parent or any children mean retention instead.
                wrapper.remove_empty = server.recheck(settings, id).is_ok();
                return Err(error);
            }
        };
        let mut stage = Self {
            settings,
            id,
            server,
            work,
            wrapper,
            runtime: format!("{RUNTIME_PREFIX}{}", uuid::Uuid::new_v4().simple()),
        };
        stage.check()?;
        stage.work.remove_empty = true;
        stage.wrapper.remove_empty = true;
        Ok(stage)
    }

    fn work(&self) -> &Path {
        &self.work.path
    }

    fn runtime(&self) -> &str {
        &self.runtime
    }

    fn check(&self) -> Result<(), String> {
        self.server.recheck(self.settings, self.id)?;
        self.wrapper.check_at(&self.wrapper.path)?;
        self.work.check_at(self.work())?;
        #[cfg(target_os = "linux")]
        {
            use crate::services::server::backups::mount_id;
            let mount = mount_id(self.server.handle()).map_err(|_| CHANGED)?;
            for dir in [&self.wrapper, &self.work] {
                if mount_id(dir.pin.handle()).map_err(|_| CHANGED)? != mount {
                    return Err(CHANGED.into());
                }
            }
        }
        Ok(())
    }

    fn publish(
        self,
        cancel: &AtomicBool,
        save: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<(), String> {
        self.publish_with(cancel, |_| {}, |_| {}, save)
    }

    fn publish_with(
        mut self,
        cancel: &AtomicBool,
        before_move: impl FnOnce(&Path),
        after_move: impl FnOnce(&Path),
        save: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<(), String> {
        self.check()?;
        #[cfg(target_os = "linux")]
        let server = server_path(&self.server);
        #[cfg(not(target_os = "linux"))]
        let server = self.settings.server_folder(self.id);
        // Exclude deletion of both immediate parents across injection and
        // the call. The source itself has a delete-sharing DirectoryId.
        #[cfg(windows)]
        let _parents = [deny_delete(&server)?, deny_delete(&self.wrapper.path)?];
        #[cfg(windows)]
        self.check()?;
        let source = &self.work.entry;
        let destination = server.join(&self.runtime);
        self.work.check_at(source)?;
        provision::check_cancel(cancel)?;
        #[cfg(not(target_os = "linux"))]
        if crate::services::server::worlds::exists(&destination)? {
            return Err("Version runtime destination already exists".into());
        }
        before_move(&destination);
        handoff(source, &destination)?;
        self.work.remove_empty = false;
        after_move(&destination);
        // Never delete a runtime by name on failure, even if save reports
        // an error: the name or its children may now belong to someone else.
        self.server.recheck(self.settings, self.id)?;
        self.work.check_at(&destination)?;
        provision::check_cancel(cancel)?;
        save(&server)
    }
}

#[cfg(windows)]
mod handle_rename;

mod nt_completion;

#[cfg(test)]
mod tests;
