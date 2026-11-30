//! Updates from GitHub Releases.
//!
//! - Windows/macOS: Velopack (`UpdateManager` + `GithubSource`, no token, no
//!   prereleases) on its own thread: a quiet check 30 s after start and every 24 h,
//!   plus a check on click. "Update to vX" downloads, then the tray stops the agent
//!   and hands over to Velopack's updater, which restarts the app with the same
//!   launch options.
//! - A downloaded update that was never installed (the restart failed or the app was
//!   killed in between) is installed by the next tray start, once it holds the
//!   single-instance lock and before the agent starts ([`apply_pending`]). A second
//!   start while an agent runs exits with "already running" and installs nothing.
//! - Linux: the menu opens the latest release page.
//!
//! [`hooks`] runs Velopack's install/uninstall/first-run handling first in `main`;
//! Velopack's own install-on-startup is off (it would run before the lock).

// Linux uses only the release link; the menu model is tested everywhere.
#![cfg_attr(target_os = "linux", allow(dead_code))]

use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::sync::OnceLock;
#[cfg(any(windows, target_os = "macos"))]
use std::sync::atomic::{AtomicBool, Ordering};

pub const REPO: &str = "https://github.com/realspqrk/hostflip";
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub const RELEASES: &str = "https://github.com/realspqrk/hostflip/releases/latest";

/// The update menu item's state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Update {
    Idle,
    Checking,
    /// Running this version, nothing newer.
    Current(String),
    Available(String),
    Downloading(String),
    /// Not installed by Velopack (dev build, copied binary).
    Unsupported,
    CheckFailed,
    InstallFailed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Req {
    Check,
    Install,
}

impl Update {
    /// Menu text and whether the item is clickable.
    pub fn item(&self) -> (String, bool) {
        match self {
            Update::Idle => ("Check for updates…".into(), true),
            Update::Checking => ("Checking…".into(), false),
            Update::Current(v) => (format!("Up to date (v{v})"), true),
            Update::Available(v) => (format!("Update to v{v} — restart"), true),
            Update::Downloading(v) => (format!("Downloading v{v}…"), false),
            Update::Unsupported => ("Updates: only in the installed app".into(), false),
            Update::CheckFailed => ("Update check failed (see log)".into(), true),
            Update::InstallFailed => ("Update failed (see log)".into(), true),
        }
    }

    /// What a click asks the update thread for.
    pub fn click(&self) -> Option<Req> {
        match self {
            Update::Idle | Update::Current(_) | Update::CheckFailed | Update::InstallFailed => {
                Some(Req::Check)
            }
            Update::Available(_) => Some(Req::Install),
            Update::Checking | Update::Downloading(_) | Update::Unsupported => None,
        }
    }

    /// The state while `req` runs.
    pub fn started(&self, req: Req) -> Update {
        match (req, self) {
            (Req::Check, _) => Update::Checking,
            (Req::Install, Update::Available(v)) => Update::Downloading(v.clone()),
            _ => self.clone(),
        }
    }

    /// After a check: `Ok(Some(v))` = v is newer. A quiet (timed) check that fails
    /// leaves the item as it was; the log has the error.
    pub fn checked(
        &self,
        quiet: bool,
        result: Result<Option<String>, ()>,
        current: &str,
    ) -> Update {
        match (self, result) {
            (Update::Downloading(_) | Update::Unsupported, _) => self.clone(),
            (_, Ok(Some(v))) => Update::Available(v),
            (_, Ok(None)) => Update::Current(current.into()),
            (Update::Checking, Err(())) => Update::CheckFailed,
            (_, Err(())) if quiet => self.clone(),
            (_, Err(())) => Update::CheckFailed,
        }
    }
}

/// Options whose value is a path (`tray` / `run`): made absolute for a restart.
const PATH_OPTIONS: [&str; 2] = ["--config", "--log-file"];

static LAUNCH_ARGS: OnceLock<Vec<OsString>> = OnceLock::new();

/// Remember this launch's arguments (without the program) for a restart after an
/// update. Call at the start of `main`, before anything changes the working directory.
pub fn remember_launch_args() {
    let cwd = std::env::current_dir().ok();
    let _ = LAUNCH_ARGS.set(restart_args(std::env::args_os().skip(1), cwd.as_deref()));
}

/// The arguments a restart after an update passes: those of this launch.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
fn launch_args() -> Vec<OsString> {
    LAUNCH_ARGS.get().cloned().unwrap_or_default()
}

