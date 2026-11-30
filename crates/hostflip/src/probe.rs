//! `hostflip probe`: enumerate receivers and direct (Bluetooth) devices, identify the
//! keyboard and followers, arm analytics only where the keyboard does not announce
//! host changes, then log every HID++ report (optionally following).
//!
//! Follow trigger: CHANGE_HOST event 0 `[from, to]` from a keyboard (primary), or an
//! analytics press of an Easy-Switch key (fallback). Duplicate triggers for the same
//! channel within [`FOLLOW_DEDUPE`] are dropped.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::Result;
use hidapi::HidApi;
use hidpp::features::{
    self as f, CHANGE_HOST_CAP_ANNOUNCES, CidInfo, FeatureRef, HostInfo, key_flags,
};
use hidpp::receiver::kind10_name;
use hidpp::report::{DEVNUM_RECEIVER, ERR10, ERR20, SHORT};
use hidpp::{Error, EventIndexes, Notification, Received, Report, Session};

use crate::ProbeArgs;
use crate::hid::{self, HidTransport, LinkInfo, LinkKind, SharedHub};
use crate::out::Out;

/// Solaar's fixed swid (logitech_receiver/base.py SOLAAR_SOFTWARE_ID).
const SOLAAR_SWID: u8 = 0x0B;
/// Settle delay after a link-up / device arrival before we talk to the device
/// (Solaar's ~40-request burst on keyboard reconnect takes ~0.5 s).
const SETTLE: Duration = Duration::from_millis(1000);
const PING_TIMEOUT: Duration = Duration::from_millis(1500);
const FOLLOW_TIMEOUT: Duration = Duration::from_secs(3);
const FOLLOW_DEDUPE: Duration = Duration::from_secs(2);
/// Rescan interval for appearing/disappearing links (BT devices, receiver replug).
const RESCAN: Duration = Duration::from_secs(3);
/// Do not reopen a link this soon after it died (stale enumeration entries).
const REOPEN_HOLDOFF: Duration = Duration::from_secs(6);

const INTEREST: [u16; 5] = [
    f::DEVICE_NAME,
    f::DEVICE_FW_VERSION,
    f::CHANGE_HOST,
    f::HOSTS_INFO,
    f::REPROG_CONTROLS_V4,
];

#[cfg(target_os = "macos")]
const OPEN_HINT: &str = "macOS: a permission denial (IOReturn 0xE00002C1 kIOReturnNotPrivileged / 0xE00002E2 \
     kIOReturnNotPermitted) means TCC: grant Input Monitoring to the responsible app (Terminal, iTerm, sshd-keygen-wrapper) \
     or run as root";
#[cfg(target_os = "macos")]
const SILENT_HINT: &str = "macOS: no input reports at all is the Input Monitoring (TCC) signature: open works, reads stay empty";

type S = Session<HidTransport>;

struct Dev {
    devnum: u8,
    name: String,
    /// DEVICE_NAME device type (0 keyboard, 3 mouse, ...).
    kind: Option<u8>,
    feats: BTreeMap<u16, FeatureRef>,
    cids: Vec<CidInfo>,
    /// CHANGE_HOST getCapabilities (x1814 v2+).
    change_host_caps: Option<u8>,
    armed: bool,
}

impl Dev {
    fn index(&self, feature: u16) -> Option<u8> {
        self.feats.get(&feature).map(|f| f.index)
    }
    fn event_indexes(&self) -> EventIndexes {
        EventIndexes {
            reprog: self.index(f::REPROG_CONTROLS_V4),
            change_host: self.index(f::CHANGE_HOST),
        }
    }
    /// Easy-Switch source: a keyboard, or anything with the host-switch CIDs.
    fn is_keyboard(&self) -> bool {
        self.kind == Some(0)
            || self
                .cids
                .iter()
                .any(|c| f::host_switch_channel(c.cid).is_some())
    }
    fn is_follower(&self) -> bool {
        !self.is_keyboard() && self.index(f::CHANGE_HOST).is_some()
    }
    fn announces(&self) -> bool {
        self.change_host_caps
            .is_some_and(|c| c & CHANGE_HOST_CAP_ANNOUNCES != 0)
    }
}

