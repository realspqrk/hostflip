//! The agent's driver thread. It owns the HID links (reader threads from
//! [`crate::hid`]) and one worker thread per (link, slot), and translates between
//! them and the [`Engine`]:
//!
//! - reader input -> [`Input::Report`] (timestamped at the reader) and a copy to the
//!   link's workers, which run blocking [`Session`] jobs (setup, inventory, arming)
//!   and send results back as inputs. A sleeping device only blocks its own worker.
//! - Everything already queued is drained in receipt-time order before the engine's
//!   timers advance to wall time (one [`Input::Tick`] once drained), so a reply read
//!   before a deadline is never judged after it when the driver runs late.
//! - [`Output::Write`] -> the reader thread's queue; the reader drops it at dispatch
//!   if its deadline passed, its generation is below the cancel floor
//!   ([`Output::Cancel`]) or it was revoked ([`Output::Revoke`]).
//! - OS hotplug notifications -> coalesced rescan via hidapi and a diff of the
//!   links; plus a 60 s enumeration-only reconcile.
//! - The engine's status and inventory -> a JSON snapshot next to the lock, which
//!   `hostflip status` prints instead of talking HID++ next to the agent.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use hidapi::HidApi;
use hidpp::{Error, Report, Session, Transport};

use crate::discovery;
use crate::engine::{self, Config, DevKey, Engine, Input, Inventory, LinkId, Output};
use crate::hid::{self, LinkInfo, LinkMsg, LinkWriter, ReaderEvent, Readers, WriteGate, WriteJob};
use crate::hotplug;
use crate::logfile::Log;

/// Our HID++ software id (Solaar 0x0B, Options+ 0x0D, firmware 0x0F).
pub const SWID: u8 = 0x0C;
const RECONCILE: Duration = Duration::from_secs(60);
/// Hotplug events come in bursts (one per hidraw node / collection).
const HOTPLUG_COALESCE: Duration = Duration::from_millis(300);
/// Do not reopen a link this soon after its handle died (stale enumeration entries).
const REOPEN_HOLDOFF: Duration = Duration::from_secs(6);
/// At most this many queued messages per batch (timers wait until the queue is
/// drained).
const MAX_BATCH: usize = 1024;

enum Batch {
    Shutdown,
    /// The queue was empty after this batch.
    Drained,
    /// The batch hit [`MAX_BATCH`]: more may be queued.
    More,
}

/// Receipt-time order of one batch: reports by their reader timestamp, other
/// messages after every report queued before them (at the latest timestamp seen so
/// far, `clock` before any): another link's delayed report must not pull a link's
/// Gone ahead of that link's own earlier report.
fn order_batch(clock: Instant, batch: Vec<Msg>) -> Vec<(Instant, Msg)> {
    let mut latest = clock;
    let mut keyed: Vec<(Instant, Msg)> = batch
        .into_iter()
        .map(|m| {
            if let Msg::Link(LinkMsg {
                event: ReaderEvent::Input(at, _),
                ..
            }) = &m
            {
                latest = latest.max(*at);
                (*at, m)
            } else {
                (latest, m)
            }
        })
        .collect();
    keyed.sort_by_key(|(t, _)| *t);
    keyed
}

/// Receives every status change (on the driver thread; must not block).
pub type StatusSink = Box<dyn Fn(&engine::Status) + Send>;

pub struct Options {
    pub ble: bool,
    pub maps: Vec<engine::SlotMap>,
    pub log: Log,
    pub on_status: Option<StatusSink>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Pause,
    Resume,
    Shutdown,
}

pub enum Msg {
    Link(LinkMsg),
    Job { link: LinkId, result: JobResult },
    Hotplug,
    Command(Command),
}

impl From<LinkMsg> for Msg {
    fn from(m: LinkMsg) -> Msg {
        Msg::Link(m)
    }
}

enum Job {
    Setup,
    Inventory {
        conn_gen: u64,
        known_cids: Option<Vec<u16>>,
    },
    Arm {
        conn_gen: u64,
        index: u8,
        cids: Vec<u16>,
    },
}