/// `args` with relative values of [`PATH_OPTIONS`] (`--config FILE` and
/// `--config=FILE`) made absolute against `cwd`: Velopack's updater restarts the app
/// from another working directory. Arguments after `--` stay as they are; so does an
/// `=` value that is not UTF-8.
fn restart_args(args: impl IntoIterator<Item = OsString>, cwd: Option<&Path>) -> Vec<OsString> {
    let Some(cwd) = cwd else {
        return args.into_iter().collect();
    };
    let absolute = |p: &OsStr| -> OsString {
        let p = Path::new(p);
        if p.as_os_str().is_empty() || p.is_absolute() {
            p.into()
        } else {
            cwd.join(p).into()
        }
    };
    let mut out = Vec::new();
    let mut value_next = false;
    let mut options_done = false;
    for arg in args {
        if options_done {
            out.push(arg);
            continue;
        }
        if value_next {
            value_next = false;
            out.push(absolute(&arg));
            continue;
        }
        let rewritten = arg.to_str().and_then(|a| {
            if a == "--" {
                options_done = true;
                return None;
            }
            if PATH_OPTIONS.contains(&a) {
                value_next = true;
                return None;
            }
            PATH_OPTIONS.iter().find_map(|o| {
                let v = a.strip_prefix(o)?.strip_prefix('=')?;
                let mut r = OsString::from(format!("{o}="));
                r.push(absolute(OsStr::new(v)));
                Some(r)
            })
        });
        out.push(rewritten.unwrap_or(arg));
    }
    out
}

/// Velopack startup handling; must run before anything else in `main`. Install,
/// update and uninstall hooks (Windows) exit the process. First run after install:
/// turn on start at login. Never installs a downloaded update here: that waits for
/// the single-instance lock ([`apply_pending`]).
#[cfg(any(windows, target_os = "macos"))]
pub fn hooks() {
    let app = velopack::VelopackApp::build()
        .set_auto_apply_on_startup(false)
        .on_first_run(|v| {
            let msg = match crate::autostart::enable(false) {
                Ok(s) => format!("first run of {v}: start at login {s}"),
                Err(e) => format!("first run of {v}: start at login: {e:#}"),
            };
            log_line(&msg);
        })
        .on_restarted(|_| RESTARTED.store(true, Ordering::Relaxed));
    #[cfg(windows)]
    let app = app.on_before_uninstall_fast_callback(|_| {
        if let Err(e) = crate::autostart::disable(false) {
            log_line(&format!("uninstall: start at login: {e:#}"));
        }
    });
    let mut app = app;
    app.run();
}

/// This process was started by Velopack's updater after an install.
#[cfg(any(windows, target_os = "macos"))]
static RESTARTED: AtomicBool = AtomicBool::new(false);

/// Tray start, holding the single-instance lock, before the agent starts: install a
/// downloaded update that is still pending. `true`: Velopack's updater is waiting for
/// this process to exit, then installs and restarts Hostflip with the same launch
/// options; the caller releases the lock and exits at once. `false`: nothing to
/// install (or it failed; logged), carry on. Skipped right after an updater restart,
/// so a broken package cannot cause a restart loop.
#[cfg(any(windows, target_os = "macos"))]
pub fn apply_pending(log: &crate::logfile::Log) -> bool {
    use velopack::UpdateManager;
    use velopack::sources::NoneSource;

    let Ok(manager) = UpdateManager::new(NoneSource {}, None, None) else {
        return false; // not the installed app
    };
    let Some(asset) = manager.get_update_pending_restart() else {
        return false;
    };
    let current = manager.get_current_version_as_string();
    if RESTARTED.load(Ordering::Relaxed) {
        log.warn(&format!(
            "updates: {} is still pending after a restart; running {current}",
            asset.Version
        ));
        return false;
    }
    log.info(&format!(
        "updates: installing the downloaded {} (running {current}); Hostflip restarts",
        asset.Version
    ));
    match manager.wait_exit_then_apply_updates(&asset, false, true, launch_args()) {
        Ok(()) => true,
        Err(e) => {
            log.warn(&format!("updates: install {} failed: {e}", asset.Version));
            false
        }
    }
}

/// One line to the default log file (and stderr), before any agent log exists.
#[cfg(any(windows, target_os = "macos"))]
fn log_line(msg: &str) {
    match crate::logfile::Log::new(crate::dirs::log_file().as_deref(), false) {
        Ok(log) => log.info(msg),
        Err(e) => eprintln!("{msg} (log file: {e:#})"),
    }
}

#[cfg(any(windows, target_os = "macos"))]
pub use velo::{Applier, Event, Updater};

#[cfg(any(windows, target_os = "macos"))]
mod velo {
    use std::sync::mpsc::{self, RecvTimeoutError, Sender};
    use std::time::{Duration, Instant};

