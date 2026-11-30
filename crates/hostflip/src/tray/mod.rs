//! Tray / menu-bar app: the agent plus a `tray-icon` icon with a `muda` menu.
//!
//! The agent (driver, readers, workers) runs on its own threads. This thread owns the
//! icon and the menu (muda items are not `Send`). Status changes, menu clicks,
//! Ctrl-C/SIGTERM, the agent's exit, the 30 s login-entry poll and update results
//! arrive over one channel plus a per-OS wake:
//!
//! - Linux: ksni serves the StatusNotifierItem on its own thread; this thread blocks
//!   on the channel. No GTK.
//! - Windows: a Win32 message loop (tray-icon's hidden window lives on this thread);
//!   wake = `PostMessage` to a message-only window, which the menu's modal loop also
//!   dispatches (thread messages would be dropped there).
//! - macOS: the NSApplication run loop on the main thread (Accessory policy: menu bar
//!   only, no Dock icon); wake = `dispatch_async_f` on the main queue.
//!
//! A config error does not end the tray: it shows "Config error — see log" with
//! Open log, the update item and Quit, and the agent is not started.

mod icon;
mod view;

#[cfg(any(windows, target_os = "macos"))]
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;
#[cfg(any(windows, target_os = "macos"))]
use std::sync::mpsc::Receiver;
use std::sync::mpsc::{self, Sender};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use tray_icon::menu::{
    CheckMenuItem, Menu, MenuEvent, MenuEventHandler, MenuId, MenuItem, PredefinedMenuItem, Submenu,
};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::autostart;
use crate::driver::{Command, Msg};
use crate::engine::{State, Status};
use crate::logfile::Log;
use crate::updates;
use icon::Glyph;
use view::LoginClick;

/// Menu lines are cut here (Windows tooltips hold 127 characters).
const MAX_LINE: usize = 70;
/// How often the login entry is re-read (changes made in System Settings, systemctl).
const LOGIN_POLL: Duration = Duration::from_secs(30);

enum UiMsg {
    Status(Status),
    Menu(MenuId),
    Quit,
    /// The driver thread ended (`Some` = its error).
    AgentExited(Option<String>),
    /// The login entry, read at `at` off the main thread.
    Login {
        at: Instant,
        state: autostart::State,
    },
    #[cfg(any(windows, target_os = "macos"))]
    Update(updates::Event),
}

#[derive(Clone)]
struct UiTx(Sender<UiMsg>);

impl UiTx {
    /// `false` once the UI is gone.
    fn send(&self, m: UiMsg) -> bool {
        let ok = self.0.send(m).is_ok();
        if ok {
            platform::wake();
        }
        ok
    }
}

/// `hostflip` / `hostflip tray`. Must run on the main thread (macOS).
pub fn run(args: crate::RunArgs) -> Result<()> {
    platform::init()?;
    let (tx, rx) = mpsc::channel();
    let tx = UiTx(tx);
    let base = crate::base(&args)?;
    // Under the lock, before the agent: a downloaded update still pending is installed
    // now (Velopack's updater waits for this process to exit, then restarts Hostflip).
    #[cfg(any(windows, target_os = "macos"))]
    if updates::apply_pending(&base.log) {
        drop(base);
        return Ok(());
    }
    // A config error keeps the tray up (logged by load_config); the agent stays off.
    let agent = match crate::load_config(&args, &base.log) {
        Ok(maps) => {
            let stx = tx.clone();
            Some(crate::start_agent(
                &args,
                &base.log,
                maps,
                Some(Box::new(move |s: &Status| {
                    stx.send(UiMsg::Status(s.clone()));
                })),
            )?)
        }
        Err(_) => None,
    };
    let cmd = match agent {
        Some(agent) => {
            let cmd = agent.commands();
            let wtx = tx.clone();
            std::thread::Builder::new()
                .name("agent-wait".into())
                .spawn(move || {
                    let err = agent.join().err().map(|e| format!("{e:#}"));
                    wtx.send(UiMsg::AgentExited(err));
                })
                .context("spawn agent-wait thread")?;
            Some(cmd)
        }
        None => None,
    };
    let ctx = tx.clone();
    ctrlc::set_handler(move || {
        ctx.send(UiMsg::Quit);
    })?;
    let mtx = tx.clone();
    let on_menu: MenuEventHandler = Arc::new(move |e: MenuEvent| {
        mtx.send(UiMsg::Menu(e.id));
    });
    MenuEvent::set_event_handler(Some(on_menu));
    // Clicks and hovers are not used; without a handler they pile up in a channel.
    TrayIconEvent::set_event_handler(Some(|_| {}));

    let ltx = tx.clone();
    std::thread::Builder::new()
        .name("login-poll".into())
        .spawn(move || {
            loop {
                std::thread::sleep(LOGIN_POLL);
                let at = Instant::now();
                let state = autostart::state();
                if !ltx.send(UiMsg::Login { at, state }) {
                    return;
                }
            }
        })
        .context("spawn login-poll thread")?;

    #[cfg(any(windows, target_os = "macos"))]
    let updater = {
        let utx = tx.clone();
        updates::Updater::spawn(base.log.clone(), move |e| {
            utx.send(UiMsg::Update(e));
        })
    };

    let crate::Base {
        log,
        log_path,
        lock,
    } = base;
    let code = platform::run(
        move || {
            Ui::new(
                cmd,
                log,
                log_path,
                lock,
                #[cfg(any(windows, target_os = "macos"))]
                updater,
            )
        },
        rx,
    );
    match code {
        0 => Ok(()),
        _ => anyhow::bail!("tray stopped with an error (see the log)"),
    }
}

