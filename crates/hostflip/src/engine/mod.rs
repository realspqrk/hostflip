//! The switching engine: a pure, nonblocking state machine (docs/architecture.md,
//! "Engine rules"). It owns the device inventory and the switch logic; it does no
//! I/O. The driver feeds it timestamped [`Input`]s and executes the [`Output`]s it
//! returns (writes, inventory and arming jobs, cancel floors, status, log lines).
//! Timers are deadlines the driver honours by calling [`Engine::handle`] with
//! [`Input::Tick`] no later than [`Engine::next_deadline`].

use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::fmt;
use std::time::{Duration, Instant};

use hidpp::features::{self as f, CHANGE_HOST_CAP_ANNOUNCES};
use hidpp::receiver::Pairing;
use hidpp::report::{self, DEVNUM_RECEIVER, ERR10};
use hidpp::{EventIndexes, Notification, ReplyMatch, Report};
use serde::{Deserialize, Serialize};

#[cfg(test)]
mod tests;

/// Opaque id the driver gives each opened link; never reused within a run.
pub type LinkId = usize;

/// A device slot: receiver devnum 1..=6, or 0xFF on a direct link.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DevKey {
    pub link: LinkId,
    pub devnum: u8,
}

impl fmt::Display for DevKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.devnum == DEVNUM_RECEIVER {
            write!(f, "L{}:bt", self.link)
        } else {
            write!(f, "L{}:{}", self.link, self.devnum)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkKind {
    Bolt,
    Unifying,
    /// Directly connected device (Bluetooth), devnum 0xFF, no `0x41`.
    Direct,
}

impl LinkKind {
    pub fn is_receiver(self) -> bool {
        self != LinkKind::Direct
    }
}

/// CHANGE_HOST (0x1814) as resolved on one device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeHost {
    pub index: u8,
    pub version: u8,
    /// getCapabilities (v2+ only).
    pub caps: Option<u8>,
}

/// What an inventory read from an online device. Cached per device; the switch path
/// only ever reads this cache.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub name: String,
    /// DEVICE_NAME device type (0 keyboard, 3 mouse, ...).
    pub kind: Option<u8>,
    pub unit_id: Option<u32>,
    /// Main application firmware (DEVICE_FW_VERSION), e.g. `RBK68.03_B0010`.
    #[serde(default)]
    pub firmware: Option<String>,
    pub protocol: (u8, u8),
    pub change_host: Option<ChangeHost>,
    /// REPROG_CONTROLS_V4 feature index.
    pub reprog: Option<u8>,
    /// Easy-Switch CIDs (0x00D1..) present on the device.
    pub host_switch_cids: Vec<u16>,
    pub num_hosts: Option<u8>,
    /// 0-based.
    pub current_host: Option<u8>,
    /// HOSTS_INFO names, 0-based host.
    pub host_names: Vec<(u8, String)>,
    /// Non-fatal problems seen while reading.
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    /// Keyboard with CHANGE_HOST: the Easy-Switch source. Never written to.
    Leader,
    /// Positively identified non-keyboard with CHANGE_HOST: follows the leader.
    Follower,
    /// CHANGE_HOST, but neither keyboard nor non-keyboard could be established
    /// (device type unreadable, no Easy-Switch keys, no pairing kind): never written
    /// to, never a leader.
    Unidentified,
    Other,
}

/// HID++ 1.0 device kind in the Bolt pairing register: keyboard.
pub const PAIRING_KEYBOARD: u8 = 1;

/// Pairing kinds that are positively not keyboards (mouse, numpad, presenter,
/// trackball, touchpad).
fn pairing_non_keyboard(kind: u8) -> bool {
    matches!(kind, 2 | 3 | 4 | 8 | 9)
}

impl DeviceInfo {
    /// Positive keyboard evidence from the device itself.
    pub fn is_keyboard(&self) -> bool {
        self.kind == Some(0) || !self.host_switch_cids.is_empty()
    }

    /// Rule 1 with `pairing_kind` (Bolt pairing register) as a second source. Any
    /// keyboard evidence wins; a follower needs a positive non-keyboard type.
    pub fn role(&self, pairing_kind: Option<u8>) -> Role {
        if self.change_host.is_none() {
            Role::Other
        } else if self.is_keyboard() || pairing_kind == Some(PAIRING_KEYBOARD) {
            Role::Leader
        } else if self.kind.is_some() || pairing_kind.is_some_and(pairing_non_keyboard) {
            Role::Follower
        } else {
            Role::Unidentified
        }
    }

    /// getCapabilities bit 0: announces host changes with event 0.
    pub fn announces(&self) -> bool {
        self.change_host
            .and_then(|c| c.caps)
            .is_some_and(|c| c & CHANGE_HOST_CAP_ANNOUNCES != 0)
    }

    fn indexes(&self) -> EventIndexes {
        EventIndexes {
            reprog: self.reprog,
            change_host: self.change_host.map(|c| c.index),
        }
    }
}

/// Bolt pairing data (readable while the device is on another host).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paired {
    pub pairing: Pairing,
    pub codename: String,
}

/// Result of one inventory job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Discovery {
    /// Slot not paired.
    Empty,
    /// Paired, link not established here (other host, off).
    Offline,
    /// Linked but not answering (asleep) or failing; retried on its next sign of life.
    Unreachable(String),
    Online(DeviceInfo),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inventory {
    pub paired: Option<Paired>,
    pub state: Discovery,
}

/// A device's identification, persisted across runs (`devices.json`): a known
/// device's events decode right after its link-up, before settle and inventory
/// (which still run, verify serial + firmware and refresh the entry).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedDevice {
    /// Bolt pairing serial, else HID++ unit id (as in the log).
    pub serial: String,
    /// Main firmware at the time of the inventory; entries without one are not kept.
    pub firmware: String,
    /// Stable id of the link it was seen on (see [`Input::LinkOpened`]).
    pub link: String,
    pub devnum: u8,
    /// Wireless PID from the receiver's `0x41` (`None` on direct links).
    pub wpid: Option<u16>,
    /// Bolt pairing kind (role evidence next to `info.kind`).
    pub pairing_kind: Option<u8>,
    /// Inventory without the volatile parts (current host, notes).
    pub info: DeviceInfo,
}

/// Follower slot mapping from the config: keyboard channel `i` (1-based) sends this
/// follower to `slots[i - 1]` (1-based).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotMap {
    pub follower: String,
    pub slots: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub swid: u8,
    /// Delay after a receiver link-up before talking to the device (Bolt re-init
    /// ~0.8 s; Solaar's reconnect burst ~0.7 s).
    pub settle_receiver: Duration,
    /// Same for a direct (BLE) device that appeared (up to ~6 s).
    pub settle_direct: Duration,
    /// After receiver setup, slots that sent no `0x41` by then are inventoried anyway.
    pub arrival_sweep: Duration,
    /// An analytics press waits this long for the keyboard's event 0.
    pub analytics_wait: Duration,
    /// Success window per follower write: ack or link-down.
    pub follow_window: Duration,
    /// A follow write not dispatched within this is stale and dropped.
    pub write_deadline: Duration,
    /// Debounce memory for transition keys.
    pub debounce: Duration,
    pub maps: Vec<SlotMap>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            swid: 0x0C,
            settle_receiver: Duration::from_millis(1000),
            settle_direct: Duration::from_secs(6),
            arrival_sweep: Duration::from_millis(1500),
            analytics_wait: Duration::from_millis(200),
            follow_window: Duration::from_secs(3),
            write_deadline: Duration::from_secs(1),
            debounce: Duration::from_secs(60),
            maps: vec![],
        }
    }
}

