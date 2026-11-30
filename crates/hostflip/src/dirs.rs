//! Per-OS default locations (no crate: three env lookups per OS).
//!
//! | | Linux | macOS | Windows |
//! |---|---|---|---|
//! | config | `$XDG_CONFIG_HOME/hostflip/config.toml` | `~/Library/Application Support/hostflip/config.toml` | `%APPDATA%\hostflip\config.toml` |
//! | log | `$XDG_STATE_HOME/hostflip/hostflip.log` | `~/Library/Logs/hostflip/hostflip.log` | `%LOCALAPPDATA%\at.spqrk.hostflip\logs\hostflip.log` |
//! | lock | `$XDG_RUNTIME_DIR/hostflip.lock` | `~/Library/Application Support/hostflip/hostflip.lock` | `%LOCALAPPDATA%\at.spqrk.hostflip\hostflip.lock` |
//! | agent status | `hostflip-status.json` next to the lock | same | same |
//! | device cache | `$XDG_STATE_HOME/hostflip/devices.json` | `~/Library/Application Support/hostflip/devices.json` | `%LOCALAPPDATA%\at.spqrk.hostflip\devices.json` |

use std::env;
use std::path::PathBuf;

const APP: &str = "hostflip";
/// Windows local state: not `%LOCALAPPDATA%\Hostflip`, which is the Velopack install
/// root (case-insensitive, removed on uninstall).
#[cfg(windows)]
const LOCAL_APP: &str = "at.spqrk.hostflip";

fn env_dir(key: &str) -> Option<PathBuf> {
    env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

#[cfg(unix)]
fn home() -> Option<PathBuf> {
    env_dir("HOME")
}

pub fn config_file() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    let base = home().map(|h| h.join("Library/Application Support"));
    #[cfg(windows)]
    let base = env_dir("APPDATA");
    #[cfg(all(unix, not(target_os = "macos")))]
    let base = env_dir("XDG_CONFIG_HOME").or_else(|| home().map(|h| h.join(".config")));
    base.map(|b| b.join(APP).join("config.toml"))
}

pub fn log_file() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    let dir = home().map(|h| h.join("Library/Logs").join(APP));
    #[cfg(windows)]
    let dir = env_dir("LOCALAPPDATA").map(|d| d.join(LOCAL_APP).join("logs"));
    #[cfg(all(unix, not(target_os = "macos")))]
    let dir = env_dir("XDG_STATE_HOME")
        .or_else(|| home().map(|h| h.join(".local/state")))
        .map(|d| d.join(APP));
    dir.map(|d| d.join("hostflip.log"))
}

pub fn lock_file() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    let dir = home().map(|h| h.join("Library/Application Support").join(APP));
    #[cfg(windows)]
    let dir = env_dir("LOCALAPPDATA").map(|d| d.join(LOCAL_APP));
    #[cfg(all(unix, not(target_os = "macos")))]
    let dir = env_dir("XDG_RUNTIME_DIR").or_else(|| {
        env_dir("XDG_STATE_HOME")
            .or_else(|| home().map(|h| h.join(".local/state")))
            .map(|d| d.join(APP))
    });
    dir.map(|d| d.join("hostflip.lock"))
}

/// The running agent's published status (JSON), next to the lock file.
pub fn status_file() -> Option<PathBuf> {
    lock_file().map(|p| p.with_file_name("hostflip-status.json"))
}

/// The engine's persisted device identification cache.
pub fn device_cache_file() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    let dir = home().map(|h| h.join("Library/Application Support").join(APP));
    #[cfg(windows)]
    let dir = env_dir("LOCALAPPDATA").map(|d| d.join(LOCAL_APP));
    #[cfg(all(unix, not(target_os = "macos")))]
    let dir = env_dir("XDG_STATE_HOME")
        .or_else(|| home().map(|h| h.join(".local/state")))
        .map(|d| d.join(APP));
    dir.map(|d| d.join("devices.json"))
}
