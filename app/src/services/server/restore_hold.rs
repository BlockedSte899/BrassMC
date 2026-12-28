//! Immutable, positive-only record of intent to exchange a full server tree.
//! The caller supplies a previously registered, durable profile directory and
//! operation key. Neither a read nor a write acquires that authority. There
//! is deliberately no bootstrap, "clear" state, enumeration or retry grant.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fmt, fs,
    fs::{File, Metadata, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::PathBuf,
};
use uuid::Uuid;

const HEADER: &[u8] = b"ZMCRH\x01";
const DIGEST_LEN: usize = 32;
const MAX_RECORD: usize = 2048;

type Result<T> = std::result::Result<T, HoldError>;

#[derive(Debug)]
enum HoldError {
    Io(&'static str, io::Error),
    UntrustedStorage,
    InvalidIntent,
    InvalidRecord,
    WrongBinding,
}

impl fmt::Display for HoldError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(step, error) => write!(f, "Restore HOLD: {step}: {error}"),
            Self::UntrustedStorage => f.write_str("Restore HOLD storage is unsafe or changed"),
            Self::InvalidIntent => f.write_str("Invalid full restore exchange intent"),
            Self::InvalidRecord => f.write_str("Damaged or unsupported restore HOLD record"),
            Self::WrongBinding => f.write_str("Restore HOLD does not match the expected operation"),
        }
    }
}

