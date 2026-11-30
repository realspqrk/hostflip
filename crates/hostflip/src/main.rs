// Windows: no console window for the tray; CLI runs attach to the parent's console.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod appnap;
mod autostart;
mod config;
mod devcache;
mod dirs;
mod discovery;
mod driver;
mod engine;
mod hid;
mod hotplug;
mod instance;
mod logfile;
mod out;
mod probe;
mod status;
mod tcc;
mod tray;
mod updates;

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Result;
use clap::{Args, Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "hostflip",
    version,
    about = "Make Logitech followers switch host with the keyboard's Easy-Switch keys",
    after_help = "Without a subcommand: the agent with a tray icon (`hostflip tray`)."
)]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the agent with a tray / menu-bar icon (the default).
    Tray(RunArgs),
    /// Run the agent headless: follow the keyboard's Easy-Switch presses.
    Run(RunArgs),
    /// Print the running agent's status and inventory, or (no agent) read every
    /// receiver once (read-only), and exit.
    Status(StatusArgs),
    /// Field diagnostic: inspect the receiver, arm Easy-Switch analytics and log HID++ traffic.
    Probe(ProbeArgs),
    /// Start at login: enable, disable or show.
    Autostart {
        #[command(subcommand)]
        action: AutostartAction,
    },
}

#[derive(Subcommand, Debug, Clone, Copy)]
pub enum AutostartAction {
    /// Add the login entry (Linux: also start the user unit now, unless an agent runs).
    Enable,
    /// Remove the login entry (Linux: also stop the user unit).
    Disable,
    /// Show whether the login entry is set.
    Status,
}

#[derive(Args, Debug, Default)]
pub struct RunArgs {
    /// Config file (TOML, `[[map]]` follower slot maps). Default: the per-user config
    /// file if it exists.
    #[arg(long, value_name = "FILE")]
    config: Option<PathBuf>,
    /// Also drive directly connected Bluetooth devices (experimental; macOS BLE does
    /// not deliver the keyboard's host-change event next to Options+).
    #[arg(long)]
    experimental_ble: bool,
    /// Log file (size-rotated). Default: the per-user log directory.
    #[arg(long, value_name = "FILE")]
    log_file: Option<PathBuf>,
    /// Also log every received HID++ report.
    #[arg(long, short)]
    verbose: bool,
}

#[derive(Args, Debug)]
pub struct StatusArgs {
    /// Include directly connected Bluetooth devices.
    #[arg(long)]
    experimental_ble: bool,
}

#[derive(Args, Debug)]
pub struct ProbeArgs {
    /// Read-only: list receivers and paired devices, then exit (queries only, no settings changed).
    #[arg(long)]
    list: bool,
    /// Listen window in seconds.
    #[arg(long, default_value_t = 300)]
    seconds: u64,
    /// On an Easy-Switch press, send every follower to the same channel.
    #[arg(long)]
    follow: bool,
    /// Also write every line as JSON (one object per line) to FILE.
    #[arg(long, value_name = "FILE")]
    json_log: Option<PathBuf>,
    /// HID++ software id for our requests (1..15). Avoid 0x0B (Solaar), 0x0D (G HUB),
    /// 0x0A (LGSTrayEx), 0x07 (OpenRGB), 0x0F (firmware), 0x01 (Linux hid-logitech-hidpp on BT).
    #[arg(long, default_value = "0x0C", value_parser = parse_swid)]
    swid: u8,
    /// Leave analytics reporting armed on exit (default: disarm).
    #[arg(long)]
    keep_armed: bool,
}

fn parse_swid(s: &str) -> Result<u8, String> {
    let v = match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(h) => u8::from_str_radix(h, 16),
        None => s.parse(),
    }
    .map_err(|e| e.to_string())?;
    if (1..=15).contains(&v) {
        Ok(v)
    } else {
        Err("swid must be 1..15".into())
    }
}

