//! `hostflip status`: one-shot, read-only view of every receiver (and, with
//! `--experimental-ble`, direct devices): pairing, link state, role, trigger and
//! cached host data.
//!
//! While an agent runs, status never talks HID++ itself (its requests would share
//! the agent's swid and its receiver-register replies carry no selector): it prints
//! the snapshot the agent publishes next to the lock. Without an agent it reads the
//! inventory itself and holds the single-instance lock meanwhile.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use hidpp::Session;
use hidpp::receiver::kind10_name;
use hidpp::report::DEVNUM_RECEIVER;

use crate::discovery;
use crate::driver::SWID;
use crate::engine::{DeviceInfo, Discovery, Inventory, LinkKind, Role, SlotState, Snapshot};
use crate::hid::{self, HidTransport};
use crate::instance::{self, AlreadyRunning, InstanceLock};

/// Where `status` gets its data from.
enum Source {
    /// An agent holds the lock: its published snapshot (`None`: none yet).
    Agent(Option<Snapshot>),
    /// No agent: read the devices ourselves, holding the lock.
    Standalone(InstanceLock),
}

fn source(lock: &Path, status: &Path) -> Result<Source> {
    match instance::acquire_at(lock) {
        Ok(l) => Ok(Source::Standalone(l)),
        Err(e) if e.is::<AlreadyRunning>() => Ok(Source::Agent(read_snapshot(status)?)),
        Err(e) => Err(e),
    }
}

pub fn run(ble: bool) -> Result<()> {
    let lock = crate::dirs::lock_file().context("no per-user directory for the lock file")?;
    let file = status_path()?;
    match source(&lock, &file)? {
        Source::Agent(Some(snap)) => {
            println!("agent: running (status from {})", file.display());
            print_snapshot(&snap);
            Ok(())
        }
        Source::Agent(None) => {
            println!("agent: running; it has not published a status yet (starting?)");
            Ok(())
        }
        Source::Standalone(_lock) => {
            println!("agent: not running");
            standalone(ble)
        }
    }
}

pub fn status_path() -> Result<PathBuf> {
    crate::dirs::status_file().context("no per-user directory for the status file")
}

/// Write `json` to `path` atomically (temp file + rename), so a reader never sees
/// half a file.
pub fn write_atomic(path: &Path, json: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json)?;
    std::fs::rename(&tmp, path)
}