pub enum JobResult {
    Setup(Result<String, String>),
    Inventory {
        devnum: u8,
        conn_gen: u64,
        inv: Inventory,
    },
    Armed {
        devnum: u8,
        conn_gen: u64,
        result: Result<(), String>,
    },
}

/// Handle of the running agent.
pub struct Agent {
    tx: Sender<Msg>,
    join: JoinHandle<Result<()>>,
}

impl Agent {
    pub fn start(opts: Options) -> Result<Agent> {
        let (tx, rx) = mpsc::channel();
        let dtx = tx.clone();
        let join = std::thread::Builder::new()
            .name("driver".into())
            .spawn(move || Driver::new(opts, dtx, rx)?.run())
            .context("spawn driver thread")?;
        Ok(Agent { tx, join })
    }

    pub fn commands(&self) -> Sender<Msg> {
        self.tx.clone()
    }

    pub fn join(self) -> Result<()> {
        match self.join.join() {
            Ok(r) => r,
            Err(_) => anyhow::bail!("driver thread panicked"),
        }
    }
}

enum WorkerIn {
    Job(Job),
    Report(Instant, Vec<u8>),
    Stop,
}

struct Worker {
    tx: Sender<WorkerIn>,
    join: Option<JoinHandle<()>>,
}

struct OpenLink {
    key: String,
    kind: engine::LinkKind,
    writer: LinkWriter,
    registers: Arc<discovery::RegisterLock>,
    workers: BTreeMap<u8, Worker>,
    _readers: Readers,
}

impl Drop for OpenLink {
    fn drop(&mut self) {
        for w in self.workers.values() {
            let _ = w.tx.send(WorkerIn::Stop);
        }
        for w in self.workers.values_mut() {
            if let Some(j) = w.join.take() {
                let _ = j.join();
            }
        }
    }
}

struct Driver {
    api: HidApi,
    engine: Engine,
    log: Log,
    ble: bool,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    gate: WriteGate,
    on_status: Option<StatusSink>,
    /// Engine time: wall time after each batch, a message's receipt time within one.
    clock: Instant,
    /// `hostflip status` reads this while we hold the lock; last content written.
    status_file: Option<PathBuf>,
    published: String,
    /// Identification cache (`devices.json`).
    cache_file: Option<PathBuf>,
    links: BTreeMap<LinkId, OpenLink>,
    next_link: LinkId,
    died: HashMap<String, Instant>,
    rescan_at: Option<Instant>,
    reconcile_at: Instant,
    _hotplug: Option<hotplug::Hotplug>,
}

fn engine_kind(info: &LinkInfo) -> engine::LinkKind {
    match (info.kind, info.pid) {
        (hid::LinkKind::Direct, _) => engine::LinkKind::Direct,
        (_, 0xC548) => engine::LinkKind::Bolt,
        _ => engine::LinkKind::Unifying,
    }
}

impl Driver {
    fn new(opts: Options, tx: Sender<Msg>, rx: Receiver<Msg>) -> Result<Driver> {
        let api = hid::new_api()?;
        let htx = tx.clone();
        let notify: hotplug::Notify = Arc::new(move || {
            let _ = htx.send(Msg::Hotplug);
        });
        let hp = match hotplug::start(notify) {
            Ok(h) => Some(h),
            Err(e) => {
                opts.log.warn(&format!(
                    "hotplug notifications unavailable ({e}); relying on the {} s reconcile",
                    RECONCILE.as_secs()
                ));
                None
            }
        };
        let cfg = Config {
            swid: SWID,
            maps: opts.maps,
            ..Config::default()
        };
        let mut engine = Engine::new(cfg);
        let cache_file = crate::dirs::device_cache_file();
        if let Some(path) = &cache_file {
            let (entries, note) = crate::devcache::load(path);
            if let Some(n) = note {
                opts.log.warn(&format!("device cache: {n}; starting empty"));
            }
            opts.log.info(&format!(
                "device cache: {} known device(s) ({})",
                entries.len(),
                path.display()
            ));
            engine.load_cache(entries);
        }
        Ok(Driver {
            api,
            engine,
            log: opts.log,
            ble: opts.ble,
            tx,
            rx,
            gate: WriteGate::default(),
            on_status: opts.on_status,
            clock: Instant::now(),
            status_file: crate::status::status_path().ok(),
            published: String::new(),
            cache_file,
            links: BTreeMap::new(),
            next_link: 0,
            died: HashMap::new(),
            rescan_at: None,
            reconcile_at: Instant::now() + RECONCILE,
            _hotplug: hp,
        })
    }