fn main() -> ExitCode {
    // Velopack first, before HID, tray or the lock: its install, update and uninstall
    // hooks exit here. A pending update is installed later, under the lock (tray only).
    #[cfg(any(windows, target_os = "macos"))]
    updates::hooks();
    updates::remember_launch_args();
    #[cfg(windows)]
    attach_console();
    let cmd = Cli::parse()
        .cmd
        .unwrap_or_else(|| Cmd::Tray(RunArgs::default()));
    let r = match cmd {
        Cmd::Tray(a) => tray::run(a),
        Cmd::Run(a) => run(a),
        Cmd::Status(a) => status::run(a.experimental_ble),
        Cmd::Probe(a) => probe::run(&a),
        Cmd::Autostart { action } => autostart::cli(action),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) if e.is::<instance::AlreadyRunning>() => {
            eprintln!("{e}");
            ExitCode::from(instance::EXIT_ALREADY_RUNNING)
        }
        Err(e) => {
            eprintln!("Error: {e:?}");
            ExitCode::FAILURE
        }
    }
}

/// GUI subsystem: started from a terminal, write to it; keep redirected handles.
#[cfg(windows)]
fn attach_console() {
    use windows_sys::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
    };
    // SAFETY: plain Win32 calls without pointers.
    unsafe {
        if GetStdHandle(STD_OUTPUT_HANDLE).is_null() && GetStdHandle(STD_ERROR_HANDLE).is_null() {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

/// The single-instance lock and the log: what the tray needs even when the config
/// is broken.
pub struct Base {
    pub log: logfile::Log,
    pub log_path: Option<PathBuf>,
    pub lock: instance::InstanceLock,
}

/// Shared by `run` and the tray: lock, then log.
pub fn base(a: &RunArgs) -> Result<Base> {
    let lock = instance::acquire()?;
    let log_path = a.log_file.clone().or_else(dirs::log_file);
    let log = logfile::Log::new(log_path.as_deref(), a.verbose)?;
    log.info(&format!(
        "hostflip {} starting; log {}",
        env!("CARGO_PKG_VERSION"),
        log_path
            .as_deref()
            .map_or("stderr only".into(), |p| p.display().to_string()),
    ));
    Ok(Base {
        log,
        log_path,
        lock,
    })
}

/// The config's slot maps; a read or parse error is logged and returned.
pub fn load_config(a: &RunArgs, log: &logfile::Log) -> Result<Vec<engine::SlotMap>> {
    let (maps, config) = config::load(a.config.as_deref()).inspect_err(|e| {
        log.warn(&format!("config error: {e:#}"));
    })?;
    log.info(&format!(
        "config {}; {} slot map(s){}",
        config
            .as_deref()
            .map_or("none".into(), |p| p.display().to_string()),
        maps.len(),
        if a.experimental_ble {
            "; experimental BLE on"
        } else {
            ""
        }
    ));
    Ok(maps)
}

/// Start the agent (after [`base`] and [`load_config`]).
pub fn start_agent(
    a: &RunArgs,
    log: &logfile::Log,
    maps: Vec<engine::SlotMap>,
    on_status: Option<driver::StatusSink>,
) -> Result<driver::Agent> {
    let nap = appnap::disable();
    if !nap.is_empty() {
        log.info(&nap);
    }
    if a.experimental_ble {
        let tcc = tcc::ensure_input_monitoring();
        if !tcc.is_empty() {
            log.info(&tcc);
        }
    }
    driver::Agent::start(driver::Options {
        ble: a.experimental_ble,
        maps,
        log: log.clone(),
        on_status,
    })
}

fn run(a: RunArgs) -> Result<()> {
    let b = base(&a)?;
    let maps = load_config(&a, &b.log)?;
    let agent = start_agent(&a, &b.log, maps, None)?;
    let tx = agent.commands();
    // Ctrl-C, SIGTERM and SIGHUP (ctrlc "termination" feature) stop the agent cleanly.
    ctrlc::set_handler(move || {
        let _ = tx.send(driver::Msg::Command(driver::Command::Shutdown));
    })?;
    let r = agent.join();
    b.log.info("stopped");
    r
}