#[derive(Debug, Clone)]
pub enum Input {
    LinkOpened {
        link: LinkId,
        kind: LinkKind,
        label: String,
        /// Stable across runs and replugs (product id + USB/Bluetooth serial): keys
        /// the identification cache.
        uid: String,
        /// Appeared while running (hotplug), as opposed to present at start.
        fresh: bool,
    },
    LinkOpenFailed {
        label: String,
        error: String,
        permission: bool,
    },
    LinkClosed {
        link: LinkId,
        reason: String,
    },
    /// Input report; `at` = when the reader thread read it.
    Report {
        link: LinkId,
        at: Instant,
        report: Report,
    },
    SetupDone {
        link: LinkId,
        result: Result<String, String>,
    },
    Inventory {
        key: DevKey,
        conn_gen: u64,
        result: Inventory,
    },
    Armed {
        key: DevKey,
        conn_gen: u64,
        result: Result<(), String>,
    },
    /// A tracked write was not sent (`dropped`: stale at dispatch) or failed.
    WriteFailed {
        id: u64,
        error: String,
        dropped: bool,
    },
    Pause,
    Resume,
    Tick,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Write {
    pub id: u64,
    pub link: LinkId,
    pub report: Report,
    pub deadline: Instant,
    pub generation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Debug,
    Info,
    Warn,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Output {
    Write(Write),
    /// Writes with a generation below this must not be dispatched any more.
    Cancel {
        below: u64,
    },
    /// This write is no longer wanted (its follower acked meanwhile): drop it if it
    /// has not been dispatched yet.
    Revoke {
        id: u64,
    },
    /// Enable receiver notifications and request arrivals (worker job).
    SetupReceiver {
        link: LinkId,
    },
    /// Read the device's inventory (worker job). `known_cids`: Easy-Switch CIDs
    /// from the cache, so a reconnecting keyboard is not asked for all its keys again.
    Inventory {
        key: DevKey,
        conn_gen: u64,
        known_cids: Option<Vec<u16>>,
    },
    /// Arm analytics on the Easy-Switch CIDs and read the flag back once (worker job).
    Arm {
        key: DevKey,
        conn_gen: u64,
        index: u8,
        cids: Vec<u16>,
    },
    Status(Status),
    Log(Level, String),
    /// The identification cache changed: persist all entries.
    SaveCache(Vec<CachedDevice>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Discovering,
    Ready,
    /// The keyboard needs the analytics fallback and arming failed.
    Unarmed(String),
    Unsupported(String),
    PermissionDenied(String),
    Paused,
    NoReceiver,
    /// No keyboard linked here (it is on another host, asleep or off).
    NoKeyboard,
    /// Rule 1: more than one leader online, no follow.
    TwoKeyboards,
}

impl fmt::Display for State {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            State::Discovering => write!(f, "discovering"),
            State::Ready => write!(f, "ready"),
            State::Unarmed(e) => write!(f, "unarmed ({e})"),
            State::Unsupported(e) => write!(f, "unsupported ({e})"),
            State::PermissionDenied(e) => write!(f, "permission denied ({e})"),
            State::Paused => write!(f, "paused"),
            State::NoReceiver => write!(f, "no receiver"),
            State::NoKeyboard => write!(f, "waiting for keyboard"),
            State::TwoKeyboards => write!(f, "two keyboards online: not following"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Ok,
    Partial,
    Failed,
    Cancelled,
    NoFollowers,
    NotFollowed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchReport {
    pub at: Instant,
    /// 0-based target channel.
    pub to: u8,
    pub outcome: Outcome,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub state: State,
    pub leader: Option<String>,
    pub followers: Vec<String>,
    pub last: Option<SwitchReport>,
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "state: {}", self.state)?;
        if let Some(l) = &self.leader {
            write!(f, "; keyboard \"{l}\"")?;
        }
        write!(f, "; followers [{}]", self.followers.join(", "))?;
        if let Some(r) = &self.last {
            write!(
                f,
                "; last switch to ch{}: {:?} ({})",
                r.to as u16 + 1,
                r.outcome,
                r.detail
            )?;
        }
        Ok(())
    }
}

/// What `hostflip status` prints while an agent runs: the status plus the cached
/// inventory, published by the driver as JSON (status must not talk HID++ next to
/// the agent).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub state: String,
    pub leader: Option<String>,
    pub followers: Vec<String>,
    pub last: Option<String>,
    pub links: Vec<LinkView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkView {
    pub id: LinkId,
    pub label: String,
    pub slots: Vec<SlotView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotView {
    /// Receiver slot 1..=6, or 0xFF on a direct link.
    pub devnum: u8,
    pub paired: Option<PairedView>,
    pub state: SlotState,
    pub role: Role,
    /// Cached inventory (also while not connected: the last one read).
    pub info: Option<DeviceInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedView {
    pub codename: String,
    /// HID++ 1.0 kind (1 keyboard, 2 mouse, ...).
    pub kind: u8,
    pub wpid: u16,
    pub serial: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SlotState {
    Online,
    /// Paired, link not established here (other host, off).
    NotConnected,
    NotAnswering(String),
    /// Settling or being inventoried.
    Discovering,
}

#[derive(Debug)]
enum Setup {
    Pending,
    Done,
}

struct Link {
    kind: LinkKind,
    label: String,
    uid: String,
    setup: Setup,
    sweep_at: Option<Instant>,
    /// Slots that sent a `0x41` since setup.
    announced: BTreeSet<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Arm {
    NotNeeded,
    /// Needed but not sent (paused).
    Wanted,
    Pending,
    Armed,
    Failed(String),
}

struct Device {
    /// Connection generation: +1 on every link-up.
    conn_gen: u64,
    linked: bool,
    info: Option<DeviceInfo>,
    paired: Option<Paired>,
    inventory_at: Option<Instant>,
    inflight: Option<u64>,
    unreachable: Option<String>,
    arm: Arm,
    /// Identified as a keyboard in this run (by this record or its serial): stays a
    /// keyboard when a later inventory cannot read its type.
    keyboard: bool,
    /// Wireless PID from the last `0x41`.
    wpid: Option<u16>,
    /// `info` came from the identification cache (not yet verified by an inventory
    /// in this run): that entry.
    from_cache: Option<CachedDevice>,
}

impl Device {
    fn new() -> Device {
        Device {
            conn_gen: 0,
            linked: false,
            info: None,
            paired: None,
            inventory_at: None,
            inflight: None,
            unreachable: None,
            arm: Arm::NotNeeded,
            keyboard: false,
            wpid: None,
            from_cache: None,
        }
    }

    fn pairing_kind(&self) -> Option<u8> {
        self.paired
            .as_ref()
            .map(|p| p.pairing.kind)
            .or_else(|| self.from_cache.as_ref().and_then(|c| c.pairing_kind))
    }

    /// Serial read in this run: Bolt pairing serial, else HID++ unit id.
    fn read_serial(&self) -> Option<String> {
        match (&self.paired, &self.from_cache) {
            (Some(p), _) => Some(format!("{:08X}", p.pairing.serial)),
            (None, Some(_)) => None,
            (None, None) => self
                .info
                .as_ref()
                .and_then(|i| i.unit_id)
                .map(|u| format!("{u:08X}")),
        }
    }

    fn role(&self) -> Role {
        let Some(i) = &self.info else {
            return Role::Other;
        };
        match i.role(self.pairing_kind()) {
            Role::Follower | Role::Unidentified if self.keyboard => Role::Leader,
            r => r,
        }
    }

    /// Stable identity: Bolt pairing serial, else HID++ unit id.
    fn serials(&self) -> Vec<String> {
        let mut v = vec![];
        if let Some(p) = &self.paired {
            v.push(format!("{:08X}", p.pairing.serial));
        }
        if let Some(u) = self.info.as_ref().and_then(|i| i.unit_id) {
            v.push(format!("{u:08X}"));
        }
        if let Some(c) = &self.from_cache
            && !v.contains(&c.serial)
        {
            v.push(c.serial.clone());
        }
        v
    }

    fn name(&self) -> &str {
        match (&self.info, &self.paired) {
            (Some(i), _) if !i.name.is_empty() => &i.name,
            (_, Some(p)) => &p.codename,
            _ => "?",
        }
    }
}

/// The leader of a switch, captured when its signal arrived: a press may fire after
/// a direct (BLE) keyboard's link, and with it its device record, is gone.
#[derive(Debug, Clone)]
struct Leader {
    key: DevKey,
    conn_gen: u64,
    label: String,
}

struct Press {
    leader: Leader,
    to: u8,
    deadline: Instant,
}

/// Rule 6: a transition is identified by leader + its connection generation + target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TKey {
    leader: DevKey,
    conn_gen: u64,
    to: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum OpOutcome {
    Acked(Duration),
    Left(Duration),
    Skipped(String),
    Failed(String),
    Cancelled(String),
}

struct Op {
    dev: DevKey,
    label: String,
    target: u8,
    index: u8,
    attempts: u8,
    write_id: u64,
    /// Not sent yet: the follower still has an earlier setCurrentHost in flight.
    waiting: bool,
    first_sent: Instant,
    window_end: Instant,
    outcome: Option<OpOutcome>,
}

/// The one setCurrentHost in flight per follower (rule 4). Replies carry no target
/// echo, so an ack proves only this write; it is attributed to the op that owns
/// `write_id`, if that op is still open.
struct Sent {
    write_id: u64,
    index: u8,
    target: u8,
    /// No ack or link-down by then: no longer in flight.
    until: Instant,
}

struct Transition {
    generation: u64,
    to: u8,
    started: Instant,
    trigger: &'static str,
    ops: Vec<Op>,
}

pub struct Engine {
    cfg: Config,
    links: BTreeMap<LinkId, Link>,
    devs: BTreeMap<DevKey, Device>,
    /// Keyboards (by serial) that produced a CHANGE_HOST event 0 in this run.
    seen_event0: HashSet<String>,
    held: HashSet<(DevKey, u16)>,
    press: Option<Press>,
    active: Vec<Transition>,
    inflight: BTreeMap<DevKey, Sent>,
    /// Serials identified as keyboards in this run.
    keyboards: HashSet<String>,
    recent: VecDeque<(TKey, Instant)>,
    next_gen: u64,
    next_write: u64,
    paused: bool,
    open_failed: BTreeMap<String, (String, bool)>,
    last: Option<SwitchReport>,
    status: Status,
    /// Identification cache by serial.
    cache: BTreeMap<String, CachedDevice>,
    out: Vec<Output>,
}

const MAX_ATTEMPTS: u8 = 2;

impl Engine {
    pub fn new(cfg: Config) -> Engine {
        Engine {
            cfg,
            links: BTreeMap::new(),
            devs: BTreeMap::new(),
            seen_event0: HashSet::new(),
            held: HashSet::new(),
            press: None,
            active: vec![],
            inflight: BTreeMap::new(),
            keyboards: HashSet::new(),
            recent: VecDeque::new(),
            next_gen: 1,
            next_write: 1,
            paused: false,
            open_failed: BTreeMap::new(),
            last: None,
            status: Status {
                state: State::NoReceiver,
                leader: None,
                followers: vec![],
                last: None,
            },
            cache: BTreeMap::new(),
            out: vec![],
        }
    }

    /// Load the persisted identification cache (entries without firmware are dropped).
    pub fn load_cache(&mut self, entries: Vec<CachedDevice>) {
        self.cache = entries
            .into_iter()
            .filter(|e| !e.firmware.is_empty() && !e.serial.is_empty())
            .map(|e| (e.serial.clone(), e))
            .collect();
    }

    pub fn status(&self) -> &Status {
        &self.status
    }

    pub fn snapshot(&self) -> Snapshot {
        let s = &self.status;
        let links = self
            .links
            .iter()
            .map(|(&id, l)| {
                let slots = self
                    .devs
                    .range(
                        DevKey {
                            link: id,
                            devnum: 0,
                        }..=DevKey {
                            link: id,
                            devnum: 0xFF,
                        },
                    )
                    .map(|(k, d)| SlotView {
                        devnum: k.devnum,
                        paired: d.paired.as_ref().map(|p| PairedView {
                            codename: p.codename.clone(),
                            kind: p.pairing.kind,
                            wpid: p.pairing.wpid,
                            serial: p.pairing.serial,
                        }),
                        state: if d.inflight.is_some() || d.inventory_at.is_some() {
                            SlotState::Discovering
                        } else if let Some(why) = d.unreachable.as_ref().filter(|_| d.linked) {
                            SlotState::NotAnswering(why.clone())
                        } else if d.linked {
                            SlotState::Online
                        } else {
                            SlotState::NotConnected
                        },
                        role: d.role(),
                        info: d.info.clone(),
                    })
                    .collect();
                LinkView {
                    id,
                    label: l.label.clone(),
                    slots,
                }
            })
            .collect();
        Snapshot {
            state: s.state.to_string(),
            leader: s.leader.clone(),
            followers: s.followers.clone(),
            last: s
                .last
                .as_ref()
                .map(|r| format!("ch{}: {:?} ({})", r.to as u16 + 1, r.outcome, r.detail)),
            links,
        }
    }

    /// Feed one input. A report advances timers only to its receipt time (before and
    /// after it), so a report read before a deadline is judged before that deadline's
    /// action even when the driver gets to it late; the driver feeds every queued
    /// input before it ticks to wall time. Other inputs advance timers to `now`.
    pub fn handle(&mut self, now: Instant, input: Input) -> Vec<Output> {
        if let Input::Report { at, .. } = &input {
            let at = (*at).min(now);
            self.fire_due(at);
            self.input(now, input);
            self.fire_due(at);
        } else {
            self.input(now, input);
            self.fire_due(now);
        }
        self.refresh_status();
        std::mem::take(&mut self.out)
    }

    /// Earliest pending timer.
    pub fn next_deadline(&self) -> Option<Instant> {
        let links = self.links.values().filter_map(|l| l.sweep_at);
        let devs = self.devs.values().filter_map(|d| d.inventory_at);
        let press = self.press.as_ref().map(|p| p.deadline);
        let ops = self
            .active
            .iter()
            .flat_map(|t| &t.ops)
            .filter(|o| o.outcome.is_none() && !o.waiting)
            .map(|o| o.window_end);
        let sent = self.inflight.values().map(|s| s.until);
        links.chain(devs).chain(press).chain(ops).chain(sent).min()
    }

    fn log(&mut self, level: Level, msg: impl Into<String>) {
        self.out.push(Output::Log(level, msg.into()));
    }

    fn label(&self, key: DevKey) -> String {
        match self.devs.get(&key) {
            Some(d) => format!("{key} \"{}\"", d.name()),
            None => key.to_string(),
        }
    }

    fn ident(&self, key: DevKey) -> String {
        self.devs
            .get(&key)
            .and_then(|d| d.serials().into_iter().next())
            .unwrap_or_else(|| key.to_string())
    }

    fn settle(&self, link: LinkId) -> Duration {
        match self.links.get(&link).map(|l| l.kind) {
            Some(LinkKind::Direct) => self.cfg.settle_direct,
            _ => self.cfg.settle_receiver,
        }
    }

    fn input(&mut self, now: Instant, input: Input) {
        match input {
            Input::LinkOpened {
                link,
                kind,
                label,
                uid,
                fresh,
            } => {
                self.open_failed.remove(&label);
                self.log(Level::Info, format!("L{link}: {label} opened"));
                let receiver = kind.is_receiver();
                self.links.insert(
                    link,
                    Link {
                        kind,
                        label,
                        uid,
                        setup: if receiver {
                            Setup::Pending
                        } else {
                            Setup::Done
                        },
                        sweep_at: None,
                        announced: BTreeSet::new(),
                    },
                );
                if receiver {
                    self.out.push(Output::SetupReceiver { link });
                } else {
                    // A direct device is its own link: the link is the device.
                    let mut d = Device::new();
                    d.conn_gen = 1;
                    d.linked = true;
                    d.inventory_at = Some(if fresh {
                        now + self.cfg.settle_direct
                    } else {
                        now
                    });
                    let key = DevKey {
                        link,
                        devnum: DEVNUM_RECEIVER,
                    };
                    self.devs.insert(key, d);
                    self.apply_cache(key);
                }
            }
            Input::LinkOpenFailed {
                label,
                error,
                permission,
            } => {
                if self.open_failed.get(&label).map(|e| &e.0) != Some(&error) {
                    let level = if permission { Level::Warn } else { Level::Info };
                    self.log(level, format!("{label}: open failed: {error}"));
                }
                self.open_failed.insert(label, (error, permission));
            }
            Input::LinkClosed { link, reason } => self.link_closed(now, link, &reason),
            Input::Report { link, at, report } => self.report(link, at, &report),
            Input::SetupDone { link, result } => {
                let Some(l) = self.links.get_mut(&link) else {
                    return;
                };
                l.setup = Setup::Done;
                l.sweep_at = Some(match &result {
                    Ok(_) => now + self.cfg.arrival_sweep,
                    Err(_) => now,
                });
                match result {
                    Ok(msg) => self.log(Level::Info, format!("L{link}: receiver setup: {msg}")),
                    Err(e) => self.log(
                        Level::Warn,
                        format!("L{link}: receiver setup failed ({e}); link events may be missing"),
                    ),
                }
            }
            Input::Inventory {
                key,
                conn_gen,
                result,
            } => self.inventoried(key, conn_gen, result),
            Input::Armed {
                key,
                conn_gen,
                result,
            } => {
                let label = self.label(key);
                let Some(d) = self.devs.get_mut(&key) else {
                    return;
                };
                if d.conn_gen != conn_gen {
                    return;
                }
                match result {
                    Ok(()) => {
                        d.arm = Arm::Armed;
                        self.log(Level::Info, format!("{label}: analytics armed (verified)"));
                    }
                    Err(e) => {
                        d.arm = Arm::Failed(e.clone());
                        self.log(
                            Level::Warn,
                            format!("{label}: arming analytics failed: {e}"),
                        );
                    }
                }
            }
            Input::WriteFailed { id, error, dropped } => {
                let outcome = if dropped {
                    OpOutcome::Cancelled(format!("write dropped ({error})"))
                } else {
                    OpOutcome::Failed(format!("write failed: {error}"))
                };
                if let Some(op) = self
                    .active
                    .iter_mut()
                    .flat_map(|t| t.ops.iter_mut())
                    .find(|o| o.write_id == id && o.outcome.is_none() && !o.waiting)
                {
                    op.outcome = Some(outcome);
                }
                // Never sent: the follower is free for a waiting switch.
                let freed: Vec<DevKey> = self
                    .inflight
                    .iter()
                    .filter(|(_, s)| s.write_id == id)
                    .map(|(k, _)| *k)
                    .collect();
                for key in freed {
                    self.inflight.remove(&key);
                    self.dispatch_waiting(now, key, None);
                }
                self.finish_resolved(now);
            }
            Input::Pause => {
                if self.paused {
                    return;
                }
                self.paused = true;
                self.press = None;
                // Everything not yet dispatched is cancelled; sent commands persist.
                self.out.push(Output::Cancel {
                    below: self.next_gen,
                });
                self.cancel_active(now, "paused");
                self.log(Level::Info, "paused");
            }
            Input::Resume => {
                if !self.paused {
                    return;
                }
                self.paused = false;
                self.log(Level::Info, "resumed");
                let wanted: Vec<DevKey> = self
                    .devs
                    .iter()
                    .filter(|(_, d)| d.linked && d.arm == Arm::Wanted)
                    .map(|(k, _)| *k)
                    .collect();
                for key in wanted {
                    self.arm(key);
                }
            }
            Input::Tick => {}
        }
    }

    fn link_closed(&mut self, now: Instant, link: LinkId, reason: &str) {
        let Some(l) = self.links.remove(&link) else {
            return;
        };
        self.log(
            Level::Info,
            format!("L{link}: {} closed ({reason})", l.label),
        );
        let keys: Vec<DevKey> = self
            .devs
            .keys()
            .filter(|k| k.link == link)
            .copied()
            .collect();
        for key in &keys {
            // A direct device leaving its link is a link-down (BLE followers often
            // leave without acking); a receiver going away is not a follow success.
            if l.kind == LinkKind::Direct {
                self.link_down(now, *key);
            } else {
                self.inflight.remove(key);
                self.resolve_ops(*key, OpOutcome::Failed("receiver gone".into()));
            }
        }
        for key in keys {
            self.devs.remove(&key);
        }
        self.held.retain(|(k, _)| k.link != link);
        // A direct keyboard that leaves right after its Easy-Switch press (it is
        // switching away) keeps its pending press, as a receiver link-down does: the
        // press carries the leader's identity. A removed receiver takes it along.
        if l.kind != LinkKind::Direct
            && self
                .press
                .as_ref()
                .is_some_and(|p| p.leader.key.link == link)
        {
            self.press = None;
        }
        self.finish_resolved(now);
    }

    fn report(&mut self, link: LinkId, at: Instant, r: &Report) {
        let Some(kind) = self.links.get(&link).map(|l| l.kind) else {
            return;
        };
        let key = DevKey {
            link,
            devnum: r.devnum(),
        };
        if self.follow_reply(at, key, r) {
            return;
        }
        let devs = &self.devs;
        let note = hidpp::decode(r, |devnum| {
            devs.get(&DevKey { link, devnum })
                .and_then(|d| d.info.as_ref())
                .map(DeviceInfo::indexes)
                .unwrap_or_default()
        });
        match note {
            Some(Notification::Connection {
                devnum,
                link_up,
                wpid,
                ..
            }) if kind.is_receiver() && (1..=6).contains(&devnum) => {
                if let Some(l) = self.links.get_mut(&link) {
                    l.announced.insert(devnum);
                }
                if link_up {
                    self.devs.entry(key).or_insert_with(Device::new).wpid = Some(wpid);
                    self.link_up(at, key);
                } else {
                    // Paired but away: listed (not connected) in the status snapshot.
                    self.devs.entry(key).or_insert_with(Device::new).wpid = Some(wpid);
                    self.log(Level::Info, format!("{}: link down", self.label(key)));
                    self.link_down(at, key);
                    self.finish_resolved(at);
                }
            }
            Some(Notification::HostChange { from, to, .. }) => self.host_change(at, key, from, to),
            Some(Notification::Analytics { keys, .. }) => self.analytics(at, key, &keys),
            _ if kind == LinkKind::Direct || (1..=6).contains(&key.devnum) => {
                self.unidentified_event(at, key, r);
                // Any traffic from a device we found asleep means it is awake now.
                let settle = self.settle(link);
                if r.sub() != ERR10
                    && let Some(d) = self.devs.get_mut(&key)
                    && d.linked
                    && d.unreachable.is_some()
                    && d.inventory_at.is_none()
                    && d.inflight.is_none()
                {
                    d.unreachable = None;
                    d.inventory_at = Some(at + settle);
                }
            }
            _ => {}
        }
    }

    /// Rule 3 needs the device's CHANGE_HOST index to decode its event 0. A report
    /// shaped like one (feature event 0, swid 0, `[from, to]`, rest zero) from a
    /// device not identified yet is a switch we cannot follow: say so.
    fn unidentified_event(&mut self, at: Instant, key: DevKey, r: &Report) {
        let p = r.params();
        let shaped = r.sub() < 0x40
            && r.addr() == 0x00
            && p.len() >= 2
            && p[0] != p[1]
            && p[0] < 6
            && p[1] < 6
            && p[2..].iter().all(|&b| b == 0);
        if !shaped {
            return;
        }
        let why = match self.devs.get(&key) {
            Some(d) if d.info.is_some() => return,
            None => "no link-up seen yet".to_string(),
            Some(d) => match (d.inventory_at, d.inflight, &d.unreachable) {
                (Some(t), _, _) => format!(
                    "settling, inventory in {} ms",
                    t.saturating_duration_since(at).as_millis()
                ),
                (_, Some(_), _) => "inventory running".into(),
                (_, _, Some(e)) => format!("not answering ({e})"),
                _ => "no inventory".into(),
            },
        };
        self.log(
            Level::Warn,
            format!(
                "{}: missed switch: device not identified yet ({why}); looks like \
                 CHANGE_HOST event 0 ch{} -> ch{} at feature index {}",
                self.label(key),
                p[0] as u16 + 1,
                p[1] as u16 + 1,
                r.sub()
            ),
        );
    }

    /// A device without inventory in this run takes its identity from the cache
    /// entry last seen in the same slot of the same link: on a receiver only with
    /// the same wireless PID (any device can be paired into a slot since); a direct
    /// link is the device itself, its PID compared only when both are known.
    fn apply_cache(&mut self, key: DevKey) {
        let Some((uid, receiver)) = self
            .links
            .get(&key.link)
            .map(|l| (l.uid.clone(), l.kind.is_receiver()))
        else {
            return;
        };
        let Some(d) = self.devs.get(&key) else { return };
        if d.info.is_some() {
            return;
        }
        let wpid = d.wpid;
        let Some(e) = self
            .cache
            .values()
            .find(|e| {
                e.link == uid
                    && e.devnum == key.devnum
                    && if receiver {
                        wpid.is_some() && e.wpid == wpid
                    } else {
                        wpid.is_none() || e.wpid.is_none() || e.wpid == wpid
                    }
            })
            .cloned()
        else {
            return;
        };
        let d = self.devs.get_mut(&key).expect("checked");
        d.info = Some(e.info.clone());
        let (serial, fw) = (e.serial.clone(), e.firmware.clone());
        d.from_cache = Some(e);
        self.log(
            Level::Info,
            format!(
                "{}: identified from cache (serial {serial}, firmware {fw}) until its inventory",
                self.label(key)
            ),
        );
    }

    /// After an inventory: drop a cache entry it contradicts, store the fresh one.
    fn refresh_cache(&mut self, key: DevKey) {
        let Some(uid) = self.links.get(&key.link).map(|l| l.uid.clone()) else {
            return;
        };
        let Some(d) = self.devs.get_mut(&key) else {
            return;
        };
        // The hit first: the serial comes from this inventory, not the cache entry.
        let hit = d.from_cache.take();
        let serial = d.read_serial();
        let Some(info) = d.info.as_ref() else { return };
        let entry = match (&serial, &info.firmware) {
            (Some(serial), Some(fw)) => Some(CachedDevice {
                serial: serial.clone(),
                firmware: fw.clone(),
                link: uid.clone(),
                devnum: key.devnum,
                wpid: d.paired.as_ref().map(|p| p.pairing.wpid).or(d.wpid),
                pairing_kind: d.paired.as_ref().map(|p| p.pairing.kind),
                info: DeviceInfo {
                    current_host: None,
                    notes: vec![],
                    ..info.clone()
                },
            }),
            _ => None,
        };
        if let Some(h) = &hit
            && entry
                .as_ref()
                .is_none_or(|e| e.serial != h.serial || e.firmware != h.firmware)
        {
            let now = entry.as_ref().map_or("unknown".into(), |e| {
                format!("serial {}, firmware {}", e.serial, e.firmware)
            });
            let label = self.label(key);
            self.log(
                Level::Info,
                format!(
                    "{label}: cache entry (serial {}, firmware {}) does not match the device \
                     ({now}): replaced",
                    h.serial, h.firmware
                ),
            );
        }
        let before = self.cache.clone();
        // One device per slot: entries of whoever was here before go.
        self.cache.retain(|s, e| {
            !(e.link == uid && e.devnum == key.devnum)
                || entry.as_ref().is_some_and(|n| &n.serial == s)
        });
        if let Some(h) = hit
            && entry.as_ref().is_none_or(|e| e.serial != h.serial)
        {
            self.cache.remove(&h.serial);
        }
        if let Some(e) = entry {
            self.cache.insert(e.serial.clone(), e);
        }
        if self.cache != before {
            self.out
                .push(Output::SaveCache(self.cache.values().cloned().collect()));
        }
    }

    fn link_up(&mut self, at: Instant, key: DevKey) {
        let settle = self.settle(key.link);
        let d = self.devs.entry(key).or_insert_with(Device::new);
        d.conn_gen += 1;
        d.linked = true;
        d.unreachable = None;
        // Analytics reporting is volatile: gone after every reconnect.
        d.arm = Arm::NotNeeded;
        // Rule 8: settle, then (re)inventory. The cached feature indexes stay valid
        // meanwhile, so an event 0 during settle still triggers. The cached host does
        // not: a device that just linked up here is on this host, wherever we last
        // sent it, and stays unknown (never "already on target") until re-inventory.
        if let Some(i) = d.info.as_mut() {
            i.current_host = None;
        }
        d.inventory_at = Some(at + settle);
        let gen_ = d.conn_gen;
        self.log(
            Level::Info,
            format!("{}: link up (connection {gen_})", self.label(key)),
        );
        self.apply_cache(key);
    }

    fn link_down(&mut self, at: Instant, key: DevKey) {
        if let Some(d) = self.devs.get_mut(&key) {
            d.linked = false;
            d.inventory_at = None;
            // A job still running for this connection must not mark it online again.
            d.inflight = None;
            d.arm = Arm::NotNeeded;
        }
        self.held.retain(|(k, _)| *k != key);
        // Rule 4: a follower that drops its link inside the window has left for the
        // target of its write in flight (BLE often leaves without an ack). A switch
        // still waiting behind that write was never sent: no proof for its target.
        let sent = self.inflight.remove(&key);
        for t in &mut self.active {
            for op in t
                .ops
                .iter_mut()
                .filter(|o| o.dev == key && o.outcome.is_none())
            {
                op.outcome = Some(if op.waiting {
                    OpOutcome::Failed(match &sent {
                        Some(s) => format!(
                            "left (for ch{}) before this switch could be sent",
                            s.target as u16 + 1
                        ),
                        None => "left before this switch could be sent".into(),
                    })
                } else {
                    OpOutcome::Left(at.saturating_duration_since(op.first_sent))
                });
            }
        }
        if let (Some(s), Some(d)) = (sent, self.devs.get_mut(&key))
            && let Some(i) = d.info.as_mut()
        {
            i.current_host = Some(s.target);
        }
    }

    fn resolve_ops(&mut self, key: DevKey, outcome: OpOutcome) {
        for t in &mut self.active {
            for op in t
                .ops
                .iter_mut()
                .filter(|o| o.dev == key && o.outcome.is_none())
            {
                op.outcome = Some(outcome.clone());
            }
        }
    }

    /// An ack or error reply to the follower's setCurrentHost in flight. It answers
    /// that write only (no target echo): the op that sent it, if still open, gets the
    /// result; a switch waiting behind it is sent, or resolved, afterwards.
    fn follow_reply(&mut self, at: Instant, key: DevKey, r: &Report) -> bool {
        let addr = report::addr(1, self.cfg.swid);
        let Some(sent) = self.inflight.get(&key) else {
            return false;
        };
        let err = match hidpp::match_raw(r, key.devnum, sent.index, addr) {
            ReplyMatch::Unrelated => return false,
            ReplyMatch::Reply(_) => None,
            ReplyMatch::Error(e) => Some(e.to_string()),
        };
        let sent = self.inflight.remove(&key).expect("checked");
        let linked = self.devs.get(&key).is_some_and(|d| d.linked);
        let owner = self.active.iter().enumerate().find_map(|(ti, t)| {
            t.ops
                .iter()
                .position(|o| {
                    o.dev == key && o.outcome.is_none() && !o.waiting && o.write_id == sent.write_id
                })
                .map(|oi| (ti, oi))
        });
        let dlabel = self.label(key);
        let ch = sent.target as u16 + 1;
        match (err, owner) {
            (None, Some((ti, oi))) => {
                let op = &mut self.active[ti].ops[oi];
                let ms = at.saturating_duration_since(op.first_sent);
                op.outcome = Some(OpOutcome::Acked(ms));
                // A retry may still sit in the reader's queue: the first write was acked.
                if op.attempts > 1 {
                    self.out.push(Output::Revoke { id: sent.write_id });
                }
                self.log(
                    Level::Info,
                    format!("{dlabel}: ack after {} ms", ms.as_millis()),
                );
            }
            (None, None) => self.log(
                Level::Info,
                format!("{dlabel}: ack for the earlier setCurrentHost(ch{ch})"),
            ),
            (Some(e), owner) => {
                self.log(
                    Level::Warn,
                    format!("{dlabel}: setCurrentHost(ch{ch}) error: {e}"),
                );
                if let Some((ti, oi)) = owner {
                    if linked && self.active[ti].ops[oi].attempts < MAX_ATTEMPTS {
                        self.retry(at, ti, oi);
                    } else {
                        self.active[ti].ops[oi].outcome = Some(OpOutcome::Failed(e));
                    }
                }
                self.dispatch_waiting(at, key, None);
                self.finish_resolved(at);
                return true;
            }
        }
        // The ack proves this target, whichever switch asked for it.
        if let Some(i) = self.devs.get_mut(&key).and_then(|d| d.info.as_mut()) {
            i.current_host = Some(sent.target);
        }
        self.dispatch_waiting(at, key, Some(sent.target));
        self.finish_resolved(at);
        true
    }

    /// Send the switch waiting for `key`'s previous write, now that the write is no
    /// longer in flight. `acked`: that write was acked for this target, so the
    /// follower is leaving for it.
    fn dispatch_waiting(&mut self, now: Instant, key: DevKey, acked: Option<u8>) {
        if self.inflight.contains_key(&key) {
            return;
        }
        let Some((ti, oi)) = self.active.iter().enumerate().find_map(|(ti, t)| {
            t.ops
                .iter()
                .position(|o| o.dev == key && o.outcome.is_none() && o.waiting)
                .map(|oi| (ti, oi))
        }) else {
            return;
        };
        let linked = self.devs.get(&key).is_some_and(|d| d.linked);
        let generation = self.active[ti].generation;
        let op = &mut self.active[ti].ops[oi];
        match acked {
            Some(t) if t == op.target => {
                op.waiting = false;
                op.outcome = Some(OpOutcome::Acked(
                    now.saturating_duration_since(op.first_sent),
                ));
            }
            Some(t) => {
                op.waiting = false;
                op.outcome = Some(OpOutcome::Failed(format!(
                    "acked the earlier switch to ch{}; not redirected",
                    t as u16 + 1
                )));
            }
            None if !linked => {
                op.waiting = false;
                op.outcome = Some(OpOutcome::Failed(
                    "left before this switch could be sent".into(),
                ));
            }
            None => {
                let (index, target) = (op.index, op.target);
                let id = self.send(now, generation, key, index, target);
                let window = self.cfg.follow_window;
                let op = &mut self.active[ti].ops[oi];
                op.waiting = false;
                op.attempts = 1;
                op.write_id = id;
                op.first_sent = now;
                op.window_end = now + window;
            }
        }
    }

    fn host_change(&mut self, at: Instant, key: DevKey, from: u8, to: u8) {
        let label = self.label(key);
        let role = self.devs.get(&key).map(Device::role);
        if role != Some(Role::Leader) {
            self.log(
                Level::Info,
                format!("{label}: CHANGE_HOST event 0 from a non-keyboard, ignored"),
            );
            return;
        }
        let ident = self.ident(key);
        self.seen_event0.insert(ident);
        self.log(
            Level::Info,
            format!(
                "{label}: CHANGE_HOST event 0: ch{} -> ch{}",
                from as u16 + 1,
                to as u16 + 1
            ),
        );
        if from == to {
            self.log(Level::Info, "from == to: ignored");
            return;
        }
        if self.press.as_ref().is_some_and(|p| p.leader.key == key) {
            self.press = None;
        }
        let Some(leader) = self.leader(key) else {
            return;
        };
        self.trigger(at, leader, to, "CHANGE_HOST event");
    }

    fn leader(&self, key: DevKey) -> Option<Leader> {
        Some(Leader {
            key,
            conn_gen: self.devs.get(&key)?.conn_gen,
            label: self.label(key),
        })
    }

    fn analytics(&mut self, at: Instant, key: DevKey, keys: &[(u16, u8)]) {
        let Some(d) = self.devs.get(&key) else { return };
        if d.role() != Role::Leader {
            return;
        }
        let current = d.info.as_ref().and_then(|i| i.current_host);
        let conn_gen = d.conn_gen;
        let label = self.label(key);
        for &(cid, state) in keys {
            if state != 1 {
                self.held.remove(&(key, cid));
                continue;
            }
            if !self.held.insert((key, cid)) {
                continue;
            }
            let Some(ch) = f::host_switch_channel(cid) else {
                continue;
            };
            let to = ch - 1;
            if current == Some(to) {
                self.log(
                    Level::Info,
                    format!("{label}: Easy-Switch ch{ch} pressed = current channel, ignored"),
                );
            } else if self.paused {
                self.log(
                    Level::Info,
                    format!("{label}: Easy-Switch ch{ch} pressed while paused"),
                );
            } else {
                self.log(
                    Level::Debug,
                    format!("{label}: Easy-Switch ch{ch} pressed; waiting for event 0"),
                );
                self.press = Some(Press {
                    leader: Leader {
                        key,
                        conn_gen,
                        label: label.clone(),
                    },
                    to,
                    deadline: at + self.cfg.analytics_wait,
                });
            }
        }
    }

    fn map_target(&self, d: &Device, to: u8) -> Option<u8> {
        let serials = d.serials();
        for m in &self.cfg.maps {
            if serials.iter().any(|s| s.eq_ignore_ascii_case(&m.follower)) {
                return m.slots.get(to as usize).map(|s| s.saturating_sub(1));
            }
        }
        Some(to)
    }

    fn trigger(&mut self, now: Instant, leader: Leader, to: u8, why: &'static str) {
        let Leader {
            key: leader,
            conn_gen,
            label,
        } = leader;
        if self.paused {
            self.log(
                Level::Info,
                format!(
                    "{label}: switch to ch{} while paused: not following",
                    to as u16 + 1
                ),
            );
            return;
        }
        // Rule 1: another leader still online here -> no guessing.
        let others: Vec<String> = self
            .devs
            .iter()
            .filter(|(k, d)| **k != leader && d.linked && d.role() == Role::Leader)
            .map(|(k, _)| self.label(*k))
            .collect();
        if !others.is_empty() {
            self.log(
                Level::Warn,
                format!(
                    "{label}: switch to ch{} not followed: another keyboard is online ({})",
                    to as u16 + 1,
                    others.join(", ")
                ),
            );
            self.last = Some(SwitchReport {
                at: now,
                to,
                outcome: Outcome::NotFollowed,
                detail: "two keyboards online".into(),
            });
            return;
        }
        // Rule 6: debounce per transition.
        let tkey = TKey {
            leader,
            conn_gen,
            to,
        };
        let horizon = self.cfg.debounce;
        self.recent
            .retain(|(_, t)| now.saturating_duration_since(*t) < horizon);
        if self.recent.iter().any(|(k, _)| *k == tkey) {
            self.log(
                Level::Debug,
                format!(
                    "{label}: duplicate trigger for ch{} ({why}), debounced",
                    to as u16 + 1
                ),
            );
            return;
        }
        self.recent.push_back((tkey, now));

        let generation = self.next_gen;
        self.next_gen += 1;
        // A newer transition cancels the unsent work of older ones.
        self.out.push(Output::Cancel { below: generation });
        self.cancel_active(now, "superseded by a newer switch");
        if let Some(i) = self.devs.get_mut(&leader).and_then(|d| d.info.as_mut()) {
            i.current_host = Some(to);
        }
        self.log(
            Level::Info,
            format!(
                "switch to ch{} ({why} on {label}): following",
                to as u16 + 1
            ),
        );

        let mut ops = vec![];
        // Unidentified devices are neither: never written to (logged at inventory).
        let candidates: Vec<DevKey> = self
            .devs
            .iter()
            .filter(|(k, d)| {
                **k != leader && d.linked && matches!(d.role(), Role::Follower | Role::Other)
            })
            .map(|(k, _)| *k)
            .collect();
        for key in candidates {
            let dlabel = self.label(key);
            // Ok((feature index, target)) or the reason not to write.
            let plan: Result<(u8, u8), OpOutcome> = {
                let d = &self.devs[&key];
                match &d.info {
                    None => Err(OpOutcome::Failed(
                        "not inventoried yet (asleep at discovery?)".into(),
                    )),
                    Some(info) => {
                        let Some(ch) = info.change_host.filter(|_| d.role() == Role::Follower)
                        else {
                            continue;
                        };
                        match self.map_target(d, to) {
                            None => Err(OpOutcome::Skipped(format!(
                                "no slot mapped for ch{}",
                                to as u16 + 1
                            ))),
                            Some(t) if info.num_hosts.is_some_and(|n| t >= n) => Err(
                                OpOutcome::Failed(format!("has no channel {}", t as u16 + 1)),
                            ),
                            Some(t) if info.current_host == Some(t) => {
                                Err(OpOutcome::Skipped("already on target".into()))
                            }
                            Some(t) => Ok((ch.index, t)),
                        }
                    }
                }
            };
            match plan {
                Err(outcome) => ops.push(Op {
                    dev: key,
                    label: dlabel,
                    target: to,
                    index: 0,
                    attempts: 0,
                    write_id: 0,
                    waiting: false,
                    first_sent: now,
                    window_end: now,
                    outcome: Some(outcome),
                }),
                // Rule 4: one setCurrentHost in flight per follower. Its reply cannot
                // tell targets apart, so this one waits until that write resolves.
                Ok((index, target)) if self.inflight.contains_key(&key) => {
                    self.log(
                        Level::Info,
                        format!(
                            "{dlabel}: setCurrentHost(ch{}) waits for the one in flight",
                            target as u16 + 1
                        ),
                    );
                    ops.push(Op {
                        dev: key,
                        label: dlabel,
                        target,
                        index,
                        attempts: 0,
                        write_id: 0,
                        waiting: true,
                        first_sent: now,
                        window_end: now,
                        outcome: None,
                    });
                }
                Ok((index, target)) => {
                    let write_id = self.send(now, generation, key, index, target);
                    ops.push(Op {
                        dev: key,
                        label: dlabel,
                        target,
                        index,
                        attempts: 1,
                        write_id,
                        waiting: false,
                        first_sent: now,
                        window_end: now + self.cfg.follow_window,
                        outcome: None,
                    });
                }
            }
        }
        self.active.push(Transition {
            generation,
            to,
            started: now,
            trigger: why,
            ops,
        });
        self.finish_resolved(now);
    }

    fn send(&mut self, now: Instant, generation: u64, key: DevKey, index: u8, target: u8) -> u64 {
        let id = self.next_write;
        self.next_write += 1;
        let report = Report::request(key.devnum, index, 1, self.cfg.swid, &[target]);
        self.log(
            Level::Info,
            format!(
                "{}: setCurrentHost(ch{}) [{}]",
                self.label(key),
                target as u16 + 1,
                report.hex()
            ),
        );
        self.out.push(Output::Write(Write {
            id,
            link: key.link,
            report,
            deadline: now + self.cfg.write_deadline,
            generation,
        }));
        self.inflight.insert(
            key,
            Sent {
                write_id: id,
                index,
                target,
                until: now + self.cfg.follow_window,
            },
        );
        id
    }

    fn retry(&mut self, now: Instant, ti: usize, oi: usize) {
        let generation = self.active[ti].generation;
        let (key, index, target) = {
            let op = &self.active[ti].ops[oi];
            (op.dev, op.index, op.target)
        };
        self.log(Level::Info, format!("{}: retrying once", self.label(key)));
        let id = self.send(now, generation, key, index, target);
        let window = self.cfg.follow_window;
        let op = &mut self.active[ti].ops[oi];
        op.attempts += 1;
        op.write_id = id;
        op.window_end = now + window;
    }

    fn cancel_active(&mut self, now: Instant, why: &str) {
        for t in &mut self.active {
            for op in t.ops.iter_mut().filter(|o| o.outcome.is_none()) {
                op.outcome = Some(OpOutcome::Cancelled(why.into()));
            }
        }
        self.finish_resolved(now);
    }

    /// Close transitions whose followers are all resolved and record the result.
    fn finish_resolved(&mut self, _now: Instant) {
        let mut i = 0;
        while i < self.active.len() {
            if self.active[i].ops.iter().any(|o| o.outcome.is_none()) {
                i += 1;
                continue;
            }
            let t = self.active.remove(i);
            let report = summarize(&t);
            let level = match report.outcome {
                Outcome::Ok | Outcome::NoFollowers => Level::Info,
                _ => Level::Warn,
            };
            self.log(
                level,
                format!(
                    "switch to ch{} ({}): {:?}: {}",
                    t.to as u16 + 1,
                    t.trigger,
                    report.outcome,
                    report.detail
                ),
            );
            self.last = Some(report);
        }
    }

    fn inventoried(&mut self, key: DevKey, conn_gen: u64, inv: Inventory) {
        let Some(d) = self.devs.get_mut(&key) else {
            return;
        };
        if d.inflight != Some(conn_gen) || d.conn_gen != conn_gen {
            // Link went down or reconnected meanwhile (a fresh inventory follows the
            // next link-up).
            return;
        }
        d.inflight = None;
        // Stable identity before this inventory (for a Unifying / direct slot that
        // got another device without any pairing data telling so).
        let old_serials = d.serials();
        if let Some(p) = inv.paired {
            // Another device paired into this slot: forget the old identity.
            if d.paired
                .as_ref()
                .is_some_and(|o| o.pairing.serial != p.pairing.serial)
            {
                d.keyboard = false;
            }
            d.paired = Some(p);
        }
        match inv.state {
            Discovery::Empty => {
                self.devs.remove(&key);
                self.inflight.remove(&key);
            }
            Discovery::Offline => {
                d.linked = false;
                d.unreachable = None;
                let label = self.label(key);
                self.log(Level::Info, format!("{label}: paired, not connected here"));
            }
            Discovery::Unreachable(why) => {
                d.unreachable = Some(why.clone());
                let label = self.label(key);
                self.log(
                    Level::Info,
                    format!("{label}: not answering ({why}); retried when it shows activity"),
                );
            }
            Discovery::Online(info) => {
                d.linked = true;
                d.unreachable = None;
                d.info = Some(info);
                self.refresh_cache(key);
                let d = self.devs.get_mut(&key).expect("present");
                // Rule 1: keyboard identity is sticky per serial within this run. A
                // device with other serials than the slot's last one is another
                // device; an inventory without any serial changes nothing.
                let serials = d.serials();
                if !old_serials.is_empty()
                    && !serials.is_empty()
                    && !serials.iter().any(|s| old_serials.contains(s))
                {
                    d.keyboard = false;
                }
                if d.role() == Role::Leader {
                    d.keyboard = true;
                    self.keyboards.extend(serials);
                } else if serials.iter().any(|s| self.keyboards.contains(s)) {
                    d.keyboard = true;
                }
                let label = self.label(key);
                let summary = self.describe(key);
                self.log(Level::Info, format!("{label}: {summary}"));
                if self.devs[&key].role() == Role::Unidentified {
                    self.log(
                        Level::Warn,
                        format!(
                            "{label}: has CHANGE_HOST but its type unknown (no device type, \
                             no Easy-Switch keys, no pairing kind): neither keyboard nor \
                             follower, not following it"
                        ),
                    );
                }
                if self.analytics_wanted(key) {
                    if self.paused {
                        if let Some(d) = self.devs.get_mut(&key) {
                            d.arm = Arm::Wanted;
                        }
                    } else {
                        self.arm(key);
                    }
                } else if let Some(d) = self.devs.get_mut(&key) {
                    d.arm = Arm::NotNeeded;
                }
            }
        }
    }

    fn describe(&self, key: DevKey) -> String {
        let d = &self.devs[&key];
        let Some(i) = &d.info else {
            return "?".into();
        };
        let role = match d.role() {
            Role::Leader => "keyboard (leader)",
            Role::Follower => "follower",
            Role::Unidentified => "type unknown: not following",
            Role::Other => "no CHANGE_HOST: ignored",
        };
        let host = match (i.current_host, i.num_hosts) {
            (Some(c), Some(n)) => format!("host {} of {n}", c as u16 + 1),
            _ => "host ?".into(),
        };
        let trig = match (d.role(), i.change_host) {
            (Role::Leader, Some(c)) => format!(
                ", CHANGE_HOST v{} announce={}",
                c.version,
                if i.announces() { "yes" } else { "no" }
            ),
            _ => String::new(),
        };
        format!("{role}, {host}{trig}")
    }

    /// Rule 3: analytics only for keyboards with Easy-Switch CIDs that have
    /// CHANGE_HOST < v2, or that do not claim to announce (getCapabilities bit 0
    /// clear) and never produced an event 0 (per serial). An announcing keyboard is
    /// never armed.
    fn analytics_wanted(&self, key: DevKey) -> bool {
        let Some(d) = self.devs.get(&key) else {
            return false;
        };
        let Some(i) = d.info.as_ref() else {
            return false;
        };
        let Some(ch) = i.change_host else {
            return false;
        };
        d.role() == Role::Leader
            && i.reprog.is_some()
            && !i.host_switch_cids.is_empty()
            && (ch.version < 2 || (!i.announces() && !self.seen_event0.contains(&self.ident(key))))
    }

    fn arm(&mut self, key: DevKey) {
        let Some(d) = self.devs.get_mut(&key) else {
            return;
        };
        let Some((index, cids)) = d
            .info
            .as_ref()
            .and_then(|i| Some((i.reprog?, i.host_switch_cids.clone())))
        else {
            return;
        };
        d.arm = Arm::Pending;
        let conn_gen = d.conn_gen;
        self.out.push(Output::Arm {
            key,
            conn_gen,
            index,
            cids,
        });
    }

    fn fire_due(&mut self, t: Instant) {
        // Receiver setup done: inventory slots that did not announce themselves.
        let sweeps: Vec<LinkId> = self
            .links
            .iter()
            .filter(|(_, l)| l.sweep_at.is_some_and(|s| s <= t))
            .map(|(id, _)| *id)
            .collect();
        for link in sweeps {
            let l = self.links.get_mut(&link).expect("listed");
            l.sweep_at = None;
            let silent: Vec<u8> = (1..=6).filter(|n| !l.announced.contains(n)).collect();
            for devnum in silent {
                let d = self
                    .devs
                    .entry(DevKey { link, devnum })
                    .or_insert_with(Device::new);
                if d.inflight.is_none() && d.inventory_at.is_none() {
                    d.inventory_at = Some(t);
                }
            }
        }
        let due: Vec<DevKey> = self
            .devs
            .iter()
            .filter(|(_, d)| d.inventory_at.is_some_and(|at| at <= t))
            .map(|(k, _)| *k)
            .collect();
        for key in due {
            let d = self.devs.get_mut(&key).expect("listed");
            d.inventory_at = None;
            d.inflight = Some(d.conn_gen);
            let known_cids = d
                .info
                .as_ref()
                .filter(|i| i.is_keyboard())
                .map(|i| i.host_switch_cids.clone());
            self.out.push(Output::Inventory {
                key,
                conn_gen: d.conn_gen,
                known_cids,
            });
        }
        if let Some(p) = self.press.take_if(|p| p.deadline <= t) {
            self.log(
                Level::Info,
                format!(
                    "{}: no event 0 within {} ms of the Easy-Switch press: using the key",
                    p.leader.label,
                    self.cfg.analytics_wait.as_millis()
                ),
            );
            self.trigger(t, p.leader, p.to, "Easy-Switch key (analytics)");
        }
        // Writes without ack or link-down within the window are no longer in flight.
        let lapsed: Vec<DevKey> = self
            .inflight
            .iter()
            .filter(|(_, s)| s.until <= t)
            .map(|(k, _)| *k)
            .collect();
        for k in &lapsed {
            self.inflight.remove(k);
        }
        // Follow windows: one retry only while the follower link is still up.
        let mut expired = vec![];
        for (ti, tr) in self.active.iter().enumerate() {
            for (oi, op) in tr.ops.iter().enumerate() {
                if op.outcome.is_none() && !op.waiting && op.window_end <= t {
                    expired.push((ti, oi));
                }
            }
        }
        for (ti, oi) in expired {
            let op = &self.active[ti].ops[oi];
            let linked = self.devs.get(&op.dev).is_some_and(|d| d.linked);
            if linked && op.attempts < MAX_ATTEMPTS {
                self.retry(t, ti, oi);
            } else {
                let window = self.cfg.follow_window.as_secs_f32();
                let n = op.attempts;
                self.active[ti].ops[oi].outcome = Some(OpOutcome::Failed(format!(
                    "no ack or link-down within {window:.0} s ({n} attempt(s))"
                )));
            }
        }
        for k in lapsed {
            self.dispatch_waiting(t, k, None);
        }
        self.finish_resolved(t);
    }

    fn refresh_status(&mut self) {
        let s = self.compute_status();
        if s != self.status {
            self.status = s.clone();
            self.out.push(Output::Status(s));
        }
    }

    fn compute_status(&self) -> Status {
        let leaders: Vec<DevKey> = self
            .devs
            .iter()
            .filter(|(_, d)| d.linked && d.role() == Role::Leader)
            .map(|(k, _)| *k)
            .collect();
        let followers = self
            .devs
            .iter()
            .filter(|(_, d)| d.linked && d.role() == Role::Follower)
            .map(|(_, d)| d.name().to_string())
            .collect();
        let busy = self
            .links
            .values()
            .any(|l| matches!(l.setup, Setup::Pending) || l.sweep_at.is_some())
            || self
                .devs
                .values()
                .any(|d| d.inventory_at.is_some() || d.inflight.is_some());
        let state = if self.paused {
            State::Paused
        } else if self.links.is_empty() {
            match self.open_failed.iter().find(|(_, (_, perm))| *perm) {
                Some((label, (e, _))) => State::PermissionDenied(format!("{label}: {e}")),
                None => State::NoReceiver,
            }
        } else if leaders.len() > 1 {
            State::TwoKeyboards
        } else if let Some(&key) = leaders.first() {
            let d = &self.devs[&key];
            let i = d.info.as_ref().expect("leader has info");
            let ch = i.change_host.expect("leader has CHANGE_HOST");
            if self.analytics_wanted(key) {
                match &d.arm {
                    Arm::Armed => State::Ready,
                    Arm::Failed(e) if ch.version >= 2 => {
                        State::Unarmed(format!("{e}; relying on CHANGE_HOST event 0"))
                    }
                    Arm::Failed(e) => State::Unarmed(e.clone()),
                    _ => State::Discovering,
                }
            } else if ch.version < 2 {
                State::Unsupported(
                    "keyboard has CHANGE_HOST v1 and no analytics-capable Easy-Switch keys".into(),
                )
            } else {
                State::Ready
            }
        } else if busy {
            State::Discovering
        } else {
            State::NoKeyboard
        };
        Status {
            state,
            leader: leaders.first().map(|k| self.devs[k].name().to_string()),
            followers,
            last: self.last.clone(),
        }
    }
}

fn summarize(t: &Transition) -> SwitchReport {
    let mut ok = 0;
    let mut bad = 0;
    let mut cancelled = 0;
    let mut parts = vec![];
    for op in &t.ops {
        let o = op.outcome.as_ref().expect("resolved");
        let s = match o {
            OpOutcome::Acked(d) => {
                ok += 1;
                format!("acked after {} ms", d.as_millis())
            }
            OpOutcome::Left(d) => {
                ok += 1;
                format!("left after {} ms", d.as_millis())
            }
            OpOutcome::Skipped(w) => format!("skipped: {w}"),
            OpOutcome::Failed(w) => {
                bad += 1;
                format!("failed: {w}")
            }
            OpOutcome::Cancelled(w) => {
                cancelled += 1;
                format!("cancelled: {w}")
            }
        };
        parts.push(format!("{} -> ch{} {s}", op.label, op.target as u16 + 1));
    }
    let outcome = if t.ops.is_empty() {
        Outcome::NoFollowers
    } else if bad == 0 && cancelled == 0 {
        Outcome::Ok
    } else if ok > 0 {
        Outcome::Partial
    } else if bad > 0 {
        Outcome::Failed
    } else {
        Outcome::Cancelled
    };
    SwitchReport {
        at: t.started,
        to: t.to,
        outcome,
        detail: if parts.is_empty() {
            "no follower online".into()
        } else {
            parts.join("; ")
        },
    }
}