/// The items that exist only while the agent runs.
struct AgentUi {
    cmd: Sender<Msg>,
    keyboard: MenuItem,
    followers: MenuItem,
    last: MenuItem,
    pause: MenuItem,
    login: CheckMenuItem,
    login_state: autostart::State,
    /// Polled login states read before this are stale.
    login_changed: Instant,
    paused: bool,
}

impl AgentUi {
    fn set_login(&mut self, s: autostart::State) {
        let v = view::login(&s);
        self.login.set_text(&v.text);
        self.login.set_enabled(v.enabled);
        self.login.set_checked(v.checked);
        self.login_state = s;
    }
}

struct Ui {
    tray: TrayIcon,
    status: MenuItem,
    update: MenuItem,
    open_log: MenuItem,
    repo: MenuItem,
    quit: MenuItem,
    /// `None`: config error, the agent was not started.
    agent: Option<AgentUi>,
    glyph: Glyph,
    log: Log,
    log_path: Option<PathBuf>,
    quitting: bool,
    #[cfg(any(windows, target_os = "macos"))]
    updater: updates::Updater,
    #[cfg(any(windows, target_os = "macos"))]
    update_state: updates::Update,
    /// A downloaded update, applied once the agent has stopped.
    #[cfg(any(windows, target_os = "macos"))]
    apply: Option<updates::Applier>,
    _lock: crate::instance::InstanceLock,
}

fn glyph_icon(g: Glyph) -> Result<Icon> {
    let (rgba, n) = icon::rgba(g);
    Ok(Icon::from_rgba(rgba, n, n)?)
}

fn line(s: String) -> String {
    view::clip(&s, MAX_LINE)
}