    fn run(mut self) -> Result<()> {
        self.clock = Instant::now();
        self.rescan(false);
        // The engine reports changes only; give the UI the starting point.
        if let Some(f) = &self.on_status {
            f(self.engine.status());
        }
        if self.links.is_empty() {
            self.log
                .info("no receiver found yet; waiting for one to be plugged in");
        }
        self.publish();
        loop {
            let now = Instant::now();
            let wake = [
                self.engine.next_deadline(),
                self.rescan_at,
                Some(self.reconcile_at),
            ]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or(now + RECONCILE);
            match self.rx.recv_timeout(wake.saturating_duration_since(now)) {
                Ok(m) => match self.on_batch(m) {
                    Batch::Shutdown => break,
                    // Older messages are still queued (an ack, say): process them
                    // before timers advance to wall time.
                    Batch::More => continue,
                    Batch::Drained => {}
                },
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {}
            }
            let now = Instant::now();
            self.clock = self.clock.max(now);
            if self.rescan_at.is_some_and(|t| t <= now) {
                self.rescan_at = None;
                self.rescan(true);
            }
            if self.reconcile_at <= now {
                self.reconcile_at = now + RECONCILE;
                self.rescan(true);
            }
            if self.engine.next_deadline().is_some_and(|t| t <= now) {
                self.feed(Input::Tick);
            }
            self.publish();
        }
        self.log.info("shutting down");
        self.links.clear();
        if let Some(f) = &self.status_file {
            let _ = std::fs::remove_file(f);
        }
        Ok(())
    }

    /// `first` plus everything already queued, in receipt-time order (see
    /// [`order_batch`]). Each runs at its receipt time; timers reach wall time only after the queue
    /// is drained (a batch is capped at [`MAX_BATCH`]).
    fn on_batch(&mut self, first: Msg) -> Batch {
        let mut batch = vec![first];
        let mut drained = false;
        while batch.len() < MAX_BATCH {
            match self.rx.try_recv() {
                Ok(m) => batch.push(m),
                Err(_) => {
                    drained = true;
                    break;
                }
            }
        }
        for (t, m) in order_batch(self.clock, batch) {
            if matches!(m, Msg::Command(Command::Shutdown)) {
                return Batch::Shutdown;
            }
            self.clock = self.clock.max(t);
            self.on_msg(m);
        }
        if drained { Batch::Drained } else { Batch::More }
    }

    /// Publish the engine's snapshot for `hostflip status` when it changed.
    fn publish(&mut self) {
        let Some(path) = &self.status_file else {
            return;
        };
        let Ok(json) = serde_json::to_string_pretty(&self.engine.snapshot()) else {
            return;
        };
        if json == self.published {
            return;
        }
        match crate::status::write_atomic(path, &json) {
            Ok(()) => self.published = json,
            Err(e) => {
                // Logged once per content; retried on the next change.
                self.published = json;
                self.log
                    .warn(&format!("status file {}: {e}", path.display()));
            }
        }
    }