struct Link {
    id: usize,
    info: LinkInfo,
    s: S,
    devs: BTreeMap<u8, Dev>,
    settle: BTreeMap<u8, Instant>,
    dead: Option<String>,
}

impl Link {
    fn who(&self, devnum: u8) -> String {
        if devnum == DEVNUM_RECEIVER {
            format!("L{}:bt", self.id)
        } else {
            format!("L{}:{devnum}", self.id)
        }
    }
    fn slots(&self) -> Vec<u8> {
        match self.info.kind {
            LinkKind::Receiver => (1..=6).collect(),
            LinkKind::Direct => vec![DEVNUM_RECEIVER],
        }
    }
}

struct Probe<'a> {
    a: &'a ProbeArgs,
    out: Out,
    api: HidApi,
    hub: SharedHub,
    links: Vec<Link>,
    next_id: usize,
    /// Last open error per link key (printed when it changes).
    open_errors: HashMap<String, String>,
    died: HashMap<String, Instant>,
    held: HashSet<(usize, u8, u16)>,
    last_follow: Option<(u8, Instant)>,
}

pub fn run(a: &ProbeArgs) -> Result<()> {
    let tcc = crate::tcc::ensure_input_monitoring();
    if !tcc.is_empty() {
        println!("{tcc}");
    }
    let mut p = Probe {
        a,
        out: Out::new(a.json_log.as_deref())?,
        api: hid::new_api()?,
        hub: hid::Hub::new(),
        links: vec![],
        next_id: 0,
        open_errors: HashMap::new(),
        died: HashMap::new(),
        held: HashSet::new(),
        last_follow: None,
    };
    let found = hid::scan(&p.api);
    hid::require_any(&found)?;
    p.open_links(found, true);
    p.out.line(format!(
        "swid 0x{:X}; {} link(s) open",
        a.swid,
        p.links.len()
    ));
    if a.list {
        return Ok(());
    }
    p.listen()
}