impl Ui {
    fn new(
        cmd: Option<Sender<Msg>>,
        log: Log,
        log_path: Option<PathBuf>,
        lock: crate::instance::InstanceLock,
        #[cfg(any(windows, target_os = "macos"))] updater: updates::Updater,
    ) -> Result<Ui> {
        let info = |t: &str| MenuItem::new(t, false, None);
        #[cfg(target_os = "linux")]
        let update = MenuItem::new("Download updates…", true, None);
        #[cfg(any(windows, target_os = "macos"))]
        let update = {
            let (text, enabled) = updates::Update::Idle.item();
            MenuItem::new(text, enabled, None)
        };
        let open_log = MenuItem::new("Open log", log_path.is_some(), None);
        let repo = MenuItem::new("github.com/realspqrk/hostflip", true, None);
        let about = Submenu::with_items(
            "About Hostflip",
            true,
            &[
                &info(&format!("Hostflip {}", env!("CARGO_PKG_VERSION"))),
                &info("Not affiliated with Logitech"),
                &repo,
            ],
        )?;
        let quit = MenuItem::new("Quit", true, None);
        let menu = Menu::new();
        let sep = PredefinedMenuItem::separator;
        let (status, agent, glyph) = match cmd {
            Some(cmd) => {
                let status = info("Hostflip: starting");
                let login_state = autostart::state();
                let mut a = AgentUi {
                    cmd,
                    keyboard: info("Keyboard: none here"),
                    followers: info("Followers: none online"),
                    last: info(&view::last_line(None)),
                    pause: MenuItem::new("Pause", true, None),
                    login: CheckMenuItem::new("Start at login", true, false, None),
                    login_state: login_state.clone(),
                    login_changed: Instant::now(),
                    paused: false,
                };
                a.set_login(login_state.clone());
                menu.append_items(&[
                    &status,
                    &a.keyboard,
                    &a.followers,
                    &a.last,
                    &sep(),
                    &a.pause,
                    &a.login,
                    &update,
                    &open_log,
                    &about,
                    &sep(),
                    &quit,
                ])?;
                log.info(&format!("tray ready; start at login: {login_state}"));
                (status, Some(a), Glyph::Ready)
            }
            None => {
                let status = info(view::CONFIG_ERROR);
                menu.append_items(&[&status, &sep(), &update, &open_log, &about, &sep(), &quit])?;
                log.warn("tray ready; agent not started (config error)");
                (status, None, Glyph::Warning)
            }
        };
        let tooltip = view::tooltip(&status.text());
        let b = TrayIconBuilder::new()
            .with_id("hostflip")
            .with_menu(Box::new(menu))
            .with_tooltip(line(tooltip));
        #[cfg(target_os = "macos")]
        let b = b.with_icon_templated(glyph_icon(glyph)?);
        #[cfg(not(target_os = "macos"))]
        let b = b.with_icon(glyph_icon(glyph)?);
        #[cfg(target_os = "linux")]
        let b = b.with_title("Hostflip");
        let tray = b.build().context("create the tray icon")?;
        Ok(Ui {
            tray,
            status,
            update,
            open_log,
            repo,
            quit,
            agent,
            glyph,
            log,
            log_path,
            quitting: false,
            #[cfg(any(windows, target_os = "macos"))]
            updater,
            #[cfg(any(windows, target_os = "macos"))]
            update_state: updates::Update::Idle,
            #[cfg(any(windows, target_os = "macos"))]
            apply: None,
            _lock: lock,
        })
    }

    /// `Some(exit code)` ends the loop.
    fn handle(&mut self, m: UiMsg) -> Option<i32> {
        match m {
            UiMsg::Status(s) => self.show(&s),
            UiMsg::Menu(id) => return self.clicked(&id),
            UiMsg::Quit => return self.quit(),
            UiMsg::Login { at, state } => {
                if let Some(a) = &mut self.agent
                    && at >= a.login_changed
                    && state != a.login_state
                {
                    self.log.info(&format!(
                        "start at login: {state} (changed outside the app)"
                    ));
                    a.set_login(state);
                }
            }
            #[cfg(any(windows, target_os = "macos"))]
            UiMsg::Update(e) => return self.update_event(e),
            UiMsg::AgentExited(err) => {
                let code = match (err, self.quitting) {
                    (None, true) => {
                        self.log.info("stopped");
                        0
                    }
                    (None, false) => {
                        self.log.warn("agent stopped unexpectedly");
                        1
                    }
                    (Some(e), _) => {
                        self.log.warn(&format!("agent failed: {e}"));
                        1
                    }
                };
                return Some(self.finish(code));
            }
        }
        None
    }

    /// Last step before exit: hand a downloaded update to Velopack's updater.
    fn finish(&mut self, code: i32) -> i32 {
        #[cfg(any(windows, target_os = "macos"))]
        if let Some(apply) = self.apply.take() {
            return match apply() {
                Ok(()) => {
                    self.log.info("updates: installing, Hostflip restarts");
                    0
                }
                Err(e) => {
                    self.log.warn(&format!("updates: install failed: {e}"));
                    1
                }
            };
        }
        code
    }

