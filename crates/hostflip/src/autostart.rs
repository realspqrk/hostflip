//! Start at login, per OS:
//!
//! - Windows: HKCU `Software\Microsoft\Windows\CurrentVersion\Run`, value `Hostflip` =
//!   the quoted [`launch_path`].
//! - macOS: `SMAppService.mainApp` (macOS 13+); only from the signed, installed `.app`.
//! - Linux: systemd user unit `~/.config/systemd/user/hostflip.service`
//!   (`WantedBy=graphical-session.target`).
//!
//! The tray toggles only the login entry. `hostflip autostart enable|disable` also starts
//! or stops the Linux unit now (`--now`) unless an agent already runs.

use std::fmt;
#[cfg(any(windows, test))]
use std::path::Path;
#[cfg(any(not(target_os = "macos"), test))]
use std::path::PathBuf;

use anyhow::Result;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Enabled,
    Disabled,
    /// macOS: registered, but the user has to allow it in System Settings > Login Items.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    RequiresApproval,
    /// Not possible from this copy of the program (reason).
    Unavailable(String),
}

impl State {
    pub fn is_on(&self) -> bool {
        matches!(self, State::Enabled | State::RequiresApproval)
    }
}

impl fmt::Display for State {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            State::Enabled => write!(f, "enabled"),
            State::Disabled => write!(f, "disabled"),
            State::RequiresApproval => write!(
                f,
                "enabled, waiting for approval in System Settings > General > Login Items"
            ),
            State::Unavailable(why) => write!(f, "unavailable ({why})"),
        }
    }
}

/// The program the login entry starts. Windows, installed by Velopack: the root stub
/// (`<root>\hostflip.exe`, stable across updates; the real binary lives in
/// `<root>\current\`). Otherwise the running executable.
#[cfg(not(target_os = "macos"))]
pub fn launch_path() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    #[cfg(windows)]
    if let Some(stub) = velopack_stub(&exe, |p| p.exists()) {
        return Ok(stub);
    }
    Ok(exe)
}

/// `<root>\current\<exe>` next to `<root>\Update.exe` and a `<root>\<exe>` stub:
/// that stub.
#[cfg(any(windows, test))]
fn velopack_stub(exe: &Path, exists: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    let dir = exe.parent()?;
    if !dir
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("current"))
    {
        return None;
    }
    let root = dir.parent()?;
    let stub = root.join(exe.file_name()?);
    (exists(&root.join("Update.exe")) && exists(&stub)).then_some(stub)
}

/// macOS: open System Settings > Login Items (to approve a pending login item).
pub fn open_approval() {
    #[cfg(target_os = "macos")]
    // SAFETY: plain ServiceManagement call (macOS 13+).
    unsafe {
        objc2_service_management::SMAppService::openSystemSettingsLoginItems()
    };
}

pub use imp::{disable, enable, state};

/// `hostflip autostart enable|disable|status`.
pub fn cli(action: crate::AutostartAction) -> Result<()> {
    use crate::AutostartAction as A;
    let running = crate::instance::agent_running() == Some(true);
    let s = match action {
        A::Status => state(),
        A::Enable => {
            if running && cfg!(target_os = "linux") {
                println!("an agent is already running: enabling for the next login only");
            }
            enable(!running)?
        }
        A::Disable => disable(true)?,
    };
    println!("start at login: {s}");
    Ok(())
}