impl Probe<'_> {
    /// Open links not yet open. `initial`: discover right away; otherwise schedule a
    /// settled discovery (a device that just appeared is still being set up by the OS
    /// and by other HID++ clients).
    fn open_links(&mut self, found: Vec<LinkInfo>, initial: bool) {
        let open: HashSet<String> = self.links.iter().map(|l| l.info.key()).collect();
        for info in found {
            let key = info.key();
            if open.contains(&key)
                || self
                    .died
                    .get(&key)
                    .is_some_and(|t| t.elapsed() < REOPEN_HOLDOFF)
            {
                continue;
            }
            let id = self.next_id;
            let t = match HidTransport::open(&self.api, &info, &self.hub, id) {
                Ok(t) => t,
                Err(e) => {
                    if self.open_errors.get(&key) != Some(&e.error) {
                        self.out.line(format!(
                            "{}: open FAILED for {}: {}",
                            info.label(),
                            e.path,
                            e.error
                        ));
                        #[cfg(target_os = "macos")]
                        self.out.line(format!("  {OPEN_HINT}"));
                        self.open_errors.insert(key, e.error);
                    }
                    continue;
                }
            };
            self.open_errors.remove(&key);
            self.next_id += 1;
            let serial = if info.serial.is_empty() {
                "-"
            } else {
                &info.serial
            };
            self.out.line(format!(
                "L{id}: {} \"{}\" serial={serial}",
                info.label(),
                info.product
            ));
            for (j, h) in info.handles.iter().enumerate() {
                let usages: Vec<String> = h
                    .usages
                    .iter()
                    .map(|(p, u)| format!("{p:04X}/{u:04X}"))
                    .collect();
                self.out.line(format!(
                    "  handle {j}: iface {} usages [{}] path {}",
                    h.interface,
                    usages.join(" "),
                    h.path.to_string_lossy()
                ));
            }
            let (sh, lo) = t.routes();
            let sh = sh
                .map(|i| format!("handle {i}"))
                .unwrap_or_else(|| "none (long only)".into());
            self.out.line(format!(
                "  opened shared; short reports -> {sh}, long -> handle {lo}"
            ));
            let mut link = Link {
                id,
                info,
                s: Session::new(t, self.a.swid),
                devs: BTreeMap::new(),
                settle: BTreeMap::new(),
                dead: None,
            };
            if initial {
                for devnum in link.slots() {
                    if let Some(d) = discover(&mut link, &mut self.out, devnum) {
                        link.devs.insert(devnum, d);
                    }
                }
                let skipped = link.s.clear_pending();
                if skipped > 0 {
                    self.out.line(format!(
                        "  ({skipped} unrelated reports seen during discovery, not shown)"
                    ));
                }
            } else {
                let at = Instant::now() + SETTLE;
                for devnum in link.slots() {
                    link.settle.insert(devnum, at);
                }
            }
            self.links.push(link);
        }
    }

    fn listen(&mut self) -> Result<()> {
        let stop = Arc::new(AtomicBool::new(false));
        {
            let stop = stop.clone();
            ctrlc::set_handler(move || stop.store(true, Ordering::Relaxed))?;
        }
        for li in 0..self.links.len() {
            let keyboards: Vec<u8> = self.links[li]
                .devs
                .values()
                .filter(|d| d.is_keyboard())
                .map(|d| d.devnum)
                .collect();
            for devnum in keyboards {
                arm_if_needed(&mut self.links[li], &mut self.out, devnum);
            }
        }
        if !self
            .links
            .iter()
            .any(|l| l.devs.values().any(Dev::is_keyboard))
        {
            self.out
                .line("keyboard not online yet: will discover it on link-up / arrival");
        }
        let followers: Vec<String> = self
            .followers()
            .iter()
            .map(|(li, d, _)| self.links[*li].who(*d))
            .collect();
        self.out.line(format!(
            "listening {}s (Ctrl-C to stop), follow={}, followers: [{}]",
            self.a.seconds,
            self.a.follow,
            followers.join(" ")
        ));

        let deadline = Instant::now() + Duration::from_secs(self.a.seconds);
        let mut next_scan = Instant::now() + RESCAN;
        while Instant::now() < deadline && !stop.load(Ordering::Relaxed) {
            let now = Instant::now();
            if now >= next_scan {
                next_scan = now + RESCAN;
                match self.api.refresh_devices() {
                    Ok(()) => {
                        let found = hid::scan(&self.api);
                        self.open_links(found, false);
                    }
                    Err(e) => self.out.note(format!("rescan failed: {e}")),
                }
            }
            for li in 0..self.links.len() {
                let due: Vec<u8> = self.links[li]
                    .settle
                    .iter()
                    .filter(|(_, t)| **t <= now)
                    .map(|(d, _)| *d)
                    .collect();
                for devnum in due {
                    self.links[li].settle.remove(&devnum);
                    link_up(&mut self.links[li], &mut self.out, devnum);
                }
            }

            if !self.links.iter().any(|l| l.s.has_pending()) {
                self.hub.borrow_mut().wait(Duration::from_millis(100));
            }
            let mut triggers = Vec::new();
            for li in 0..self.links.len() {
                while self.links[li].dead.is_none() {
                    match self.links[li].s.next(Duration::ZERO) {
                        Ok(Some(rx)) => triggers.extend(self.handle(li, &rx)),
                        Ok(None) => break,
                        Err(e) => self.links[li].dead = Some(e.to_string()),
                    }
                }
            }
            if self.a.follow {
                for (ch, why) in triggers {
                    self.follow(ch, &why);
                }
            }
            self.reap();
        }

        if !self.a.keep_armed {
            for l in self.links.iter_mut().filter(|l| l.dead.is_none()) {
                let armed: Vec<u8> = l
                    .devs
                    .values()
                    .filter(|d| d.armed)
                    .map(|d| d.devnum)
                    .collect();
                for devnum in armed {
                    self.out
                        .line(format!("{}: disarming analytics", l.who(devnum)));
                    arm(l, &mut self.out, devnum, false);
                }
            }
        }
        let dropped: u64 = self.links.iter().map(|l| l.s.dropped).sum();
        if dropped > 0 {
            self.out
                .line(format!("{dropped} non-HID++ input reports ignored"));
        }
        self.out.line("done");
        Ok(())
    }

    /// Drop links whose transport failed (device gone); they may be reopened by a rescan.
    fn reap(&mut self) {
        let mut i = 0;
        while i < self.links.len() {
            if let Some(why) = self.links[i].dead.clone() {
                let l = self.links.remove(i);
                let devs: Vec<String> = l
                    .devs
                    .values()
                    .map(|d| format!("{} \"{}\"", l.who(d.devnum), d.name))
                    .collect();
                self.out.note(format!(
                    "L{} {} gone ({why}); devices: [{}]",
                    l.id,
                    l.info.label(),
                    devs.join(", ")
                ));
                self.died.insert(l.info.key(), Instant::now());
                self.held.retain(|(li, _, _)| *li != l.id);
            } else {
                i += 1;
            }
        }
    }

    /// Followers across all links: (link position, devnum, CHANGE_HOST index).
    fn followers(&self) -> Vec<(usize, u8, u8)> {
        let mut v = Vec::new();
        for (li, l) in self
            .links
            .iter()
            .enumerate()
            .filter(|(_, l)| l.dead.is_none())
        {
            for d in l.devs.values().filter(|d| d.is_follower()) {
                v.extend(d.index(f::CHANGE_HOST).map(|i| (li, d.devnum, i)));
            }
        }
        v
    }

    /// Log one received report. Returns a follow trigger (1-based channel, reason).
    fn handle(&mut self, li: usize, rx: &Received) -> Option<(u8, String)> {
        let l = &mut self.links[li];
        let r = &rx.report;
        let mut trigger = None;
        let note = match hidpp::decode(r, |d| {
            l.devs.get(&d).map(Dev::event_indexes).unwrap_or_default()
        }) {
            Some(Notification::Connection {
                devnum,
                link_up,
                protocol,
                kind,
                wpid,
            }) => {
                if link_up {
                    l.settle.insert(devnum, rx.at + SETTLE);
                } else {
                    l.settle.remove(&devnum);
                    let id = l.id;
                    self.held.retain(|k| !(k.0 == id && k.1 == devnum));
                }
                let state = if link_up { "up" } else { "DOWN" };
                format!(
                    "CONNECTION {} link={state} kind={kind} wpid={wpid:04X} proto=0x{protocol:02X}",
                    l.who(devnum)
                )
            }
            Some(Notification::Analytics { devnum, keys }) => {
                let is_kbd = l.devs.get(&devnum).is_some_and(Dev::is_keyboard);
                let mut v = Vec::new();
                for (cid, state) in keys {
                    let mut s = format!(
                        "cid=0x{cid:04X} {}",
                        match state {
                            1 => "press",
                            0 => "release",
                            _ => "state?",
                        }
                    );
                    if state == 1 {
                        if self.held.insert((l.id, devnum, cid))
                            && let Some(ch) = f::host_switch_channel(cid).filter(|_| is_kbd)
                        {
                            s += &format!(" (Easy-Switch ch{ch})");
                            trigger = Some((ch, format!("analytics press on {}", l.who(devnum))));
                        }
                    } else {
                        self.held.remove(&(l.id, devnum, cid));
                    }
                    v.push(s);
                }
                format!("ANALYTICS {} {}", l.who(devnum), v.join(", "))
            }
            Some(Notification::HostChange { devnum, from, to }) => {
                let d = l.devs.get(&devnum);
                let name = d.map(|d| d.name.as_str()).unwrap_or("?");
                if d.is_some_and(Dev::is_keyboard) && from != to {
                    trigger = Some((to + 1, format!("CHANGE_HOST event on {}", l.who(devnum))));
                }
                format!(
                    "CHANGE_HOST event {} ({name}) from ch{} to ch{}",
                    l.who(devnum),
                    from as u16 + 1,
                    to as u16 + 1
                )
            }
            None => annotate(r, self.a.swid),
        };
        self.out.rx(rx.at, r, &note);
        trigger
    }

    /// Send every follower (on any link) to channel `ch` (1-based).
    fn follow(&mut self, ch: u8, why: &str) {
        if let Some((last, at)) = self.last_follow
            && last == ch
            && at.elapsed() < FOLLOW_DEDUPE
        {
            self.out.note(format!(
                "follow ch{ch} ({why}): already sent {} ms ago, skipped",
                at.elapsed().as_millis()
            ));
            return;
        }
        self.last_follow = Some((ch, Instant::now()));
        let followers = self.followers();
        if followers.is_empty() {
            self.out
                .note(format!("follow ch{ch} ({why}): no follower online"));
        }
        for (li, devnum, idx) in followers {
            let l = &mut self.links[li];
            let who = l.who(devnum);
            let direct = l.info.kind == LinkKind::Direct;
            self.out.tx(
                &Report::request(devnum, idx, 1, l.s.swid(), &[ch - 1]),
                &format!("follow ({why}): {who} setCurrentHost(ch{ch})"),
            );
            let t = Instant::now();
            let res = l.s.set_current_host(devnum, idx, ch - 1, FOLLOW_TIMEOUT);
            let ms = t.elapsed().as_millis();
            match res {
                Ok(()) => self.out.note(format!("follow: {who} ack after {ms} ms")),
                Err(e) => {
                    let hint = if direct {
                        " (BT devices may leave without acking; check for link loss)"
                    } else {
                        ""
                    };
                    self.out
                        .note(format!("follow: {who} {e} after {ms} ms{hint}"));
                    if let Error::Transport(m) = e {
                        l.dead = Some(m);
                    }
                }
            }
        }
    }
}