    fn show(&mut self, s: &Status) {
        if self.quitting {
            return;
        }
        let Some(a) = &mut self.agent else { return };
        let status = view::status_line(&s.state, view::OS);
        a.keyboard.set_text(line(format!(
            "Keyboard: {}",
            s.leader.as_deref().unwrap_or("none here")
        )));
        a.followers.set_text(line(if s.followers.is_empty() {
            "Followers: none online".into()
        } else {
            format!("Followers: {}", s.followers.join(", "))
        }));
        a.last.set_text(view::last_line(s.last.as_ref()));
        a.paused = s.state == State::Paused;
        a.pause.set_text(if a.paused { "Resume" } else { "Pause" });
        let _ = self.tray.set_tooltip(Some(line(view::tooltip(&status))));
        self.status.set_text(line(status));
        self.set_glyph(view::glyph(&s.state, s.last.as_ref()));
    }

    fn set_glyph(&mut self, g: Glyph) {
        if g == self.glyph {
            return;
        }
        let Ok(icon) = glyph_icon(g) else { return };
        #[cfg(target_os = "macos")]
        let r = self.tray.set_icon_templated(Some(icon));
        #[cfg(not(target_os = "macos"))]
        let r = self.tray.set_icon(Some(icon));
        match r {
            Ok(()) => self.glyph = g,
            Err(e) => self.log.warn(&format!("tray icon: {e}")),
        }
    }

    fn clicked(&mut self, id: &MenuId) -> Option<i32> {
        if id == self.quit.id() {
            return self.quit();
        } else if id == self.update.id() {
            return self.update_clicked();
        } else if id == self.open_log.id() {
            if let Some(p) = &self.log_path {
                self.open(p.as_os_str());
            }
        } else if id == self.repo.id() {
            self.open(updates::REPO.as_ref());
        } else if let Some(a) = &mut self.agent {
            if id == a.pause.id() {
                let c = if a.paused {
                    Command::Resume
                } else {
                    Command::Pause
                };
                let _ = a.cmd.send(Msg::Command(c));
            } else if id == a.login.id() {
                self.login_clicked();
            }
        }
        None
    }

    fn login_clicked(&mut self) {
        let Some(a) = &mut self.agent else { return };
        match view::login(&a.login_state).click {
            LoginClick::Toggle => {
                // From the tray only the login entry changes; a running unit keeps running.
                let r = if a.login_state.is_on() {
                    autostart::disable(false)
                } else {
                    autostart::enable(false)
                };
                let s = match r {
                    Ok(s) => {
                        self.log.info(&format!("start at login: {s}"));
                        s
                    }
                    Err(e) => {
                        self.log.warn(&format!("start at login: {e:#}"));
                        autostart::state()
                    }
                };
                a.login_changed = Instant::now();
                a.set_login(s);
            }
            LoginClick::Approve => {
                autostart::open_approval();
                // The click toggled the check mark; put it back.
                a.set_login(a.login_state.clone());
            }
            LoginClick::Nothing => a.set_login(a.login_state.clone()),
        }
    }

    #[cfg(target_os = "linux")]
    fn update_clicked(&mut self) -> Option<i32> {
        self.open(updates::RELEASES.as_ref());
        None
    }

    #[cfg(any(windows, target_os = "macos"))]
    fn update_clicked(&mut self) -> Option<i32> {
        if self.quitting {
            return None;
        }
        if let Some(r) = self.update_state.click() {
            self.set_update(self.update_state.started(r));
            self.updater.send(r);
        }
        None
    }

    #[cfg(any(windows, target_os = "macos"))]
    fn set_update(&mut self, u: updates::Update) {
        let (text, enabled) = u.item();
        self.update.set_text(text);
        self.update.set_enabled(enabled);
        self.update_state = u;
    }

    #[cfg(any(windows, target_os = "macos"))]
    fn update_event(&mut self, e: updates::Event) -> Option<i32> {
        use updates::{Event, Update};
        match e {
            Event::Unsupported => self.set_update(Update::Unsupported),
            Event::Checked {
                quiet,
                result,
                current,
            } => self.set_update(self.update_state.checked(quiet, result, &current)),
            Event::InstallFailed => self.set_update(Update::InstallFailed),
            Event::Downloaded(apply) => {
                if self.quitting {
                    return None;
                }
                self.update.set_text("Restarting…");
                self.update.set_enabled(false);
                self.apply = Some(apply);
                self.log
                    .info("updates: downloaded; stopping the agent to install");
                return self.quit();
            }
        }
        None
    }

