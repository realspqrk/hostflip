//! HID++ report framing.
//!
//! Layout: `report_id, devnum, sub, addr, params…`
//! - HID++ 2.0 request/reply: `sub` = feature index, `addr` = `(function << 4) | swid`.
//! - Error reply: `sub = 0xFF` (2.0) / `0x8F` (1.0), then the request's `sub, addr`, then the code.
//! - Notifications from the device have `swid == 0`.

use std::fmt;

pub const SHORT: u8 = 0x10;
pub const LONG: u8 = 0x11;
pub const VERY_LONG: u8 = 0x12;

pub const SHORT_LEN: usize = 7;
pub const LONG_LEN: usize = 20;
pub const VERY_LONG_LEN: usize = 64;

/// Sub id of a HID++ 2.0 error reply.
pub const ERR20: u8 = 0xFF;
/// Sub id of a HID++ 1.0 error reply.
pub const ERR10: u8 = 0x8F;

/// Devnum of the receiver itself; also used by devices connected directly (Bluetooth/USB).
pub const DEVNUM_RECEIVER: u8 = 0xFF;

/// Nominal length of a report with the given id.
pub fn report_len(id: u8) -> Option<usize> {
    match id {
        SHORT => Some(SHORT_LEN),
        LONG => Some(LONG_LEN),
        VERY_LONG => Some(VERY_LONG_LEN),
        _ => None,
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Report {
    bytes: Vec<u8>,
}

impl Report {
    /// Parse a raw input report (report id first). Accepts short, long and very long
    /// HID++ reports; extra trailing bytes are cut to the nominal length, missing ones
    /// zero-filled (some backends return a shorter buffer when the device does).
    pub fn parse(raw: &[u8]) -> Option<Report> {
        let len = report_len(*raw.first()?)?;
        if raw.len() < 4 {
            return None;
        }
        let mut bytes = raw[..raw.len().min(len)].to_vec();
        bytes.resize(len, 0);
        Some(Report { bytes })
    }

    /// Build a report of the given id; params are zero-padded / must fit.
    pub fn build(id: u8, devnum: u8, sub: u8, addr: u8, params: &[u8]) -> Report {
        let len = report_len(id).expect("HID++ report id");
        assert!(
            params.len() <= len - 4,
            "params too long for report 0x{id:02X}"
        );
        let mut bytes = Vec::with_capacity(len);
        bytes.extend_from_slice(&[id, devnum, sub, addr]);
        bytes.extend_from_slice(params);
        bytes.resize(len, 0);
        Report { bytes }
    }

    /// A HID++ 2.0 feature request as a long report.
    pub fn request(devnum: u8, feature_index: u8, function: u8, swid: u8, params: &[u8]) -> Report {
        Report::build(LONG, devnum, feature_index, addr(function, swid), params)
    }

    pub fn id(&self) -> u8 {
        self.bytes[0]
    }
    pub fn devnum(&self) -> u8 {
        self.bytes[1]
    }
    /// Byte 2: feature index (HID++ 2.0) or sub id (HID++ 1.0 / receiver).
    pub fn sub(&self) -> u8 {
        self.bytes[2]
    }
    /// Byte 3: `(function << 4) | swid` for HID++ 2.0.
    pub fn addr(&self) -> u8 {
        self.bytes[3]
    }
    pub fn function(&self) -> u8 {
        self.addr() >> 4
    }
    pub fn swid(&self) -> u8 {
        self.addr() & 0x0F
    }
    /// Bytes 4.. (3 for short, 16 for long reports).
    pub fn params(&self) -> &[u8] {
        &self.bytes[4..]
    }
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn hex(&self) -> String {
        hex(&self.bytes)
    }
}

impl fmt::Debug for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Report[{}]", self.hex())
    }
}

pub fn addr(function: u8, swid: u8) -> u8 {
    ((function & 0x0F) << 4) | (swid & 0x0F)
}

pub fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 3);
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 {
            s.push(' ');
        }
        s.push_str(&format!("{b:02x}"));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framing() {
        // setCidReporting(0x00D1, akey|avalid) as sent by the PoC, but with swid 0xC.
        let r = Report::request(2, 8, 3, 0x0C, &[0x00, 0xD1, 0, 0, 0, 0x03]);
        assert_eq!(r.as_bytes().len(), LONG_LEN);
        assert_eq!(
            &r.as_bytes()[..10],
            &[0x11, 0x02, 0x08, 0x3C, 0x00, 0xD1, 0, 0, 0, 0x03]
        );
        assert_eq!((r.function(), r.swid(), r.params().len()), (3, 0x0C, 16));

        // Short receiver notification; backends may hand over a padded buffer.
        let mut raw = vec![0x10, 0x02, 0x41, 0x10, 0x41, 0x66, 0xB3];
        raw.resize(32, 0);
        let s = Report::parse(&raw).unwrap();
        assert_eq!(s.hex(), "10 02 41 10 41 66 b3");
        assert_eq!(s.params(), &[0x41, 0x66, 0xB3]);

        // Truncated long report is zero-filled; unknown report ids are rejected.
        assert_eq!(
            Report::parse(&[0x11, 0x01, 0x0A, 0x1B])
                .unwrap()
                .as_bytes()
                .len(),
            LONG_LEN
        );
        assert!(Report::parse(&[0x02, 0x00, 0x00, 0x00]).is_none());
        assert!(Report::parse(&[0x11, 0x01]).is_none());
    }
}