#[cfg(windows)]
mod imp {
    use anyhow::{Result, bail};
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
    };

    use super::State;

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const VALUE: &str = "Hostflip";

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    /// The Run value currently stored (`None` = absent).
    fn read() -> Result<Option<String>> {
        let (key, value) = (wide(RUN), wide(VALUE));
        let mut buf = vec![0u16; 1024];
        let mut bytes = (buf.len() * 2) as u32;
        // SAFETY: valid NUL-terminated strings; `buf` holds `bytes` bytes.
        let rc = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        match rc {
            ERROR_SUCCESS => {
                let len = (bytes as usize / 2).saturating_sub(1);
                Ok(Some(String::from_utf16_lossy(&buf[..len])))
            }
            ERROR_FILE_NOT_FOUND => Ok(None),
            rc => bail!("read HKCU\\{RUN}\\{VALUE}: error {rc}"),
        }
    }

    pub fn state() -> State {
        match read() {
            Ok(Some(_)) => State::Enabled,
            Ok(None) => State::Disabled,
            Err(e) => State::Unavailable(e.to_string()),
        }
    }

    pub fn enable(_now: bool) -> Result<State> {
        let cmd = wide(&format!("\"{}\"", super::launch_path()?.display()));
        let (key, value) = (wide(RUN), wide(VALUE));
        // SAFETY: valid NUL-terminated strings; the data length includes the NUL.
        let rc = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                value.as_ptr(),
                REG_SZ,
                cmd.as_ptr().cast(),
                (cmd.len() * 2) as u32,
            )
        };
        if rc != ERROR_SUCCESS {
            bail!("write HKCU\\{RUN}\\{VALUE}: error {rc}");
        }
        Ok(state())
    }

    pub fn disable(_now: bool) -> Result<State> {
        let (key, value) = (wide(RUN), wide(VALUE));
        // SAFETY: valid NUL-terminated strings.
        let rc = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr()) };
        if rc != ERROR_SUCCESS && rc != ERROR_FILE_NOT_FOUND {
            bail!("delete HKCU\\{RUN}\\{VALUE}: error {rc}");
        }
        Ok(state())
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use anyhow::{Result, anyhow};
    use objc2_service_management::{SMAppService, SMAppServiceStatus};

    use super::State;

    /// SMAppService.mainApp registers the running bundle; a bare binary has none.
    fn bundled() -> bool {
        std::env::current_exe().is_ok_and(|p| p.to_string_lossy().contains(".app/Contents/MacOS/"))
    }

    const NOT_BUNDLED: &str = "requires the installed app";

    pub fn state() -> State {
        if !bundled() {
            return State::Unavailable(NOT_BUNDLED.into());
        }
        // SAFETY: plain ServiceManagement calls (thread-safe, macOS 13+).
        let s = unsafe { SMAppService::mainAppService().status() };
        match s {
            SMAppServiceStatus::Enabled => State::Enabled,
            SMAppServiceStatus::RequiresApproval => State::RequiresApproval,
            _ => State::Disabled,
        }
    }

    pub fn enable(_now: bool) -> Result<State> {
        if !bundled() {
            return Err(anyhow!("start at login {NOT_BUNDLED}"));
        }
        // SAFETY: as above.
        unsafe { SMAppService::mainAppService().registerAndReturnError() }
            .map_err(|e| anyhow!("SMAppService register: {}", e.localizedDescription()))?;
        let s = state();
        if s == State::RequiresApproval {
            // SAFETY: as above.
            unsafe { SMAppService::openSystemSettingsLoginItems() };
        }
        Ok(s)
    }

    pub fn disable(_now: bool) -> Result<State> {
        if !bundled() {
            return Err(anyhow!("start at login {NOT_BUNDLED}"));
        }
        if state() == State::Disabled {
            return Ok(State::Disabled);
        }
        // SAFETY: as above.
        unsafe { SMAppService::mainAppService().unregisterAndReturnError() }
            .map_err(|e| anyhow!("SMAppService unregister: {}", e.localizedDescription()))?;
        Ok(state())
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod imp {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use anyhow::{Context, Result, bail};

    use super::State;
    use crate::instance::EXIT_ALREADY_RUNNING;

    const UNIT: &str = "hostflip.service";

    fn unit_path() -> Option<PathBuf> {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .filter(|v| !v.is_empty())
                    .map(|h| PathBuf::from(h).join(".config"))
            })?;
        Some(base.join("systemd/user").join(UNIT))
    }

    /// systemd ExecStart word: double-quoted, `\`, `"`, `%` and `$` escaped.
    fn exec_word(p: &Path) -> String {
        let mut s = String::from("\"");
        for c in p.to_string_lossy().chars() {
            match c {
                '\\' | '"' => {
                    s.push('\\');
                    s.push(c);
                }
                '%' => s.push_str("%%"),
                '$' => s.push_str("$$"),
                c => s.push(c),
            }
        }
        s.push('"');
        s
    }

    pub(super) fn unit_text(exe: &Path) -> String {
        format!(
            "[Unit]\n\
             Description=Hostflip (Logitech devices follow the keyboard's Easy-Switch)\n\
             PartOf=graphical-session.target\n\
             After=graphical-session.target\n\
             \n\
             [Service]\n\
             ExecStart={} tray\n\
             Restart=on-failure\n\
             RestartSec=5\n\
             # {EXIT_ALREADY_RUNNING} = another agent holds the single-instance lock.\n\
             RestartPreventExitStatus={EXIT_ALREADY_RUNNING}\n\
             \n\
             [Install]\n\
             WantedBy=graphical-session.target\n",
            exec_word(exe)
        )
    }

    fn systemctl(args: &[&str]) -> Result<String> {
        let out = Command::new("systemctl")
            .arg("--user")
            .args(args)
            .output()
            .context("run systemctl")?;
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        // The queries answer with a non-zero exit for "disabled" / "inactive".
        if !out.status.success() && !matches!(args[0], "is-enabled" | "is-active") {
            bail!(
                "systemctl --user {}: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(stdout)
    }

    pub fn state() -> State {
        match systemctl(&["is-enabled", UNIT]) {
            Ok(s) if s == "enabled" => State::Enabled,
            Ok(_) => State::Disabled,
            Err(e) => State::Unavailable(format!("{e:#}")),
        }
    }

    pub fn enable(now: bool) -> Result<State> {
        let path = unit_path().context("no config directory for the systemd user unit")?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
        }
        std::fs::write(&path, unit_text(&super::launch_path()?))
            .with_context(|| format!("write {}", path.display()))?;
        systemctl(&["daemon-reload"])?;
        if now {
            systemctl(&["enable", "--now", UNIT])?;
        } else {
            systemctl(&["enable", UNIT])?;
        }
        Ok(state())
    }

    /// `now`: also stop the unit (from the tray this would stop the tray itself),
    /// whether or not it is still enabled (the tray may have disabled it already).
    pub fn disable(now: bool) -> Result<State> {
        let path = unit_path().context("no config directory for the systemd user unit")?;
        // active, activating (restart pending), reloading, deactivating: stop it.
        if now
            && !matches!(
                systemctl(&["is-active", UNIT])?.as_str(),
                "inactive" | "failed" | ""
            )
        {
            systemctl(&["stop", UNIT])?;
        }
        if state() == State::Enabled {
            systemctl(&["disable", UNIT])?;
        }
        if path.exists() {
            std::fs::remove_file(&path).with_context(|| format!("remove {}", path.display()))?;
            systemctl(&["daemon-reload"])?;
        }
        Ok(state())
    }
}

