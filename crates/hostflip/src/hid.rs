//! hidapi transports. A *link* is one HID++ endpoint with its own devnum space:
//! - a receiver (Bolt/Unifying) HID++ interface, usage page 0xFF00; one handle on
//!   Linux, one per top-level collection on Windows (0x0001 short, 0x0002 long);
//! - a directly connected (Bluetooth) device, usage page 0xFF43 usage 0x0202, long
//!   reports only, devnum 0xFF.
//!
//! Every handle is owned by a reader thread that also performs the writes routed to
//! it (`HidDevice` is `Send`, not `Sync`), timestamps input at receipt and sends it
//! as [`LinkMsg`] to one channel. The agent's driver owns that channel directly; the
//! single-threaded tools (probe, status) use a [`Hub`], where each link's
//! [`HidTransport`] pulls its own reports and parks other links' reports in their
//! inboxes, so one request can block without losing (or re-timing) other traffic.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::ffi::CString;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use hidapi::HidApi;
use hidpp::report::{LONG, SHORT, VERY_LONG};
use hidpp::{Error, Transport};

pub const LOGITECH: u16 = 0x046D;
pub const USAGE_PAGE_HIDPP: u16 = 0xFF00;
/// Top-level collection usages on page 0xFF00: 0x0001 = short (0x10), 0x0002 = long (0x11).
pub const USAGE_SHORT: u16 = 0x0001;
pub const USAGE_LONG: u16 = 0x0002;
/// Bluetooth (direct) HID++ collection: page 0xFF43, usage 0x0202, long reports only.
pub const USAGE_PAGE_HIDPP_BT: u16 = 0xFF43;
pub const USAGE_BT_LONG: u16 = 0x0202;

pub fn receiver_name(pid: u16) -> Option<&'static str> {
    match pid {
        0xC548 => Some("Bolt"),
        0xC52B | 0xC532 => Some("Unifying"),
        _ => None,
    }
}

/// One openable path (a top-level collection on Windows, the whole interface or
/// device elsewhere).
#[derive(Debug, Clone)]
pub struct Handle {
    pub path: CString,
    pub interface: i32,
    /// All (usage_page, usage) pairs hidapi reported for this path.
    pub usages: Vec<(u16, u16)>,
}

