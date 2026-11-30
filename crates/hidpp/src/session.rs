//! Request/reply over a [`Transport`], matched by devnum, feature index, function and
//! software id. Everything else that arrives while waiting (other clients' replies,
//! notifications) is queued, timestamped, and handed out by [`Session::next`].

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::error::Error;
use crate::report::{self, ERR10, ERR20, Report};

/// Raw report I/O. Implementations carry both short and long HID++ reports
/// (on Windows that means two collections behind one transport).
pub trait Transport {
    /// Send one report (report id first).
    fn write(&mut self, report: &[u8]) -> Result<(), Error>;
    /// Wait up to `timeout` for the next input report, with the time it was read off
    /// the device. `Ok(None)` on timeout; a zero timeout polls once.
    fn read(&mut self, timeout: Duration) -> Result<Option<(Instant, Vec<u8>)>, Error>;
    /// Drop input already buffered (it predates any request sent after this call).
    fn flush_input(&mut self) {}
}

#[derive(Debug, Clone)]
pub struct Received {
    pub at: Instant,
    pub report: Report,
}

/// What a report means relative to one outstanding request.
#[derive(Debug, PartialEq, Eq)]
pub enum ReplyMatch<'a> {
    /// Successful reply; the 16 (or 3) parameter bytes.
    Reply(&'a [u8]),
    /// Error reply addressed to this request.
    Error(Error),
    /// Not for this request.
    Unrelated,
}

/// Classify `r` against a HID++ 2.0 request `(devnum, feature_index, function, swid)`.
/// A non-zero `swid` is required: swid 0 marks device notifications, which can look
/// exactly like replies (e.g. 1B04 event 2 vs. getCidReporting fn 2).
pub fn match_reply(
    r: &Report,
    devnum: u8,
    feature_index: u8,
    function: u8,
    swid: u8,
) -> ReplyMatch<'_> {
    if swid == 0 {
        return ReplyMatch::Unrelated;
    }
    match_raw(r, devnum, feature_index, report::addr(function, swid))
}

/// Classify `r` against any request by its `(devnum, sub, addr)` bytes; also covers
/// HID++ 1.0 register access (`sub` 0x80..0x83, `addr` = register).
pub fn match_raw(r: &Report, devnum: u8, sub: u8, addr: u8) -> ReplyMatch<'_> {
    if r.devnum() != devnum {
        return ReplyMatch::Unrelated;
    }
    let p = r.params();
    match r.sub() {
        // Error layout: `id dev FF|8F <request sub> <request addr> <code>`.
        ERR20 if r.addr() == sub && p[0] == addr => ReplyMatch::Error(Error::Hidpp20(p[1])),
        ERR10 if r.addr() == sub && p[0] == addr => ReplyMatch::Error(Error::Hidpp10(p[1])),
        s if s == sub && r.addr() == addr => ReplyMatch::Reply(p),
        _ => ReplyMatch::Unrelated,
    }
}

pub struct Session<T: Transport> {
    transport: T,
    swid: u8,
    pending: VecDeque<Received>,
    /// Raw input reports that were not HID++ (unknown report id).
    pub dropped: u64,
}

const PENDING_MAX: usize = 4096;

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(2);

impl<T: Transport> Session<T> {
    /// `swid` must be 1..=15 and should differ from other HID++ clients on the same
    /// receiver (Solaar 0x0B, G HUB 0x0D, LGSTrayEx 0x0A, OpenRGB 0x07, firmware 0x0F).
    pub fn new(transport: T, swid: u8) -> Self {
        assert!((1..=15).contains(&swid), "swid must be 1..=15");
        Session {
            transport,
            swid,
            pending: VecDeque::new(),
            dropped: 0,
        }
    }

    pub fn swid(&self) -> u8 {
        self.swid
    }