#[cfg(test)]
mod stub_tests {
    use std::path::Path;

    #[test]
    fn windows_login_entry_uses_the_velopack_stub() {
        let exe = Path::new("/r/current/hostflip.exe");
        let all = |_: &Path| true;
        assert_eq!(
            super::velopack_stub(exe, all).as_deref(),
            Some(Path::new("/r/hostflip.exe"))
        );
        assert_eq!(
            super::velopack_stub(Path::new("/r/Current/hostflip.exe"), all).as_deref(),
            Some(Path::new("/r/hostflip.exe"))
        );
        // No Update.exe or no stub: not a Velopack install.
        assert!(super::velopack_stub(exe, |p| p != Path::new("/r/Update.exe")).is_none());
        assert!(super::velopack_stub(exe, |p| p != Path::new("/r/hostflip.exe")).is_none());
        // A dev build.
        assert!(super::velopack_stub(Path::new("/src/target/release/hostflip.exe"), all).is_none());
        assert!(super::velopack_stub(Path::new("hostflip.exe"), all).is_none());
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::path::Path;

    #[test]
    fn unit_quotes_exec_path() {
        let t = super::imp::unit_text(Path::new("/opt/my apps/50%/host\"flip"));
        assert!(
            t.contains("ExecStart=\"/opt/my apps/50%%/host\\\"flip\" tray\n"),
            "{t}"
        );
        assert!(t.contains("WantedBy=graphical-session.target"));
        assert!(t.contains("RestartPreventExitStatus=3"));
    }
}