impl Handle {
    fn has(&self, page: u16, usage: u16) -> bool {
        self.usages.contains(&(page, usage))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkKind {
    Receiver,
    /// Directly connected device (Bluetooth; USB-wired would look the same).
    Direct,
}

#[derive(Debug, Clone)]
pub struct LinkInfo {
    pub kind: LinkKind,
    pub pid: u16,
    pub serial: String,
    pub product: String,
    pub handles: Vec<Handle>,
}

impl LinkInfo {
    /// Stable identity for "already open" checks across rescans.
    pub fn key(&self) -> String {
        let mut p: Vec<String> = self
            .handles
            .iter()
            .map(|h| h.path.to_string_lossy().into_owned())
            .collect();
        p.sort();
        p.join("|")
    }

    /// Identity that survives replugs and restarts (unlike the OS paths in
    /// [`Self::key`]): product id + USB/Bluetooth serial, paths when there is none.
    pub fn uid(&self) -> String {
        if self.serial.is_empty() {
            format!("{:04X}:{}", self.pid, self.key())
        } else {
            format!("{:04X}:{}", self.pid, self.serial)
        }
    }

    /// Windows lists a receiver's short and long collections as separate paths that
    /// may arrive one by one: only a receiver with both is usable.
    pub fn complete(&self) -> bool {
        match self.kind {
            LinkKind::Direct => true,
            LinkKind::Receiver if cfg!(windows) => [USAGE_SHORT, USAGE_LONG]
                .iter()
                .all(|&u| self.handles.iter().any(|h| h.has(USAGE_PAGE_HIDPP, u))),
            LinkKind::Receiver => !self.handles.is_empty(),
        }
    }

    pub fn label(&self) -> String {
        match self.kind {
            LinkKind::Receiver => format!(
                "{} receiver 046D:{:04X}",
                receiver_name(self.pid).unwrap_or("?"),
                self.pid
            ),
            LinkKind::Direct => format!("direct \"{}\" 046D:{:04X}", self.product, self.pid),
        }
    }
}

pub fn new_api() -> Result<HidApi> {
    let api = HidApi::new().context("hidapi init")?;
    // Darwin opens devices exclusively by default; Options+ holds them, so we must
    // share. The `macos-shared-device` crate feature already does this in
    // HidApi::new(); set it explicitly as well so a feature mix-up cannot regress it.
    #[cfg(target_os = "macos")]
    api.set_open_exclusive(false);
    Ok(api)
}

/// All HID++ links: receivers (grouped per receiver) and direct devices (one per
/// path), deduplicated by path. hidapi lists one entry per usage pair, often with the
/// same path (Linux hidraw, macOS IOHIDDevice); Windows lists one path per collection.
pub fn scan(api: &HidApi) -> Vec<LinkInfo> {
    let mut paths: BTreeMap<Vec<u8>, (Handle, &hidapi::DeviceInfo)> = BTreeMap::new();
    for d in api.device_list().filter(|d| d.vendor_id() == LOGITECH) {
        let usage = (d.usage_page(), d.usage());
        let e = paths
            .entry(d.path().to_bytes().to_vec())
            .or_insert_with(|| {
                (
                    Handle {
                        path: d.path().to_owned(),
                        interface: d.interface_number(),
                        usages: vec![],
                    },
                    d,
                )
            });
        if !e.0.usages.contains(&usage) {
            e.0.usages.push(usage);
        }
    }
    let mut receivers: BTreeMap<(u16, String, i32), LinkInfo> = BTreeMap::new();
    let mut direct = Vec::new();
    for (h, d) in paths.into_values() {
        let serial = d.serial_number().unwrap_or("").to_string();
        let product = d.product_string().unwrap_or("").to_string();
        let is_receiver = receiver_name(d.product_id()).is_some();
        if is_receiver && h.usages.iter().any(|(p, _)| *p == USAGE_PAGE_HIDPP) {
            let key = (d.product_id(), serial.clone(), h.interface);
            receivers
                .entry(key)
                .or_insert_with(|| LinkInfo {
                    kind: LinkKind::Receiver,
                    pid: d.product_id(),
                    serial,
                    product,
                    handles: vec![],
                })
                .handles
                .push(h);
        } else if !is_receiver && h.has(USAGE_PAGE_HIDPP_BT, USAGE_BT_LONG) {
            direct.push(LinkInfo {
                kind: LinkKind::Direct,
                pid: d.product_id(),
                serial,
                product,
                handles: vec![h],
            });
        }
    }
    receivers.into_values().chain(direct).collect()
}

/// What a reader thread reports about its handle.
#[derive(Debug)]
pub enum ReaderEvent {
    /// Input report, timestamped when it was read off the device.
    Input(Instant, Vec<u8>),
    /// A tracked write was not sent: stale (deadline passed or generation cancelled).
    WriteDropped { id: u64, reason: &'static str },
    /// A write failed at the OS level.
    WriteFailed { id: u64, error: String },
    /// The handle is dead (unplugged, BT link down, I/O error); the thread has exited.
    Gone(String),
}

#[derive(Debug)]
pub struct LinkMsg {
    pub link: usize,
    pub event: ReaderEvent,
}

/// One queued write. `generation != 0` ties it to a switch transition: it is dropped at
/// dispatch when `generation` is below the shared cancel floor, its id was revoked, or
/// the deadline has passed (see [`WriteGate`]).
#[derive(Debug, Clone)]
pub struct WriteJob {
    pub bytes: Vec<u8>,
    /// 0 = untracked (only failures are reported, with id 0).
    pub id: u64,
    pub generation: u64,
    pub deadline: Option<Instant>,
}

impl WriteJob {
    pub fn untracked(bytes: &[u8]) -> WriteJob {
        WriteJob {
            bytes: bytes.to_vec(),
            id: 0,
            generation: 0,
            deadline: None,
        }
    }
}

/// How long a revoked id is remembered: far beyond any write deadline, after which
/// the write was either dispatched or dropped anyway.
const REVOKE_MEMORY: Duration = Duration::from_secs(10);

/// Dispatch-time cancellation shared by the driver and the reader threads: a cancel
/// floor for whole transitions and single revoked write ids.
#[derive(Clone, Default)]
pub struct WriteGate {
    floor: Arc<AtomicU64>,
    revoked: Arc<Mutex<HashMap<u64, Instant>>>,
}

impl WriteGate {
    /// Writes with a generation below `below` are dropped.
    pub fn cancel_below(&self, below: u64) {
        self.floor.fetch_max(below, Ordering::AcqRel);
    }

    /// Drop write `id` if it has not been dispatched yet.
    pub fn revoke(&self, id: u64) {
        let now = Instant::now();
        let mut r = self.revoked.lock().unwrap_or_else(|e| e.into_inner());
        r.retain(|_, t| now.saturating_duration_since(*t) < REVOKE_MEMORY);
        r.insert(id, now);
    }

    fn stale(&self, w: &WriteJob) -> Option<&'static str> {
        if w.id != 0
            && self
                .revoked
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&w.id)
                .is_some()
        {
            Some("revoked")
        } else if w.generation != 0 && w.generation < self.floor.load(Ordering::Acquire) {
            Some("cancelled")
        } else if w.deadline.is_some_and(|d| Instant::now() > d) {
            Some("deadline passed")
        } else {
            None
        }
    }
}

/// Write side of a link: routes each report to the handle for its report id
/// (Windows splits short and long collections). Cheap to clone.
#[derive(Clone)]
pub struct LinkWriter {
    senders: Vec<Sender<WriteJob>>,
    short_to: Option<usize>,
    long_to: usize,
}

impl LinkWriter {
    pub fn send(&self, job: WriteJob) -> std::result::Result<(), Error> {
        let to = match job.bytes.first() {
            Some(&SHORT) => self.short_to.ok_or_else(|| {
                Error::Transport("short report on a long-only (direct) link".into())
            })?,
            Some(&LONG) | Some(&VERY_LONG) => self.long_to,
            _ => return Err(Error::Transport("not a HID++ report".into())),
        };
        self.senders[to]
            .send(job)
            .map_err(|_| Error::Transport("reader thread gone".into()))
    }