    use velopack::sources::GithubSource;
    use velopack::{UpdateCheck, UpdateInfo, UpdateManager};

    use super::{REPO, Req};
    use crate::logfile::Log;

    const FIRST_CHECK: Duration = Duration::from_secs(30);
    const EVERY: Duration = Duration::from_secs(24 * 60 * 60);

    /// Hands over to Velopack's updater, which waits for this process to exit,
    /// installs and restarts the app with this launch's arguments. Call after the
    /// agent has stopped.
    pub type Applier = Box<dyn FnOnce() -> Result<(), String> + Send>;

    pub enum Event {
        Unsupported,
        Checked {
            quiet: bool,
            result: Result<Option<String>, ()>,
            current: String,
        },
        Downloaded(Applier),
        InstallFailed,
    }

    /// Handle to the update thread; dropping it ends the thread.
    pub struct Updater {
        tx: Sender<Req>,
    }

    impl Updater {
        pub fn spawn(log: Log, notify: impl Fn(Event) + Send + 'static) -> Updater {
            let (tx, rx) = mpsc::channel::<Req>();
            let spawned = std::thread::Builder::new()
                .name("updates".into())
                .spawn(move || {
                    let manager = match UpdateManager::new(
                        GithubSource::new(REPO, None, false),
                        None,
                        None,
                    ) {
                        Ok(m) => m,
                        Err(e) => {
                            log.info(&format!("updates: off, not the installed app ({e})"));
                            notify(Event::Unsupported);
                            return;
                        }
                    };
                    let current = manager.get_current_version_as_string();
                    let mut latest: Option<UpdateInfo> = None;
                    let mut next = Instant::now() + FIRST_CHECK;
                    loop {
                        let req =
                            match rx.recv_timeout(next.saturating_duration_since(Instant::now())) {
                                Ok(r) => Some(r),
                                Err(RecvTimeoutError::Timeout) => {
                                    next = Instant::now() + EVERY;
                                    None
                                }
                                Err(RecvTimeoutError::Disconnected) => return,
                            };
                        match req {
                            None | Some(Req::Check) => {
                                let quiet = req.is_none();
                                let result = match manager.check_for_updates() {
                                    Ok(UpdateCheck::UpdateAvailable(info)) => {
                                        let v = info.TargetFullRelease.Version.clone();
                                        log.info(&format!(
                                            "updates: {v} available (running {current})"
                                        ));
                                        latest = Some(*info);
                                        Ok(Some(v))
                                    }
                                    Ok(
                                        UpdateCheck::NoUpdateAvailable | UpdateCheck::RemoteIsEmpty,
                                    ) => {
                                        if !quiet {
                                            log.info(&format!("updates: {current} is current"));
                                        }
                                        latest = None;
                                        Ok(None)
                                    }
                                    Err(e) => {
                                        log.warn(&format!("updates: check failed: {e}"));
                                        Err(())
                                    }
                                };
                                notify(Event::Checked {
                                    quiet,
                                    result,
                                    current: current.clone(),
                                });
                            }
                            Some(Req::Install) => {
                                let Some(info) = latest.clone() else {
                                    notify(Event::InstallFailed);
                                    continue;
                                };
                                let v = &info.TargetFullRelease.Version;
                                log.info(&format!("updates: downloading {v}"));
                                match manager.download_updates(&info, None) {
                                    Ok(()) => {
                                        let m = manager.clone();
                                        notify(Event::Downloaded(Box::new(move || {
                                            m.wait_exit_then_apply_updates(
                                                &info,
                                                false,
                                                true,
                                                super::launch_args(),
                                            )
                                            .map_err(|e| e.to_string())
                                        })));
                                    }
                                    Err(e) => {
                                        log.warn(&format!("updates: download {v} failed: {e}"));
                                        notify(Event::InstallFailed);
                                    }
                                }
                            }
                        }
                    }
                });
            if let Err(e) = spawned {
                eprintln!("updates: spawn thread: {e}");
            }
            Updater { tx }
        }