fn at<T>(step: &'static str, result: io::Result<T>) -> Result<T> {
    result.map_err(|error| HoldError::Io(step, error))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Key {
    profile: Uuid,
    registered_root: Uuid,
    // Exact logical slot, independent of server.json and the live inode.
    slot: String,
    operation: Uuid,
}

impl Key {
    fn validate(&self) -> Result<()> {
        if self.profile.is_nil()
            || self.registered_root.is_nil()
            || self.operation.is_nil()
            || self.slot.len() > 255
            || self.slot.chars().any(char::is_control)
            || super::runtime::valid_id(&self.slot).is_err()
        {
            return Err(HoldError::InvalidIntent);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Object {
    device: u64,
    inode: u64,
}

impl From<&Metadata> for Object {
    fn from(meta: &Metadata) -> Self {
        Self {
            device: meta.dev(),
            inode: meta.ino(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Intent {
    key: Key,
    // Pre-exchange observations only; not physical authority across reboot.
    live_before: Object,
    staged_before: Object,
    source_receipt_sha256: [u8; DIGEST_LEN],
    recovery_receipt_sha256: [u8; DIGEST_LEN],
}

impl Intent {
    fn validate(&self) -> Result<()> {
        self.key.validate()?;
        if self.live_before == self.staged_before
            || self.live_before.device != self.staged_before.device
            || self.live_before.inode == 0
            || self.staged_before.inode == 0
        {
            return Err(HoldError::InvalidIntent);
        }
        Ok(())
    }

    fn body(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let raw = serde_json::to_vec(self).map_err(|_| HoldError::InvalidIntent)?;
        if HEADER.len() + DIGEST_LEN + raw.len() > MAX_RECORD {
            return Err(HoldError::InvalidIntent);
        }
        Ok(raw)
    }

    fn decode(raw: &[u8], expected: &Key) -> Result<Self> {
        let tail = raw.strip_prefix(HEADER).ok_or(HoldError::InvalidRecord)?;
        if raw.len() > MAX_RECORD || tail.len() < DIGEST_LEN {
            return Err(HoldError::InvalidRecord);
        }
        let (digest, body) = tail.split_at(DIGEST_LEN);
        // Detects accidental corruption, not hostile edits or old valid copies.
        let actual: [u8; DIGEST_LEN] = Sha256::digest(body).into();
        if digest != actual.as_slice() {
            return Err(HoldError::InvalidRecord);
        }
        let intent: Self = serde_json::from_slice(body).map_err(|_| HoldError::InvalidRecord)?;
        intent.validate().map_err(|_| HoldError::InvalidRecord)?;
        if &intent.key != expected {
            return Err(HoldError::WrongBinding);
        }
        Ok(intent)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Before {
    WriteBody,
    FileSync,
    DirectorySync,
    Readback,
}

/// Uses an already-open directory, never finds or creates one by path. The
/// caller must maintain exclusive authority and ensure that this directory is
/// outside the replaceable tree, with its own name and ancestors durable.
struct Store<'a> {
    dir: &'a File,
    mount: u64,
    uid: u32,
}

impl<'a> Store<'a> {
    fn new(dir: &'a File) -> Result<Self> {
        let store = Self {
            dir,
            mount: at(
                "identify record directory mount",
                super::backups::mount_id(dir),
            )?,
            // SAFETY: geteuid has no preconditions.
            uid: unsafe { libc::geteuid() },
        };
        store.check_dir()?;
        Ok(store)
    }

    fn check_dir(&self) -> Result<()> {
        let m = at("stat record directory", self.dir.metadata())?;
        if !m.is_dir() || m.uid() != self.uid || m.mode() & 0o077 != 0 || m.nlink() == 0 {
            return Err(HoldError::UntrustedStorage);
        }
        Ok(())
    }

    fn path(&self, key: &Key) -> PathBuf {
        PathBuf::from(format!(
            "/proc/self/fd/{}/{}.hold",
            self.dir.as_raw_fd(),
            key.operation.simple()
        ))
    }

    fn persist(&self, intent: &Intent) -> Result<()> {
        self.persist_at(intent, |_| Ok(()))
    }

    fn persist_at(
        &self,
        intent: &Intent,
        mut before: impl FnMut(Before) -> io::Result<()>,
    ) -> Result<()> {
        let body = intent.body()?;
        self.check_dir()?;
        let path = self.path(&intent.key);
        // Even an interrupted create is never retried by replacing this name.
        let mut file = at(
            "create new record",
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path),
        )?;
        let made = at("stat new record", file.metadata())?;
        self.check_file(&file, &made)?;
        at("write record header", file.write_all(HEADER))?;
        at(
            "write record digest",
            file.write_all(&Sha256::digest(&body)),
        )?;
        at("write record body", before(Before::WriteBody))?;
        at("write record body", file.write_all(&body))?;
        at("sync record file", before(Before::FileSync))?;
        at("sync record file", file.sync_all())?;
        at("sync record directory", before(Before::DirectorySync))?;
        at("sync record directory", self.dir.sync_all())?;
        at("verify published record", before(Before::Readback))?;
        let (seen, object) = self.read_entry(&intent.key)?;
        if object != Object::from(&made) || &seen != intent {
            return Err(HoldError::UntrustedStorage);
        }
        Ok(())
    }

    /// Inspect a known operation. Missing is an error, never a clean state.
    /// Even a complete record after interrupted persistence means HOLD only.
    fn read(&self, expected: &Key) -> Result<Intent> {
        self.read_entry(expected).map(|(intent, _)| intent)
    }

    fn read_entry(&self, expected: &Key) -> Result<(Intent, Object)> {
        expected.validate()?;
        self.check_dir()?;
        let path = self.path(expected);
        let first = at("find expected record", fs::symlink_metadata(&path))?;
        self.check_metadata(&first)?;
        let file = at(
            "open expected record",
            OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(&path),
        )?;
        let opened = at("stat opened record", file.metadata())?;
        self.check_file(&file, &opened)?;
        if !same_image(&first, &opened) {
            return Err(HoldError::UntrustedStorage);
        }
        let mut raw = Vec::new();
        at(
            "read expected record",
            (&file).take((MAX_RECORD + 1) as u64).read_to_end(&mut raw),
        )?;
        if raw.len() as u64 != opened.len() {
            return Err(HoldError::InvalidRecord);
        }
        if !same_image(&opened, &at("recheck record handle", file.metadata())?)
            || !same_image(
                &opened,
                &at("recheck record name", fs::symlink_metadata(path))?,
            )
        {
            return Err(HoldError::UntrustedStorage);
        }
        self.check_dir()?;
        Ok((Intent::decode(&raw, expected)?, Object::from(&opened)))
    }

    fn check_metadata(&self, m: &Metadata) -> Result<()> {
        if !m.is_file() || m.nlink() != 1 || m.uid() != self.uid || m.mode() & 0o077 != 0 {
            return Err(HoldError::UntrustedStorage);
        }
        if m.len() > MAX_RECORD as u64 {
            return Err(HoldError::InvalidRecord);
        }
        Ok(())
    }

    fn check_file(&self, file: &File, m: &Metadata) -> Result<()> {
        self.check_metadata(m)?;
        if at("identify record mount", super::backups::mount_id(file))? != self.mount {
            return Err(HoldError::UntrustedStorage);
        }
        Ok(())
    }
}

fn same_image(a: &Metadata, b: &Metadata) -> bool {
    (a.dev(), a.ino(), a.len(), a.mode(), a.uid(), a.nlink())
        == (b.dev(), b.ino(), b.len(), b.mode(), b.uid(), b.nlink())
        && (a.mtime(), a.mtime_nsec(), a.ctime(), a.ctime_nsec())
            == (b.mtime(), b.mtime_nsec(), b.ctime(), b.ctime_nsec())
}

mod tests;