    fn on_msg(&mut self, m: Msg) {
        match m {
            Msg::Link(LinkMsg { link, event }) => match event {
                ReaderEvent::Input(at, bytes) => {
                    let Some(l) = self.links.get(&link) else {
                        return;
                    };
                    for w in l.workers.values() {
                        let _ = w.tx.send(WorkerIn::Report(at, bytes.clone()));
                    }
                    if let Some(report) = Report::parse(&bytes) {
                        self.log.debug(&format!("RX L{link} {}", report.hex()));
                        self.feed(Input::Report { link, at, report });
                    }
                }
                ReaderEvent::WriteDropped { id, reason } => {
                    self.feed(Input::WriteFailed {
                        id,
                        error: reason.into(),
                        dropped: true,
                    });
                }
                ReaderEvent::WriteFailed { id, error } => {
                    self.log.warn(&format!("L{link}: write failed: {error}"));
                    self.feed(Input::WriteFailed {
                        id,
                        error,
                        dropped: false,
                    });
                }
                ReaderEvent::Gone(e) => self.close_link(link, &e, true),
            },
            Msg::Job { link, result } => {
                let input = match result {
                    JobResult::Setup(result) => Input::SetupDone { link, result },
                    JobResult::Inventory {
                        devnum,
                        conn_gen,
                        inv,
                    } => Input::Inventory {
                        key: DevKey { link, devnum },
                        conn_gen,
                        result: inv,
                    },
                    JobResult::Armed {
                        devnum,
                        conn_gen,
                        result,
                    } => Input::Armed {
                        key: DevKey { link, devnum },
                        conn_gen,
                        result,
                    },
                };
                self.feed(input);
            }
            Msg::Hotplug => {
                self.log.debug("hotplug notification: rescan scheduled");
                let at = Instant::now() + HOTPLUG_COALESCE;
                if self.rescan_at.is_none_or(|t| t > at) {
                    self.rescan_at = Some(at);
                }
            }
            Msg::Command(Command::Pause) => self.feed(Input::Pause),
            Msg::Command(Command::Resume) => self.feed(Input::Resume),
            Msg::Command(Command::Shutdown) => {}
        }
    }

    /// Run one input through the engine at the current engine time and execute its
    /// outputs (which may feed further inputs, e.g. a write to a link that is gone).
    fn feed(&mut self, input: Input) {
        let mut queue = VecDeque::from([input]);
        while let Some(i) = queue.pop_front() {
            for o in self.engine.handle(self.clock, i) {
                self.apply(o, &mut queue);
            }
        }
    }

    fn apply(&mut self, o: Output, queue: &mut VecDeque<Input>) {
        match o {
            Output::Write(w) => {
                let job = WriteJob {
                    bytes: w.report.as_bytes().to_vec(),
                    id: w.id,
                    generation: w.generation,
                    deadline: Some(w.deadline),
                };
                let sent = match self.links.get(&w.link) {
                    Some(l) => l.writer.send(job).map_err(|e| e.to_string()),
                    None => Err("link gone".into()),
                };
                if let Err(error) = sent {
                    queue.push_back(Input::WriteFailed {
                        id: w.id,
                        error,
                        dropped: false,
                    });
                }
            }
            Output::Cancel { below } => self.gate.cancel_below(below),
            Output::Revoke { id } => self.gate.revoke(id),
            Output::SetupReceiver { link } => {
                self.job(link, hidpp::report::DEVNUM_RECEIVER, Job::Setup)
            }
            Output::Inventory {
                key,
                conn_gen,
                known_cids,
            } => self.job(
                key.link,
                key.devnum,
                Job::Inventory {
                    conn_gen,
                    known_cids,
                },
            ),
            Output::Arm {
                key,
                conn_gen,
                index,
                cids,
            } => self.job(
                key.link,
                key.devnum,
                Job::Arm {
                    conn_gen,
                    index,
                    cids,
                },
            ),
            Output::Status(s) => {
                self.log.info(&format!("status: {s}"));
                if let Some(f) = &self.on_status {
                    f(&s);
                }
            }
            Output::Log(level, msg) => self.log.line(level, &msg),
            Output::SaveCache(entries) => {
                if let Some(path) = &self.cache_file
                    && let Err(e) = crate::devcache::save(path, entries)
                {
                    self.log
                        .warn(&format!("device cache: write {}: {e}", path.display()));
                }
            }
        }
    }