    fn open(&self, target: &std::ffi::OsStr) {
        if let Err(e) = platform::open(target) {
            self.log
                .warn(&format!("open {}: {e:#}", target.to_string_lossy()));
        }
    }

    /// Stop the agent; the loop ends when it has exited (at once without an agent).
    fn quit(&mut self) -> Option<i32> {
        if self.quitting {
            return None;
        }
        self.quitting = true;
        self.status.set_text("Hostflip: stopping");
        match &self.agent {
            Some(a) => {
                let _ = a.cmd.send(Msg::Command(Command::Shutdown));
                None
            }
            None => {
                self.log.info("stopped");
                Some(self.finish(0))
            }
        }
    }
}

#[cfg(any(windows, target_os = "macos"))]
thread_local! {
    /// The UI and its channel, for the per-OS callbacks (Windows window procedure,
    /// macOS main-queue block). Main thread only.
    static UI: RefCell<Option<(Ui, Receiver<UiMsg>)>> = const { RefCell::new(None) };
}

/// Handle every queued message. A nested call (a callback re-entered while the
/// outer one runs, e.g. from a modal loop) returns; the outer loop takes the rest.
#[cfg(any(windows, target_os = "macos"))]
fn drain() -> Option<i32> {
    UI.with(|cell| {
        let Ok(mut g) = cell.try_borrow_mut() else {
            return None;
        };
        let (ui, rx) = g.as_mut()?;
        while let Ok(m) = rx.try_recv() {
            if let Some(code) = ui.handle(m) {
                return Some(code);
            }
        }
        None
    })
}

#[cfg(target_os = "linux")]
mod platform {
    use std::ffi::OsStr;
    use std::process::Command;
    use std::sync::mpsc::Receiver;

    use anyhow::Result;

    use super::{Ui, UiMsg};

    pub fn init() -> Result<()> {
        Ok(())
    }

    pub fn wake() {}

    pub fn run(build: impl FnOnce() -> Result<Ui> + 'static, rx: Receiver<UiMsg>) -> i32 {
        let mut ui = match build() {
            Ok(ui) => ui,
            Err(e) => {
                eprintln!("tray: {e:#}");
                return 1;
            }
        };
        for m in rx {
            if let Some(code) = ui.handle(m) {
                return code;
            }
        }
        1
    }

    pub fn open(target: &OsStr) -> Result<()> {
        let mut child = Command::new("xdg-open").arg(target).spawn()?;
        std::thread::spawn(move || child.wait());
        Ok(())
    }
}