        pub fn send(&self, r: Req) {
            let _ = self.tx.send(r);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn cwd() -> PathBuf {
        PathBuf::from(if cfg!(windows) { r"C:\work" } else { "/work" })
    }

    fn os(v: &[&str]) -> Vec<OsString> {
        v.iter().map(OsString::from).collect()
    }

    #[test]
    fn restart_args_make_paths_absolute() {
        let abs = cwd().join("abs.toml");
        let got = restart_args(
            os(&[
                "tray",
                "--config",
                "hostflip.toml",
                "--log-file=logs/hostflip.log",
                "--experimental-ble",
                "-v",
            ]),
            Some(&cwd()),
        );
        let mut log_file = OsString::from("--log-file=");
        log_file.push(cwd().join("logs/hostflip.log"));
        assert_eq!(
            got,
            vec![
                OsString::from("tray"),
                "--config".into(),
                cwd().join("hostflip.toml").into(),
                log_file,
                "--experimental-ble".into(),
                "-v".into(),
            ]
        );
        // Absolute paths and the bare default launch stay as they are.
        let a = vec![OsString::from("--config"), abs.clone().into()];
        assert_eq!(restart_args(a.clone(), Some(&cwd())), a);
        assert_eq!(restart_args(os(&[]), Some(&cwd())), Vec::<OsString>::new());
    }

    #[test]
    fn restart_args_leave_the_rest() {
        // No working directory: unchanged.
        let a = os(&["tray", "--config", "c.toml", "--log-file=l.log"]);
        assert_eq!(restart_args(a.clone(), None), a);
        // An empty `=` value and a path option without its value.
        let a = os(&["tray", "--log-file=", "--config"]);
        assert_eq!(restart_args(a.clone(), Some(&cwd())), a);
        // Nothing after `--`.
        let a = os(&["tray", "--", "--config", "c.toml"]);
        assert_eq!(restart_args(a.clone(), Some(&cwd())), a);
        // Other options keep their values, even path-like ones.
        let a = os(&["tray", "-v", "x.toml"]);
        assert_eq!(restart_args(a.clone(), Some(&cwd())), a);
    }

    #[test]
    fn item_texts() {
        assert_eq!(Update::Idle.item(), ("Check for updates…".into(), true));
        assert_eq!(Update::Checking.item(), ("Checking…".into(), false));
        assert_eq!(
            Update::Current("0.2.0".into()).item(),
            ("Up to date (v0.2.0)".into(), true)
        );
        assert_eq!(
            Update::Available("0.3.0".into()).item(),
            ("Update to v0.3.0 — restart".into(), true)
        );
        assert_eq!(
            Update::Unsupported.item(),
            ("Updates: only in the installed app".into(), false)
        );
        assert_eq!(
            Update::CheckFailed.item(),
            ("Update check failed (see log)".into(), true)
        );
        assert!(!Update::Downloading("0.3.0".into()).item().1);
    }

    #[test]
    fn clicks_check_or_install() {
        assert_eq!(Update::Idle.click(), Some(Req::Check));
        assert_eq!(Update::Current("1".into()).click(), Some(Req::Check));
        assert_eq!(Update::CheckFailed.click(), Some(Req::Check));
        assert_eq!(Update::InstallFailed.click(), Some(Req::Check));
        assert_eq!(Update::Available("2".into()).click(), Some(Req::Install));
        assert_eq!(Update::Checking.click(), None);
        assert_eq!(Update::Downloading("2".into()).click(), None);
        assert_eq!(Update::Unsupported.click(), None);
        assert_eq!(Update::Idle.started(Req::Check), Update::Checking);
        assert_eq!(
            Update::Available("2".into()).started(Req::Install),
            Update::Downloading("2".into())
        );
    }

    #[test]
    fn check_results() {
        let newer = Ok(Some("0.3.0".to_string()));
        assert_eq!(
            Update::Checking.checked(false, newer.clone(), "0.2.0"),
            Update::Available("0.3.0".into())
        );
        assert_eq!(
            Update::Idle.checked(true, newer.clone(), "0.2.0"),
            Update::Available("0.3.0".into())
        );
        assert_eq!(
            Update::Checking.checked(false, Ok(None), "0.2.0"),
            Update::Current("0.2.0".into())
        );
        assert_eq!(
            Update::Checking.checked(false, Err(()), "0.2.0"),
            Update::CheckFailed
        );
        // A quiet check stays quiet on failure, unless a click is waiting for it.
        assert_eq!(Update::Idle.checked(true, Err(()), "0.2.0"), Update::Idle);
        assert_eq!(
            Update::Available("0.3.0".into()).checked(true, Err(()), "0.2.0"),
            Update::Available("0.3.0".into())
        );
        assert_eq!(
            Update::Checking.checked(true, Err(()), "0.2.0"),
            Update::CheckFailed
        );
        // A download in progress is not interrupted by a timed check.
        let d = Update::Downloading("0.3.0".into());
        assert_eq!(d.checked(true, Ok(None), "0.2.0"), d);
        assert_eq!(
            Update::Unsupported.checked(false, newer, "0.2.0"),
            Update::Unsupported
        );
    }
}