    fn job(&mut self, link: LinkId, devnum: u8, job: Job) {
        let tx = self.tx.clone();
        let Some(l) = self.links.get_mut(&link) else {
            return;
        };
        let (kind, writer, registers) = (l.kind, l.writer.clone(), l.registers.clone());
        let w = l.workers.entry(devnum).or_insert_with(|| {
            let (wtx, wrx) = mpsc::channel();
            let join = std::thread::Builder::new()
                .name(format!("job-{link}.{devnum:02x}"))
                .spawn(move || worker(link, devnum, kind, writer, registers, wrx, tx))
                .ok();
            Worker { tx: wtx, join }
        });
        if w.tx.send(WorkerIn::Job(job)).is_err() {
            self.log
                .warn(&format!("L{link}: worker for slot {devnum} is gone"));
        }
    }

    fn close_link(&mut self, link: LinkId, reason: &str, died: bool) {
        let Some(l) = self.links.remove(&link) else {
            return;
        };
        if died {
            self.died.insert(l.key.clone(), Instant::now());
            self.rescan_at = Some(Instant::now() + REOPEN_HOLDOFF);
        }
        drop(l);
        self.feed(Input::LinkClosed {
            link,
            reason: reason.into(),
        });
    }

    /// Enumerate (no HID++ traffic), close links that vanished, open new ones.
    fn rescan(&mut self, fresh: bool) {
        if let Err(e) = self.api.refresh_devices() {
            self.log.warn(&format!("HID enumeration failed: {e}"));
            return;
        }
        let found: Vec<LinkInfo> = hid::scan(&self.api)
            .into_iter()
            .filter(|l| l.complete() && (self.ble || l.kind == hid::LinkKind::Receiver))
            .collect();
        let present: HashSet<String> = found.iter().map(LinkInfo::key).collect();
        let gone: Vec<LinkId> = self
            .links
            .iter()
            .filter(|(_, l)| !present.contains(&l.key))
            .map(|(id, _)| *id)
            .collect();
        for id in gone {
            self.close_link(id, "removed", false);
        }
        let now = Instant::now();
        self.died
            .retain(|_, t| now.saturating_duration_since(*t) < REOPEN_HOLDOFF);
        let open: HashSet<String> = self.links.values().map(|l| l.key.clone()).collect();
        for info in found {
            let key = info.key();
            if open.contains(&key) {
                continue;
            }
            if let Some(t) = self.died.get(&key) {
                let at = *t + REOPEN_HOLDOFF;
                if self.rescan_at.is_none_or(|r| r > at) {
                    self.rescan_at = Some(at);
                }
                continue;
            }
            self.open(info, fresh);
        }
    }

    fn open(&mut self, info: LinkInfo, fresh: bool) {
        let id = self.next_link;
        let label = info.label();
        match hid::open_link(&self.api, &info, id, &self.tx, &self.gate) {
            Ok((readers, writer)) => {
                self.next_link += 1;
                let paths: Vec<String> = info
                    .handles
                    .iter()
                    .map(|h| h.path.to_string_lossy().into_owned())
                    .collect();
                self.log
                    .debug(&format!("L{id}: {label} paths [{}]", paths.join(", ")));
                let kind = engine_kind(&info);
                self.links.insert(
                    id,
                    OpenLink {
                        key: info.key(),
                        kind,
                        writer,
                        registers: Arc::default(),
                        workers: BTreeMap::new(),
                        _readers: readers,
                    },
                );
                self.feed(Input::LinkOpened {
                    link: id,
                    kind,
                    label,
                    uid: info.uid(),
                    fresh,
                });
            }
            Err(e) => {
                let permission = e.is_permission();
                self.feed(Input::LinkOpenFailed {
                    label,
                    error: format!("{} ({})", e.error, e.path),
                    permission,
                });
            }
        }
    }
}

/// A worker's view of its link: writes go to the reader threads, reads come from the
/// copies the driver forwards. Jobs that arrive while one runs wait in `backlog`.
///
/// Reports read off the device before our latest request was sent cannot answer it
/// and are dropped. That makes receiver register requests (whose HID++ 1.0 errors
/// carry no selector) safe across the link's workers: the [`discovery::RegisterLock`]
/// orders the requests, and a reply the driver forwards late (fanout) to the next
/// lock holder is older than that holder's request.
struct WorkerTransport {
    rx: Receiver<WorkerIn>,
    backlog: VecDeque<Job>,
    writer: LinkWriter,
    stopped: bool,
    /// When the latest request was handed to the reader thread.
    sent: Option<Instant>,
}