    /// (short handle, long handle) indexes; `None` for short on direct links.
    pub fn routes(&self) -> (Option<usize>, usize) {
        (self.short_to, self.long_to)
    }
}

/// The reader threads of one link; dropping stops and joins them (within one poll).
pub struct Readers {
    stop: Arc<AtomicBool>,
    joins: Vec<JoinHandle<()>>,
}

impl Drop for Readers {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for j in self.joins.drain(..) {
            let _ = j.join();
        }
    }
}

/// Poll interval of the reader threads; bounds write latency and shutdown time.
const POLL_MS: i32 = 10;

/// A handle that could not be opened (kept verbatim for diagnosis, e.g. macOS TCC).
#[derive(Debug)]
pub struct OpenError {
    pub path: String,
    pub error: String,
}

impl OpenError {
    /// OS permission problem (no udev rule, macOS Input Monitoring, Windows ACL).
    pub fn is_permission(&self) -> bool {
        let e = self.error.to_ascii_lowercase();
        [
            "permission",
            "access is denied",
            "e00002e2",
            "e00002c1",
            "not permitted",
        ]
        .iter()
        .any(|k| e.contains(k))
    }
}

/// Open every handle of a link shared and start one reader thread per handle. All
/// reader threads send [`LinkMsg`]s (converted into `M`) to `tx`. `gate` cancels
/// tracked writes at dispatch (see [`WriteJob`]).
pub fn open_link<M: From<LinkMsg> + Send + 'static>(
    api: &HidApi,
    info: &LinkInfo,
    link: usize,
    tx: &Sender<M>,
    gate: &WriteGate,
) -> std::result::Result<(Readers, LinkWriter), OpenError> {
    let fail = |h: &Handle, e: String| OpenError {
        path: h.path.to_string_lossy().into_owned(),
        error: e,
    };
    if info.handles.is_empty() {
        return Err(OpenError {
            path: String::new(),
            error: "link has no handle".into(),
        });
    }
    // Route by collection usage when a receiver's handles are split (Windows);
    // otherwise one handle serves everything. Direct devices take long reports only.
    let split = info.handles.len() > 1;
    let pick = |usage: u16| {
        info.handles
            .iter()
            .position(|h| split && h.has(USAGE_PAGE_HIDPP, usage))
            .unwrap_or(0)
    };
    let (short_to, long_to) = match info.kind {
        LinkKind::Receiver => (Some(pick(USAGE_SHORT)), pick(USAGE_LONG)),
        LinkKind::Direct => (None, 0),
    };
    let stop = Arc::new(AtomicBool::new(false));
    // On failure `readers` drops here and joins the threads already started.
    let mut readers = Readers {
        stop: stop.clone(),
        joins: vec![],
    };
    let mut senders = vec![];
    for (i, h) in info.handles.iter().enumerate() {
        let dev = api.open_path(&h.path).map_err(|e| fail(h, e.to_string()))?;
        #[cfg(target_os = "macos")]
        match dev.is_open_exclusive() {
            Ok(false) => {}
            Ok(true) => {
                return Err(fail(
                    h,
                    "opened exclusively; refusing (would lock out Logi Options+)".into(),
                ));
            }
            Err(e) => return Err(fail(h, format!("is_open_exclusive: {e}"))),
        }
        let (wtx, wrx) = mpsc::channel::<WriteJob>();
        let (tx, stop, gate) = (tx.clone(), stop.clone(), gate.clone());
        let join = std::thread::Builder::new()
            .name(format!("hid-{link}.{i}"))
            .spawn(move || reader(dev, link, wrx, tx, stop, gate))
            .map_err(|e| fail(h, format!("spawn reader: {e}")))?;
        readers.joins.push(join);
        senders.push(wtx);
    }
    Ok((
        readers,
        LinkWriter {
            senders,
            short_to,
            long_to,
        },
    ))
}