/// Read-only identification of one devnum on a link. `None` if nothing answers.
fn discover(l: &mut Link, out: &mut Out, devnum: u8) -> Option<Dev> {
    let who = l.who(devnum);
    let s = &mut l.s;
    let mut paired = String::new();
    if l.info.kind == LinkKind::Receiver && l.info.pid == 0xC548 {
        match s.bolt_pairing(devnum) {
            Ok(p) => {
                let name = s.bolt_codename(devnum).unwrap_or_default();
                paired = format!(
                    "paired \"{name}\" wpid {:04X} {} serial {:08X}; ",
                    p.wpid,
                    kind10_name(p.kind),
                    p.serial
                );
            }
            Err(e) => {
                out.line(format!("{who}: empty ({e})"));
                return None;
            }
        }
    }
    let (maj, min) = match s.protocol_version(devnum, PING_TIMEOUT) {
        Ok(v) => v,
        Err(e) => {
            let why = match e {
                Error::Hidpp10(0x04) => {
                    "offline: link not established (on another host, or off)".to_string()
                }
                e => format!("no reply: {e}"),
            };
            out.line(format!("{who}: {paired}{why}"));
            #[cfg(target_os = "macos")]
            if l.info.kind == LinkKind::Direct && e_is_timeout(&why) {
                out.line(format!("  {SILENT_HINT}"));
            }
            return None;
        }
    };
    out.line(format!("{who}: {paired}online, HID++ {maj}.{min}"));
    let mut d = Dev {
        devnum,
        name: String::new(),
        kind: None,
        feats: BTreeMap::new(),
        cids: vec![],
        change_host_caps: None,
        armed: false,
    };
    for feat in INTEREST {
        match s.feature(devnum, feat) {
            Ok(Some(fr)) => {
                d.feats.insert(feat, fr);
            }
            Ok(None) => {}
            Err(e) => out.line(format!("  getFeature 0x{feat:04X}: {e}")),
        }
    }
    if let Some(i) = d.index(f::DEVICE_NAME) {
        d.name = s
            .device_name(devnum, i)
            .unwrap_or_else(|e| format!("<name: {e}>"));
        d.kind = s.device_kind(devnum, i).ok();
    }
    let kind = d
        .kind
        .map(|k| format!("{} ({k})", f::kind_name(k)))
        .unwrap_or_else(|| "?".into());
    out.line(format!("  name \"{}\" kind={kind}", d.name));
    let feats: Vec<String> = d
        .feats
        .iter()
        .map(|(id, fr)| {
            format!(
                "{}(0x{id:04X})={} v{}",
                f::feature_name(*id),
                fr.index,
                fr.version
            )
        })
        .collect();
    out.line(format!("  features: {}", feats.join(" ")));

    if let Some(ch) = d.feats.get(&f::CHANGE_HOST).copied() {
        match s.host_info(devnum, ch.index) {
            Ok(HostInfo { num_hosts, current }) => out.line(format!(
                "  current host: {} of {num_hosts} (1-based)",
                current + 1
            )),
            Err(e) => out.line(format!("  getHostInfo: {e}")),
        }
        if ch.version >= 2 {
            match s.change_host_capabilities(devnum, ch.index) {
                Ok(c) => {
                    d.change_host_caps = Some(c);
                    let yes = if c & CHANGE_HOST_CAP_ANNOUNCES != 0 {
                        "yes"
                    } else {
                        "no"
                    };
                    out.line(format!("  change-host capabilities 0x{c:02X}: announces host change (event 0) = {yes}"));
                }
                Err(e) => out.line(format!("  change-host getCapabilities: {e}")),
            }
        } else {
            out.line(format!(
                "  change-host v{}: no getCapabilities (announce unknown)",
                ch.version
            ));
        }
    }
    if let Some(i) = d.index(f::HOSTS_INFO) {
        match s.host_names(devnum, i) {
            Ok(names) if !names.is_empty() => {
                let v: Vec<String> = names
                    .iter()
                    .map(|(h, st, n)| {
                        format!("{}=\"{n}\"{}", h + 1, if *st { "" } else { "(unpaired)" })
                    })
                    .collect();
                out.line(format!("  host names: {}", v.join(" ")));
            }
            Ok(_) => {}
            Err(e) => out.line(format!("  host names: {e}")),
        }
    }
    if let Some(i) = d.index(f::REPROG_CONTROLS_V4) {
        match read_cids(s, devnum, i) {
            Ok(cids) => {
                d.cids = cids;
                let analytics: Vec<String> = d
                    .cids
                    .iter()
                    .filter(|c| c.flags & key_flags::ANALYTICS_KEY_EVENTS != 0)
                    .map(|c| format!("{:04X}", c.cid))
                    .collect();
                out.line(format!(
                    "  keys: {} controls; analytics-capable: [{}]",
                    d.cids.len(),
                    analytics.join(" ")
                ));
                for c in d.cids.iter().filter(|c| (0x00D0..=0x00DF).contains(&c.cid)) {
                    out.line(format!(
                        "    cid 0x{:04X} task 0x{:04X} flags 0x{:04X} [{}]",
                        c.cid,
                        c.task_id,
                        c.flags,
                        key_flags::describe(c.flags)
                    ));
                }
            }
            Err(e) => out.line(format!("  getCidInfo: {e}")),
        }
    }
    let role = if d.is_keyboard() {
        if d.announces() {
            "keyboard (Easy-Switch source; trigger: CHANGE_HOST event)"
        } else {
            "keyboard (Easy-Switch source; trigger: analytics)"
        }
    } else if d.is_follower() {
        "follower"
    } else {
        "-"
    };
    out.line(format!("  role: {role}"));
    Some(d)
}