    pub fn transport(&self) -> &T {
        &self.transport
    }

    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }

    pub fn into_transport(self) -> T {
        self.transport
    }

    pub fn send(&mut self, r: &Report) -> Result<(), Error> {
        self.transport.write(r.as_bytes())
    }

    /// HID++ 2.0 request; returns the reply parameters (16 bytes for long replies).
    pub fn request(
        &mut self,
        devnum: u8,
        feature_index: u8,
        function: u8,
        params: &[u8],
        timeout: Duration,
    ) -> Result<Vec<u8>, Error> {
        self.request_where(devnum, feature_index, function, params, timeout, |_| true)
    }

    /// Like [`Session::request`], but a reply is only accepted when `accept(params)`
    /// holds (e.g. the CID echo matches). Rejected look-alikes are queued as unrelated.
    pub fn request_where(
        &mut self,
        devnum: u8,
        feature_index: u8,
        function: u8,
        params: &[u8],
        timeout: Duration,
        accept: impl Fn(&[u8]) -> bool,
    ) -> Result<Vec<u8>, Error> {
        let req = Report::request(devnum, feature_index, function, self.swid, params);
        let addr = req.addr();
        self.transact(
            &req,
            timeout,
            |r| match_raw(r, devnum, feature_index, addr),
            accept,
        )
    }

    /// HID++ 1.0 register request as a short report (`sub` 0x81 read short, 0x83 read
    /// long register, …). Replies may come back short or long.
    pub fn register_request(
        &mut self,
        devnum: u8,
        sub: u8,
        register: u8,
        params: &[u8],
        timeout: Duration,
        accept: impl Fn(&[u8]) -> bool,
    ) -> Result<Vec<u8>, Error> {
        let req = Report::build(report::SHORT, devnum, sub, register, params);
        self.transact(
            &req,
            timeout,
            |r| match_raw(r, devnum, sub, register),
            accept,
        )
    }

    fn transact(
        &mut self,
        req: &Report,
        timeout: Duration,
        classify: impl for<'r> Fn(&'r Report) -> ReplyMatch<'r>,
        accept: impl Fn(&[u8]) -> bool,
    ) -> Result<Vec<u8>, Error> {
        self.send(req)?;
        let deadline = Instant::now() + timeout;
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Err(Error::Timeout);
            }
            let Some(rx) = self.read_one(deadline - now)? else {
                continue;
            };
            match classify(&rx.report) {
                ReplyMatch::Reply(p) if accept(p) => return Ok(p.to_vec()),
                ReplyMatch::Error(e) => return Err(e),
                _ => self.queue(rx),
            }
        }
    }

    /// Next report that no request consumed: queued ones first, then the transport.
    /// A zero timeout polls once without blocking.
    pub fn next(&mut self, timeout: Duration) -> Result<Option<Received>, Error> {
        if let Some(rx) = self.pending.pop_front() {
            return Ok(Some(rx));
        }
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(rx) = self.read_one(deadline.saturating_duration_since(Instant::now()))? {
                return Ok(Some(rx));
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
        }
    }

    /// Reports queued by earlier requests, not yet handed out by [`Session::next`].
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Discard queued reports and input the transport has buffered (returns how many
    /// were queued). Use before requests whose replies carry no identity of their
    /// own, e.g. HID++ 1.0 register errors.
    pub fn clear_pending(&mut self) -> usize {
        self.transport.flush_input();
        let n = self.pending.len();
        self.pending.clear();
        n
    }

    fn read_one(&mut self, timeout: Duration) -> Result<Option<Received>, Error> {
        match self.transport.read(timeout)? {
            None => Ok(None),
            Some((at, raw)) => match Report::parse(&raw) {
                Some(report) => Ok(Some(Received { at, report })),
                None => {
                    self.dropped += 1;
                    Ok(None)
                }
            },
        }
    }

    fn queue(&mut self, rx: Received) {
        if self.pending.len() >= PENDING_MAX {
            self.pending.pop_front();
        }
        self.pending.push_back(rx);
    }
}

#[cfg(test)]
pub(crate) mod fake {
    use super::*;

    /// Scripted transport: each write is answered by `respond`, whose reports are
    /// delivered in order on subsequent reads.
    type Responder = Box<dyn FnMut(&[u8]) -> Vec<Vec<u8>>>;

    pub struct FakeTransport {
        pub written: Vec<Vec<u8>>,
        pub inbox: VecDeque<Vec<u8>>,
        pub respond: Responder,
    }