fn reader<M: From<LinkMsg>>(
    dev: hidapi::HidDevice,
    link: usize,
    writes: Receiver<WriteJob>,
    tx: Sender<M>,
    stop: Arc<AtomicBool>,
    gate: WriteGate,
) {
    let send = |event| tx.send(LinkMsg { link, event }.into()).is_ok();
    let mut buf = [0u8; 64];
    while !stop.load(Ordering::Relaxed) {
        while let Ok(w) = writes.try_recv() {
            // Dispatch-time staleness check: a write queued for a superseded or
            // paused transition, revoked, or past its deadline, is never sent.
            if let Some(reason) = gate.stale(&w) {
                send(ReaderEvent::WriteDropped { id: w.id, reason });
                continue;
            }
            if let Err(e) = dev.write(&w.bytes) {
                send(ReaderEvent::WriteFailed {
                    id: w.id,
                    error: e.to_string(),
                });
            }
        }
        match dev.read_timeout(&mut buf, POLL_MS) {
            Ok(0) => {}
            Ok(n) => {
                if !send(ReaderEvent::Input(Instant::now(), buf[..n].to_vec())) {
                    return;
                }
            }
            Err(e) => {
                // Device gone (unplugged, BT link down, switched away) or I/O error.
                send(ReaderEvent::Gone(format!("read: {e}")));
                return;
            }
        }
    }
}

type Item = std::result::Result<(Instant, Vec<u8>), String>;

/// Fan-in of all reader threads for the single-threaded probe/status tools.
pub struct Hub {
    tx: Sender<LinkMsg>,
    rx: Receiver<LinkMsg>,
    inbox: HashMap<usize, VecDeque<Item>>,
    /// Open links; late messages from closed links are dropped.
    alive: HashSet<usize>,
}

pub type SharedHub = Rc<RefCell<Hub>>;

impl Hub {
    pub fn new() -> SharedHub {
        let (tx, rx) = mpsc::channel();
        Rc::new(RefCell::new(Hub {
            tx,
            rx,
            inbox: HashMap::new(),
            alive: HashSet::new(),
        }))
    }

    fn item(m: LinkMsg) -> Option<(usize, Item)> {
        let item = match m.event {
            ReaderEvent::Input(at, r) => Ok((at, r)),
            ReaderEvent::WriteFailed { error, .. } => Err(format!("write: {error}")),
            ReaderEvent::Gone(e) => Err(e),
            ReaderEvent::WriteDropped { .. } => return None,
        };
        Some((m.link, item))
    }

    fn park(&mut self, m: LinkMsg) {
        if let Some((link, item)) = Hub::item(m)
            && self.alive.contains(&link)
        {
            self.inbox.entry(link).or_default().push_back(item);
        }
    }

    /// Block until any link has input (or `timeout`).
    pub fn wait(&mut self, timeout: Duration) {
        if self.inbox.values().any(|q| !q.is_empty()) {
            return;
        }
        if let Ok(m) = self.rx.recv_timeout(timeout) {
            self.park(m);
        }
    }