#[cfg(windows)]
mod platform {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicPtr, Ordering};
    use std::sync::mpsc::Receiver;

    use anyhow::{Result, bail};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, HWND_MESSAGE, MSG,
        PostMessageW, PostQuitMessage, RegisterClassW, SW_SHOWNORMAL, TranslateMessage, WM_APP,
        WNDCLASSW,
    };

    use super::{Ui, UiMsg};

    static WAKE: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(null_mut());

    fn wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(Some(0)).collect()
    }

    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if msg == WM_APP {
            if let Some(code) = super::drain() {
                // SAFETY: called on the loop's thread.
                unsafe { PostQuitMessage(code) };
            }
            return 0;
        }
        // SAFETY: forwarding the window procedure's own arguments.
        unsafe { DefWindowProcW(hwnd, msg, w, l) }
    }

    /// A message-only window: the wake target.
    pub fn init() -> Result<()> {
        let class = wide("HostflipWake".as_ref());
        // SAFETY: the class name outlives both calls; the window lives until exit.
        unsafe {
            let hinstance = GetModuleHandleW(null());
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: hinstance,
                lpszClassName: class.as_ptr(),
                ..std::mem::zeroed()
            };
            if RegisterClassW(&wc) == 0 {
                bail!("RegisterClassW: {}", std::io::Error::last_os_error());
            }
            let hwnd = CreateWindowExW(
                0,
                class.as_ptr(),
                null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                null_mut(),
                hinstance,
                null(),
            );
            if hwnd.is_null() {
                bail!("CreateWindowExW: {}", std::io::Error::last_os_error());
            }
            WAKE.store(hwnd, Ordering::Release);
        }
        Ok(())
    }

    pub fn wake() {
        let hwnd = WAKE.load(Ordering::Acquire);
        if !hwnd.is_null() {
            // SAFETY: PostMessageW is thread-safe; a stale handle only fails.
            unsafe { PostMessageW(hwnd, WM_APP, 0, 0) };
        }
    }

    pub fn run(build: impl FnOnce() -> Result<Ui> + 'static, rx: Receiver<UiMsg>) -> i32 {
        match build() {
            Ok(ui) => super::UI.with(|c| *c.borrow_mut() = Some((ui, rx))),
            Err(e) => {
                eprintln!("tray: {e:#}");
                return 1;
            }
        }
        wake(); // messages queued before the UI existed
        // SAFETY: standard message loop on the thread that owns the windows.
        let code = unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            msg.wParam as i32
        };
        super::UI.with(|c| c.borrow_mut().take());
        code
    }

    pub fn open(target: &OsStr) -> Result<()> {
        let (verb, file) = (wide("open".as_ref()), wide(target));
        // SAFETY: NUL-terminated strings; no parent window.
        let r = unsafe {
            ShellExecuteW(
                null_mut(),
                verb.as_ptr(),
                file.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            )
        };
        // Values above 32 mean success.
        if r as isize <= 32 {
            bail!("ShellExecuteW returned {}", r as isize);
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::cell::RefCell;
    use std::ffi::{OsStr, c_void};
    use std::process::Command;
    use std::sync::mpsc::Receiver;

    use anyhow::{Context, Result};
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};

    use super::{Ui, UiMsg};

    #[repr(C)]
    struct DispatchQueue {
        _private: [u8; 0],
    }

    unsafe extern "C" {
        // dispatch_get_main_queue() is a macro for this symbol (libSystem).
        static _dispatch_main_q: DispatchQueue;
        fn dispatch_async_f(
            queue: *const DispatchQueue,
            context: *mut c_void,
            work: extern "C" fn(*mut c_void),
        );
    }

    type Build = Box<dyn FnOnce() -> Result<Ui>>;

    thread_local! {
        static BUILD: RefCell<Option<Build>> = const { RefCell::new(None) };
    }

    fn mtm() -> Result<MainThreadMarker> {
        MainThreadMarker::new().context("the tray must run on the main thread")
    }

    pub fn init() -> Result<()> {
        let app = NSApplication::sharedApplication(mtm()?);
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        Ok(())
    }

    /// On the main thread, once the run loop runs: build the UI (first call), then
    /// handle the queued messages.
    extern "C" fn on_main(_: *mut c_void) {
        if let Some(build) = BUILD.with(|b| b.borrow_mut().take()) {
            match build() {
                Ok(ui) => {
                    let rx = RX.with(|r| r.borrow_mut().take());
                    if let Some(rx) = rx {
                        super::UI.with(|c| *c.borrow_mut() = Some((ui, rx)));
                    }
                }
                Err(e) => {
                    eprintln!("tray: {e:#}");
                    std::process::exit(1);
                }
            }
        }
        if let Some(code) = super::drain() {
            // Drop the status item and the lock before leaving NSApplication's loop.
            super::UI.with(|c| c.borrow_mut().take());
            std::process::exit(code);
        }
    }

    thread_local! {
        static RX: RefCell<Option<Receiver<UiMsg>>> = const { RefCell::new(None) };
    }

    pub fn wake() {
        // SAFETY: the main queue is a process-lifetime object; dispatch_async_f is
        // thread-safe and `on_main` ignores its context.
        unsafe { dispatch_async_f(&raw const _dispatch_main_q, std::ptr::null_mut(), on_main) };
    }

    pub fn run(build: impl FnOnce() -> Result<Ui> + 'static, rx: Receiver<UiMsg>) -> i32 {
        BUILD.with(|b| *b.borrow_mut() = Some(Box::new(build)));
        RX.with(|r| *r.borrow_mut() = Some(rx));
        wake();
        match mtm() {
            Ok(m) => NSApplication::sharedApplication(m).run(),
            Err(e) => {
                eprintln!("tray: {e:#}");
                return 1;
            }
        }
        // NSApplication.run returns only after stop:, which we never send.
        1
    }

    pub fn open(target: &OsStr) -> Result<()> {
        let mut child = Command::new("/usr/bin/open").arg(target).spawn()?;
        std::thread::spawn(move || child.wait());
        Ok(())
    }
}