impl WorkerTransport {
    fn next_job(&mut self) -> Option<Job> {
        if let Some(j) = self.backlog.pop_front() {
            return Some(j);
        }
        while !self.stopped {
            match self.rx.recv() {
                Ok(WorkerIn::Job(j)) => return Some(j),
                Ok(WorkerIn::Report(..)) => {}
                Ok(WorkerIn::Stop) | Err(_) => self.stopped = true,
            }
        }
        None
    }
}

impl Transport for WorkerTransport {
    fn write(&mut self, report: &[u8]) -> Result<(), Error> {
        if self.stopped {
            return Err(Error::Transport("stopping".into()));
        }
        self.sent = Some(Instant::now());
        self.writer.send(WriteJob::untracked(report))
    }

    fn read(&mut self, timeout: Duration) -> Result<Option<(Instant, Vec<u8>)>, Error> {
        let deadline = Instant::now() + timeout;
        while !self.stopped {
            match self
                .rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(WorkerIn::Report(at, _)) if self.sent.is_some_and(|s| at < s) => {}
                Ok(WorkerIn::Report(at, r)) => return Ok(Some((at, r))),
                Ok(WorkerIn::Job(j)) => self.backlog.push_back(j),
                Ok(WorkerIn::Stop) | Err(RecvTimeoutError::Disconnected) => self.stopped = true,
                Err(RecvTimeoutError::Timeout) => return Ok(None),
            }
        }
        Err(Error::Transport("stopping".into()))
    }

    fn flush_input(&mut self) {
        loop {
            match self.rx.try_recv() {
                Ok(WorkerIn::Report(..)) => {}
                Ok(WorkerIn::Job(j)) => self.backlog.push_back(j),
                Ok(WorkerIn::Stop) | Err(mpsc::TryRecvError::Disconnected) => {
                    self.stopped = true;
                    return;
                }
                Err(mpsc::TryRecvError::Empty) => return,
            }
        }
    }
}