    fn read_for(&mut self, link: usize, timeout: Duration) -> Option<Item> {
        if let Some(i) = self.inbox.get_mut(&link).and_then(VecDeque::pop_front) {
            return Some(i);
        }
        let deadline = Instant::now() + timeout;
        loop {
            match self
                .rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(m) if m.link == link => match Hub::item(m) {
                    Some((_, i)) => return Some(i),
                    None => continue,
                },
                Ok(m) => self.park(m),
                Err(RecvTimeoutError::Timeout) => return None,
                Err(RecvTimeoutError::Disconnected) => unreachable!("hub holds a sender"),
            }
        }
    }
}

/// Blocking [`Transport`] over one link for the single-threaded tools (probe,
/// status): pulls its own reports from the [`Hub`] and parks other links' reports.
pub struct HidTransport {
    link: usize,
    hub: SharedHub,
    writer: LinkWriter,
    _readers: Readers,
}

impl HidTransport {
    pub fn open(
        api: &HidApi,
        info: &LinkInfo,
        hub: &SharedHub,
        link: usize,
    ) -> std::result::Result<HidTransport, OpenError> {
        let tx = hub.borrow().tx.clone();
        let (readers, writer) = open_link(api, info, link, &tx, &WriteGate::default())?;
        hub.borrow_mut().alive.insert(link);
        Ok(HidTransport {
            link,
            hub: hub.clone(),
            writer,
            _readers: readers,
        })
    }

    /// (short handle, long handle) indexes; `None` for short on direct links.
    pub fn routes(&self) -> (Option<usize>, usize) {
        self.writer.routes()
    }
}

impl Transport for HidTransport {
    fn write(&mut self, report: &[u8]) -> std::result::Result<(), Error> {
        self.writer.send(WriteJob::untracked(report))
    }

    fn read(
        &mut self,
        timeout: Duration,
    ) -> std::result::Result<Option<(Instant, Vec<u8>)>, Error> {
        match self.hub.borrow_mut().read_for(self.link, timeout) {
            None => Ok(None),
            Some(Ok(r)) => Ok(Some(r)),
            Some(Err(e)) => Err(Error::Transport(e)),
        }
    }
}

impl Drop for HidTransport {
    fn drop(&mut self) {
        if let Ok(mut hub) = self.hub.try_borrow_mut() {
            hub.inbox.remove(&self.link);
            hub.alive.remove(&self.link);
        }
    }
}

/// Fail early with a clear message if nothing HID++ is attached.
pub fn require_any(links: &[LinkInfo]) -> Result<()> {
    if links.is_empty() {
        bail!(
            "no Logitech HID++ endpoint found: no receiver (Bolt C548 / Unifying C52B, usage page 0xFF00) \
             and no direct device (usage page 0xFF43 usage 0x0202)"
        );
    }
    Ok(())
}

/// A writer whose reports land in a channel (worker tests).
#[cfg(test)]
pub(crate) fn fake_writer() -> (LinkWriter, Receiver<WriteJob>) {
    let (tx, rx) = mpsc::channel();
    (
        LinkWriter {
            senders: vec![tx],
            short_to: Some(0),
            long_to: 0,
        },
        rx,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hub_parks_other_links_and_keeps_order() {
        let hub = Hub::new();
        let tx = hub.borrow().tx.clone();
        hub.borrow_mut().alive.extend([0, 1]);
        let t0 = Instant::now();
        for (link, b) in [(0, 0xA0), (1, 0xB0), (0, 0xA1), (7, 0xEE), (1, 0xB1)] {
            tx.send(LinkMsg {
                link,
                event: ReaderEvent::Input(t0, vec![b]),
            })
            .unwrap();
        }
        let mut h = hub.borrow_mut();
        let got = |h: &mut Hub, link| h.read_for(link, Duration::ZERO).map(|i| i.unwrap().1[0]);
        // Link 1 reads first: link 0's reports are parked, link 7 (closed) is dropped.
        assert_eq!(got(&mut h, 1), Some(0xB0));
        assert_eq!(got(&mut h, 0), Some(0xA0));
        assert_eq!(got(&mut h, 0), Some(0xA1));
        assert_eq!(got(&mut h, 1), Some(0xB1));
        assert_eq!(got(&mut h, 0), None);
        assert!(!h.inbox.contains_key(&7));
    }
}