#[cfg(target_os = "macos")]
fn e_is_timeout(why: &str) -> bool {
    why.ends_with("timeout")
}

fn read_cids(s: &mut S, devnum: u8, index: u8) -> Result<Vec<CidInfo>, Error> {
    let n = s.cid_count(devnum, index)?;
    (0..n).map(|k| s.cid_info(devnum, index, k)).collect()
}

/// Keyboards that announce host changes need no analytics (and we leave 0x1B04
/// reporting alone, as Options+ does); the others get analytics armed.
fn arm_if_needed(l: &mut Link, out: &mut Out, devnum: u8) {
    let Some(d) = l.devs.get(&devnum) else { return };
    if d.announces() {
        out.note(format!(
            "{}: announces host change (x1814 caps bit 0): analytics not armed",
            l.who(devnum)
        ));
        return;
    }
    let ok = arm(l, out, devnum, true);
    if let Some(d) = l.devs.get_mut(&devnum) {
        d.armed = ok || d.armed;
    }
}

/// Arm (or disarm) analytics on the keyboard's Easy-Switch CIDs and verify.
/// Returns true if every key verified in the requested state.
fn arm(l: &mut Link, out: &mut Out, devnum: u8, on: bool) -> bool {
    let who = l.who(devnum);
    let Some(d) = l.devs.get(&devnum) else {
        return false;
    };
    let Some(i) = d.index(f::REPROG_CONTROLS_V4) else {
        return false;
    };
    let cids: Vec<u16> = d
        .cids
        .iter()
        .map(|c| c.cid)
        .filter(|&c| f::host_switch_channel(c).is_some())
        .collect();
    let want = if on { 0x01 } else { 0x00 };
    let mut all = !cids.is_empty();
    for cid in cids {
        let set = l.s.set_analytics(devnum, i, cid, on);
        let get = l.s.get_cid_reporting(devnum, i, cid);
        let verdict = match (&set, &get) {
            (Ok(()), Ok(p)) if p[5] == want => "OK".to_string(),
            (Ok(()), Ok(p)) => format!("MISMATCH (byte5=0x{:02X}, want 0x{want:02X})", p[5]),
            (Err(e), _) | (_, Err(e)) => format!("FAILED: {e}"),
        };
        all &= verdict == "OK";
        let readback = get
            .map(|p| hidpp::report::hex(&p[..6]))
            .unwrap_or_else(|e| e.to_string());
        out.note(format!(
            "{} {who} cid 0x{cid:04X}: getCidReporting [{readback}] -> {verdict}",
            if on { "arm" } else { "disarm" }
        ));
    }
    if let Some(d) = l.devs.get_mut(&devnum)
        && !on
        && all
    {
        d.armed = false;
    }
    all
}