fn worker(
    link: LinkId,
    devnum: u8,
    kind: engine::LinkKind,
    writer: LinkWriter,
    registers: Arc<discovery::RegisterLock>,
    rx: Receiver<WorkerIn>,
    tx: Sender<Msg>,
) {
    let mut s = Session::new(
        WorkerTransport {
            rx,
            backlog: VecDeque::new(),
            writer,
            stopped: false,
            sent: None,
        },
        SWID,
    );
    while let Some(job) = s.transport_mut().next_job() {
        // Reports forwarded before this job are not replies to it.
        s.clear_pending();
        if s.transport().stopped {
            return;
        }
        let result = match job {
            Job::Setup => JobResult::Setup(
                discovery::setup_receiver(&mut s, &registers).map_err(|e| e.to_string()),
            ),
            Job::Inventory {
                conn_gen,
                known_cids,
            } => JobResult::Inventory {
                devnum,
                conn_gen,
                inv: discovery::inventory(&mut s, kind, devnum, known_cids.as_deref(), &registers),
            },
            Job::Arm {
                conn_gen,
                index,
                cids,
            } => JobResult::Armed {
                devnum,
                conn_gen,
                result: discovery::arm(&mut s, devnum, index, &cids),
            },
        };
        if s.transport().stopped || tx.send(Msg::Job { link, result }).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inventory_state(
        results: &Receiver<Msg>,
        devnum: u8,
        wait: Duration,
    ) -> Option<engine::Discovery> {
        let deadline = Instant::now() + wait;
        while let Ok(m) = results.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            if let Msg::Job {
                result: JobResult::Inventory { devnum: d, inv, .. },
                ..
            } = m
                && d == devnum
            {
                return Some(inv.state);
            }
        }
        None
    }

    fn input(link: LinkId, at: Instant) -> Msg {
        Msg::Link(LinkMsg {
            link,
            event: ReaderEvent::Input(at, vec![]),
        })
    }

    fn gone(link: LinkId) -> Msg {
        Msg::Link(LinkMsg {
            link,
            event: ReaderEvent::Gone("gone".into()),
        })
    }

    fn names(ordered: Vec<(Instant, Msg)>) -> Vec<String> {
        ordered
            .into_iter()
            .map(|(_, m)| match m {
                Msg::Link(LinkMsg {
                    link,
                    event: ReaderEvent::Input(..),
                }) => format!("report L{link}"),
                Msg::Link(LinkMsg {
                    link,
                    event: ReaderEvent::Gone(_),
                }) => format!("gone L{link}"),
                _ => "other".into(),
            })
            .collect()
    }

    /// A link's Gone stays after its own earlier report even when another link's
    /// delayed (older) report was queued between them.
    #[test]
    fn non_input_message_stays_after_every_earlier_report() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let batch = vec![input(0, ms(10)), input(1, ms(5)), gone(0), input(1, ms(7))];
        assert_eq!(
            names(order_batch(t0, batch)),
            vec!["report L1", "report L1", "report L0", "gone L0"]
        );
        // Before any report: the engine clock.
        assert_eq!(
            order_batch(ms(3), vec![gone(1), input(0, ms(1))])
                .iter()
                .map(|(t, _)| *t)
                .collect::<Vec<_>>(),
            vec![ms(1), ms(3)]
        );
    }

    /// HID++ 1.0 register errors carry no selector: slot 3's error, forwarded to
    /// slot 4's worker after slot 4 sent its own request, must not answer it.
    #[test]
    fn register_read_ignores_replies_read_before_its_request() {
        let (writer, writes) = hid::fake_writer();
        let registers = Arc::new(discovery::RegisterLock::default());
        let (result_tx, results) = mpsc::channel();
        let (a_tx, a_rx) = mpsc::channel();
        let (b_tx, b_rx) = mpsc::channel();
        let (aw, ar, at) = (writer.clone(), registers.clone(), result_tx.clone());
        let a = std::thread::spawn(move || worker(0, 3, engine::LinkKind::Bolt, aw, ar, a_rx, at));
        let b = std::thread::spawn(move || {
            worker(
                0,
                4,
                engine::LinkKind::Bolt,
                writer,
                registers,
                b_rx,
                result_tx,
            )
        });
        let job = || {
            WorkerIn::Job(Job::Inventory {
                conn_gen: 1,
                known_cids: None,
            })
        };
        let empty = vec![0x10, 0xff, 0x8f, 0x83, 0xb5, 0x08, 0];
        a_tx.send(job()).unwrap();
        let sel = |w: WriteJob| w.bytes[4];
        assert_eq!(
            sel(writes.recv_timeout(Duration::from_secs(1)).unwrap()),
            0x53
        );
        b_tx.send(job()).unwrap();
        let at = Instant::now();
        // The driver's fanout: slot 3 gets the error first...
        a_tx.send(WorkerIn::Report(at, empty.clone())).unwrap();
        assert_eq!(
            inventory_state(&results, 3, Duration::from_secs(1)),
            Some(engine::Discovery::Empty)
        );
        // ...slot 4 has taken the register lock and sent its request meanwhile...
        assert_eq!(
            sel(writes.recv_timeout(Duration::from_secs(1)).unwrap()),
            0x54
        );
        // ...and then receives the same (older) error.
        b_tx.send(WorkerIn::Report(at, empty.clone())).unwrap();
        assert_eq!(
            inventory_state(&results, 4, Duration::from_millis(300)),
            None,
            "slot 4 accepted slot 3's error"
        );
        // Its own reply (read after its request) still counts.
        b_tx.send(WorkerIn::Report(Instant::now(), empty)).unwrap();
        assert_eq!(
            inventory_state(&results, 4, Duration::from_secs(1)),
            Some(engine::Discovery::Empty)
        );
        a_tx.send(WorkerIn::Stop).unwrap();
        b_tx.send(WorkerIn::Stop).unwrap();
        a.join().unwrap();
        b.join().unwrap();
    }
}
