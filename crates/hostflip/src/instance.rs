//! Single-instance lock: an advisory lock on a file in the per-user runtime/state
//! directory (`File::try_lock`: flock on Unix, LockFileEx on Windows). The OS drops
//! it when the process exits, so a crash leaves no stale lock. `run` and the tray
//! share it; a standalone `status` holds it while it talks HID++.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// Process exit code when another agent holds the lock (the systemd unit does not
/// restart on it).
pub const EXIT_ALREADY_RUNNING: u8 = 3;

pub struct InstanceLock {
    _file: File,
}

#[derive(Debug)]
pub struct AlreadyRunning(PathBuf);

impl std::fmt::Display for AlreadyRunning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "another hostflip agent is already running (lock {})",
            self.0.display()
        )
    }
}

impl std::error::Error for AlreadyRunning {}

fn lock_path() -> Result<PathBuf> {
    crate::dirs::lock_file().context("no per-user directory for the lock file")
}

fn open(path: &Path) -> Result<File> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .with_context(|| format!("open {}", path.display()))
}

pub fn acquire() -> Result<InstanceLock> {
    acquire_at(&lock_path()?)
}

/// [`acquire`] on an explicit lock file. Fails with [`AlreadyRunning`] if held.
pub fn acquire_at(path: &Path) -> Result<InstanceLock> {
    let file = open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(InstanceLock { _file: file }),
        Err(TryLockError::WouldBlock) => Err(AlreadyRunning(path.to_path_buf()).into()),
        Err(TryLockError::Error(e)) => Err(e).with_context(|| format!("lock {}", path.display())),
    }
}

/// Whether an agent holds the lock (`None` if that cannot be determined).
pub fn agent_running() -> Option<bool> {
    let file = open(&lock_path().ok()?).ok()?;
    match file.try_lock() {
        Ok(()) => Some(false),
        Err(TryLockError::WouldBlock) => Some(true),
        Err(TryLockError::Error(_)) => None,
    }
}