/// Settled link-up / arrival: discover unknown devices, (re-)arm keyboards that need
/// analytics (the setting is volatile).
fn link_up(l: &mut Link, out: &mut Out, devnum: u8) {
    if !l.devs.contains_key(&devnum) {
        out.note(format!("{} settled: discovering", l.who(devnum)));
        match discover(l, out, devnum) {
            Some(d) => l.devs.insert(devnum, d),
            None => return,
        };
    }
    if l.devs[&devnum].is_keyboard() {
        arm_if_needed(l, out, devnum);
    }
}

fn annotate(r: &Report, swid: u8) -> String {
    let p = r.params();
    let tag = |sw: u8| match sw {
        0 => "event".to_string(),
        s if s == swid => "ours (late?)".to_string(),
        SOLAAR_SWID => "solaar".to_string(),
        s => format!("swid {s:X}"),
    };
    match r.sub() {
        ERR20 => format!(
            "ERR2.0 idx {} fn {} [{}] code 0x{:02X}",
            r.addr(),
            p[0] >> 4,
            tag(p[0] & 0x0F),
            p[1]
        ),
        ERR10 => format!(
            "ERR1.0 sub 0x{:02X} addr 0x{:02X} code 0x{:02X}",
            r.addr(),
            p[0],
            p[1]
        ),
        _ if r.id() == SHORT && (r.devnum() == DEVNUM_RECEIVER || r.sub() >= 0x40) => {
            format!("receiver/HID++1.0 sub 0x{:02X}", r.sub())
        }
        _ => format!("idx {} fn {} [{}]", r.sub(), r.function(), tag(r.swid())),
    }
}