fn read_snapshot(path: &Path) -> Result<Option<Snapshot>> {
    match std::fs::read_to_string(path) {
        Ok(s) => serde_json::from_str(&s)
            .map(Some)
            .with_context(|| format!("parse {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("read {}", path.display())),
    }
}

fn print_snapshot(s: &Snapshot) {
    let leader = s
        .leader
        .as_ref()
        .map(|l| format!("; keyboard \"{l}\""))
        .unwrap_or_default();
    println!(
        "state: {}{leader}; followers [{}]",
        s.state,
        s.followers.join(", ")
    );
    if let Some(l) = &s.last {
        println!("last switch: {l}");
    }
    if s.links.is_empty() {
        println!("no receiver open");
    }
    for l in &s.links {
        println!("L{}: {}", l.id, l.label);
        for slot in &l.slots {
            let paired = slot
                .paired
                .as_ref()
                .map(|p| paired_text(&p.codename, p.kind, p.wpid, p.serial))
                .unwrap_or_default();
            let name = slot_name(slot.devnum);
            match (&slot.state, &slot.info) {
                (SlotState::Online, Some(d)) => {
                    println!("{name}{paired}: online");
                    print_device(d, slot.role);
                }
                (SlotState::Online, None) => println!("{name}{paired}: online"),
                (SlotState::NotConnected, _) => {
                    println!("{name}{paired}: not connected here (other host or off)")
                }
                (SlotState::NotAnswering(e), _) => {
                    println!("{name}{paired}: linked but not answering ({e})")
                }
                (SlotState::Discovering, _) => println!("{name}{paired}: being inventoried"),
            }
        }
    }
}

fn standalone(ble: bool) -> Result<()> {
    let api = hid::new_api()?;
    let hub = hid::Hub::new();
    let links: Vec<_> = hid::scan(&api)
        .into_iter()
        .filter(|l| l.complete() && (ble || l.kind == hid::LinkKind::Receiver))
        .collect();
    if links.is_empty() {
        println!("no receiver found (Bolt C548 / Unifying C52B, HID++ usage page 0xFF00)");
        return Ok(());
    }
    for (id, info) in links.iter().enumerate() {
        let paths: Vec<String> = info
            .handles
            .iter()
            .map(|h| h.path.to_string_lossy().into_owned())
            .collect();
        println!("L{id}: {} [{}]", info.label(), paths.join(", "));
        let t = match HidTransport::open(&api, info, &hub, id) {
            Ok(t) => t,
            Err(e) => {
                let hint = if e.is_permission() {
                    " (permission: see the udev rule / Input Monitoring notes)"
                } else {
                    ""
                };
                println!("  open failed: {}{hint}", e.error);
                continue;
            }
        };
        let mut s = Session::new(t, SWID);
        let kind = match (info.kind, info.pid) {
            (hid::LinkKind::Direct, _) => LinkKind::Direct,
            (_, 0xC548) => LinkKind::Bolt,
            _ => LinkKind::Unifying,
        };
        let slots: Vec<u8> = if kind == LinkKind::Direct {
            vec![DEVNUM_RECEIVER]
        } else {
            (1..=6).collect()
        };
        let lock = discovery::RegisterLock::default();
        for devnum in slots {
            let inv = discovery::inventory(&mut s, kind, devnum, None, &lock);
            print_slot(devnum, &inv);
        }
    }
    Ok(())
}

fn slot_name(devnum: u8) -> String {
    if devnum == DEVNUM_RECEIVER {
        "  bt".to_string()
    } else {
        format!("  slot {devnum}")
    }
}

fn paired_text(codename: &str, kind: u8, wpid: u16, serial: u32) -> String {
    format!(
        ": \"{codename}\" {} wpid {wpid:04X} serial {serial:08X}",
        kind10_name(kind)
    )
}

fn print_slot(devnum: u8, inv: &Inventory) {
    let slot = slot_name(devnum);
    let paired = inv
        .paired
        .as_ref()
        .map(|p| {
            paired_text(
                &p.codename,
                p.pairing.kind,
                p.pairing.wpid,
                p.pairing.serial,
            )
        })
        .unwrap_or_default();
    match &inv.state {
        Discovery::Empty => println!("{slot}: empty"),
        Discovery::Offline => {
            println!("{slot}{paired}: not connected here (other host or off)")
        }
        Discovery::Unreachable(e) => println!("{slot}{paired}: linked but not answering ({e})"),
        Discovery::Online(d) => {
            println!("{slot}{paired}: online");
            print_device(d, d.role(inv.paired.as_ref().map(|p| p.pairing.kind)));
        }
    }
}

fn print_device(d: &DeviceInfo, role: Role) {
    let unit = d
        .unit_id
        .map(|u| format!(", unit id {u:08X}"))
        .unwrap_or_default();
    let kind = d.kind.map(hidpp::features::kind_name).unwrap_or("?");
    println!(
        "    \"{}\" {kind}, HID++ {}.{}{unit}",
        d.name, d.protocol.0, d.protocol.1
    );
    let role = match role {
        Role::Leader => {
            let ch = d.change_host.expect("leader");
            let trig = if ch.version < 2 {
                "analytics fallback (CHANGE_HOST v1)"
            } else if d.announces() {
                "CHANGE_HOST event 0 (announces)"
            } else {
                "CHANGE_HOST event 0 if sent anyway (capability bit clear), else analytics"
            };
            format!("keyboard (leader); trigger: {trig}")
        }
        Role::Follower => "follower".to_string(),
        Role::Unidentified => "type unknown: not following it".to_string(),
        Role::Other => "no CHANGE_HOST: ignored".to_string(),
    };
    println!("    role: {role}");
    if let Some(ch) = d.change_host {
        let host = match (d.current_host, d.num_hosts) {
            (Some(c), Some(n)) => format!("host {} of {n}", c as u16 + 1),
            _ => "host ?".into(),
        };
        let caps = ch
            .caps
            .map(|c| format!(" caps 0x{c:02X}"))
            .unwrap_or_default();
        println!(
            "    CHANGE_HOST v{} (index {}){caps}: {host}",
            ch.version, ch.index
        );
    }
    if !d.host_names.is_empty() {
        let names: Vec<String> = d
            .host_names
            .iter()
            .map(|(h, n)| format!("{}=\"{n}\"", h + 1))
            .collect();
        println!("    host names: {}", names.join(" "));
    }
    if !d.host_switch_cids.is_empty() {
        let cids: Vec<String> = d
            .host_switch_cids
            .iter()
            .map(|c| format!("{c:04X}"))
            .collect();
        println!("    Easy-Switch keys: [{}]", cids.join(" "));
    }
    for n in &d.notes {
        println!("    note: {n}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{LinkView, PairedView, SlotView};

    /// While an agent holds the lock, status takes the agent's snapshot and opens no
    /// HID++ session of its own (its requests would race the agent's on the same
    /// swid, and receiver register errors carry no selector).
    #[test]
    fn status_reads_agent_snapshot_while_agent_holds_lock() {
        let dir = std::env::temp_dir().join(format!("hostflip-status-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (lock, file) = (dir.join("hostflip.lock"), dir.join("hostflip-status.json"));
        let _ = std::fs::remove_file(&file);
        let agent = instance::acquire_at(&lock).unwrap();
        assert!(matches!(source(&lock, &file).unwrap(), Source::Agent(None)));
        let snap = Snapshot {
            state: "ready".into(),
            leader: Some("MX Mechanical".into()),
            followers: vec!["MX Master 3S".into()],
            last: None,
            links: vec![LinkView {
                id: 0,
                label: "Bolt receiver 046D:C548".into(),
                slots: vec![SlotView {
                    devnum: 1,
                    paired: Some(PairedView {
                        codename: "MX Master 3S".into(),
                        kind: 2,
                        wpid: 0xB034,
                        serial: 0xCF92_191C,
                    }),
                    state: SlotState::Online,
                    role: Role::Follower,
                    info: Some(DeviceInfo {
                        name: "MX Master 3S".into(),
                        kind: Some(3),
                        current_host: Some(2),
                        ..Default::default()
                    }),
                }],
            }],
        };
        write_atomic(&file, &serde_json::to_string(&snap).unwrap()).unwrap();
        match source(&lock, &file).unwrap() {
            Source::Agent(Some(s)) => assert_eq!(s, snap),
            Source::Agent(None) => panic!("snapshot not read"),
            Source::Standalone(_) => panic!("status would talk HID++ next to the agent"),
        }
        drop(agent);
        // No agent: status takes the lock itself for its own inventory.
        let Source::Standalone(held) = source(&lock, &file).unwrap() else {
            panic!("no agent runs")
        };
        assert!(
            instance::acquire_at(&lock).is_err(),
            "status holds the lock"
        );
        drop(held);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