    impl FakeTransport {
        pub fn new(respond: impl FnMut(&[u8]) -> Vec<Vec<u8>> + 'static) -> Self {
            FakeTransport {
                written: vec![],
                inbox: VecDeque::new(),
                respond: Box::new(respond),
            }
        }
    }

    impl Transport for FakeTransport {
        fn write(&mut self, report: &[u8]) -> Result<(), Error> {
            self.written.push(report.to_vec());
            let replies = (self.respond)(report);
            self.inbox.extend(replies);
            Ok(())
        }
        fn read(&mut self, _timeout: Duration) -> Result<Option<(Instant, Vec<u8>)>, Error> {
            Ok(self.inbox.pop_front().map(|r| (Instant::now(), r)))
        }
    }

    pub fn long(bytes: &[u8]) -> Vec<u8> {
        let mut v = bytes.to_vec();
        v.resize(report::LONG_LEN, 0);
        v
    }
}

#[cfg(test)]
mod tests {
    use super::fake::*;
    use super::*;

    const SW: u8 = 0x0C;

    #[test]
    fn reply_matching_skips_unrelated_and_queues_them() {
        // Request: dev 2, feature index 8 (1B04), fn 2 getCidReporting(0x00D1).
        let t = FakeTransport::new(|req| {
            assert_eq!(&req[..6], &[0x11, 0x02, 0x08, 0x2C, 0x00, 0xD1]);
            vec![
                long(&[0x11, 0x02, 0x08, 0x2B, 0x00, 0xD1, 0, 0, 0, 0x01]), // Solaar's swid 0xB
                long(&[0x11, 0x02, 0x08, 0x20, 0x00, 0xD1, 0x01]), // analytics event, swid 0
                long(&[0x11, 0x01, 0x08, 0x2C, 0x00, 0xD1]),       // other device
                long(&[0x11, 0x02, 0x08, 0x3C, 0x00, 0xD1]),       // other function
                long(&[0x11, 0x02, 0x08, 0x2C, 0x00, 0xD2, 0, 0, 0, 0x00]), // ours, wrong CID echo
                vec![0x20, 0x01, 0x02],                            // not HID++
                long(&[0x11, 0x02, 0x08, 0x2C, 0x00, 0xD1, 0, 0, 0, 0x01]), // ours
            ]
        });
        let mut s = Session::new(t, SW);
        let p = s
            .request_where(2, 8, 2, &[0x00, 0xD1], DEFAULT_TIMEOUT, |p| {
                p[..2] == [0x00, 0xD1]
            })
            .unwrap();
        assert_eq!(p.len(), 16);
        assert_eq!(p[5], 0x01);
        assert_eq!(s.dropped, 1);
        let queued: Vec<u8> = std::iter::from_fn(|| s.next(Duration::ZERO).unwrap())
            .map(|r| r.report.addr())
            .collect();
        assert_eq!(queued, vec![0x2B, 0x20, 0x2C, 0x3C, 0x2C]);
    }

    #[test]
    fn error_replies_and_timeout() {
        let t = FakeTransport::new(|req| match req[1] {
            // HID++2.0 error for our addr, preceded by an error for someone else's swid.
            2 => vec![
                long(&[0x11, 0x02, 0xFF, 0x08, 0x3B, 0x02]),
                long(&[0x11, 0x02, 0xFF, 0x08, 0x3C, 0x02]),
            ],
            // Receiver: HID++1.0 error for an empty slot.
            3 => vec![vec![0x10, 0x03, 0x8F, 0x00, 0x1C, 0x08, 0x00]],
            _ => vec![],
        });
        let mut s = Session::new(t, SW);
        assert_eq!(
            s.request(2, 8, 3, &[0, 0xD1], DEFAULT_TIMEOUT),
            Err(Error::Hidpp20(0x02))
        );
        assert_eq!(
            s.request(3, 0, 1, &[0, 0, 0xAA], DEFAULT_TIMEOUT),
            Err(Error::Hidpp10(0x08))
        );
        assert_eq!(
            s.request(4, 0, 1, &[], Duration::from_millis(20)),
            Err(Error::Timeout)
        );
        // The foreign error stays visible to the event loop.
        assert_eq!(
            s.next(Duration::ZERO).unwrap().unwrap().report.params()[0],
            0x3B
        );
    }
}
