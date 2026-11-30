//! HID++ 2.0 features used by Hostflip and their calls. Feature indexes are resolved
//! per device via ROOT getFeature, never hardcoded.

use std::time::Duration;

use crate::error::Error;
use crate::session::{DEFAULT_TIMEOUT, Session, Transport};

pub const ROOT: u16 = 0x0000;
pub const FEATURE_SET: u16 = 0x0001;
pub const DEVICE_FW_VERSION: u16 = 0x0003;
pub const DEVICE_NAME: u16 = 0x0005;
pub const CHANGE_HOST: u16 = 0x1814;
pub const HOSTS_INFO: u16 = 0x1815;
pub const REPROG_CONTROLS_V4: u16 = 0x1B04;

/// ROOT is always at index 0.
pub const ROOT_INDEX: u8 = 0;

pub fn feature_name(id: u16) -> &'static str {
    match id {
        ROOT => "ROOT",
        FEATURE_SET => "FEATURE_SET",
        DEVICE_FW_VERSION => "DEVICE_FW_VERSION",
        DEVICE_NAME => "DEVICE_NAME",
        CHANGE_HOST => "CHANGE_HOST",
        HOSTS_INFO => "HOSTS_INFO",
        REPROG_CONTROLS_V4 => "REPROG_CONTROLS_V4",
        _ => "?",
    }
}

/// DEVICE_NAME fn2 device type.
pub fn kind_name(kind: u8) -> &'static str {
    match kind {
        0 => "keyboard",
        1 => "remote control",
        2 => "numpad",
        3 => "mouse",
        4 => "touchpad",
        5 => "trackball",
        6 => "presenter",
        7 => "receiver",
        _ => "?",
    }
}

/// Easy-Switch keys on MX keyboards: CID 0x00D1..0x00D3 = channel 1..3.
pub const HOST_SWITCH_CIDS: [u16; 3] = [0x00D1, 0x00D2, 0x00D3];

/// 1-based Easy-Switch channel for a host-switch CID.
pub fn host_switch_channel(cid: u16) -> Option<u8> {
    HOST_SWITCH_CIDS
        .iter()
        .position(|&c| c == cid)
        .map(|i| i as u8 + 1)
}

/// REPROG_CONTROLS_V4 key flags (bytes 4 and 8 of getCidInfo as one bitfield, per Solaar).
pub mod key_flags {
    pub const ANALYTICS_KEY_EVENTS: u16 = 0x0400;
    pub const RAW_XY: u16 = 0x0100;
    pub const VIRTUAL: u16 = 0x0080;
    pub const PERSISTENTLY_DIVERTABLE: u16 = 0x0040;
    pub const DIVERTABLE: u16 = 0x0020;
    pub const REPROGRAMMABLE: u16 = 0x0010;
    pub const FN_SENSITIVE: u16 = 0x0008;
    pub const NONSTANDARD: u16 = 0x0004;
    pub const IS_FN: u16 = 0x0002;
    pub const MSE: u16 = 0x0001;

    pub fn describe(flags: u16) -> String {
        const NAMES: [(u16, &str); 10] = [
            (ANALYTICS_KEY_EVENTS, "analytics"),
            (RAW_XY, "raw_xy"),
            (VIRTUAL, "virtual"),
            (PERSISTENTLY_DIVERTABLE, "persist_divertable"),
            (DIVERTABLE, "divertable"),
            (REPROGRAMMABLE, "reprogrammable"),
            (FN_SENSITIVE, "fn_sensitive"),
            (NONSTANDARD, "nonstandard"),
            (IS_FN, "is_fn"),
            (MSE, "mse"),
        ];
        let v: Vec<&str> = NAMES
            .iter()
            .filter(|(b, _)| flags & b != 0)
            .map(|(_, n)| *n)
            .collect();
        v.join(",")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CidInfo {
    pub cid: u16,
    pub task_id: u16,
    pub flags: u16,
}

/// ROOT getFeature result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeatureRef {
    pub index: u8,
    /// Feature type flags (obsolete/hidden/engineering).
    pub flags: u8,
    pub version: u8,
}

/// CHANGE_HOST getCapabilities bit 0: device announces host changes (event 0).
pub const CHANGE_HOST_CAP_ANNOUNCES: u8 = 0x01;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostInfo {
    pub num_hosts: u8,
    /// 0-based.
    pub current: u8,
}

/// Feature calls on top of a [`Session`]. `devnum` is the receiver slot (1..6) or
/// 0xFF for a directly connected device.
impl<T: Transport> Session<T> {
    /// ROOT fn1 getProtocolVersion; returns (major, minor). Doubles as a ping.
    pub fn protocol_version(&mut self, devnum: u8, timeout: Duration) -> Result<(u8, u8), Error> {
        const PING: u8 = 0x5A;
        let p = self.request_where(devnum, ROOT_INDEX, 1, &[0, 0, PING], timeout, |p| {
            p[2] == PING
        })?;
        Ok((p[0], p[1]))
    }

    /// ROOT fn0 getFeature; `None` if the device lacks the feature.
    pub fn feature(&mut self, devnum: u8, feature: u16) -> Result<Option<FeatureRef>, Error> {
        let [hi, lo] = feature.to_be_bytes();
        let p = self.request(devnum, ROOT_INDEX, 0, &[hi, lo], DEFAULT_TIMEOUT)?;
        Ok(if p[0] == 0 && feature != ROOT {
            None
        } else {
            Some(FeatureRef {
                index: p[0],
                flags: p[1],
                version: p[2],
            })
        })
    }

    /// Feature index only (see [`Session::feature`]).
    pub fn feature_index(&mut self, devnum: u8, feature: u16) -> Result<Option<u8>, Error> {
        Ok(self.feature(devnum, feature)?.map(|f| f.index))
    }

    /// DEVICE_NAME fn0 + fn1 chunks.
    pub fn device_name(&mut self, devnum: u8, index: u8) -> Result<String, Error> {
        let len = self.request(devnum, index, 0, &[], DEFAULT_TIMEOUT)?[0] as usize;
        let mut name = Vec::with_capacity(len);
        while name.len() < len {
            let off = name.len() as u8;
            let p = self.request(devnum, index, 1, &[off], DEFAULT_TIMEOUT)?;
            let take = (len - name.len()).min(p.len());
            if take == 0 {
                return Err(Error::Malformed("empty name chunk"));
            }
            name.extend_from_slice(&p[..take]);
        }
        Ok(String::from_utf8_lossy(&name)
            .trim_end_matches('\0')
            .to_string())
    }

    /// DEVICE_FW_VERSION fn0 getDeviceInfo: the 4-byte unit id (params 1..5), a
    /// per-device identity that is the same over every link.
    pub fn unit_id(&mut self, devnum: u8, index: u8) -> Result<u32, Error> {
        let p = self.request(devnum, index, 0, &[], DEFAULT_TIMEOUT)?;
        Ok(u32::from_be_bytes([p[1], p[2], p[3], p[4]]))
    }

    /// DEVICE_FW_VERSION: the main application firmware (entity type 0, else the first
    /// entity) as `PPPnn.rr_Bbbbb`, e.g. `RBK68.03_B0010`.
    pub fn firmware_version(&mut self, devnum: u8, index: u8) -> Result<String, Error> {
        let count = self.request(devnum, index, 0, &[], DEFAULT_TIMEOUT)?[0].max(1);
        let mut first = None;
        for entity in 0..count {
            let p = self.request(devnum, index, 1, &[entity], DEFAULT_TIMEOUT)?;
            let prefix: String = p[1..4]
                .iter()
                .filter(|c| c.is_ascii_graphic())
                .map(|&c| c as char)
                .collect();
            let v = format!(
                "{prefix}{:02X}.{:02X}_B{:04X}",
                p[4],
                p[5],
                u16::from_be_bytes([p[6], p[7]])
            );
            if p[0] & 0x0F == 0 {
                return Ok(v);
            }
            first.get_or_insert(v);
        }
        first.ok_or(Error::Malformed("no firmware entity"))
    }

    /// DEVICE_NAME fn2 getDeviceType.
    pub fn device_kind(&mut self, devnum: u8, index: u8) -> Result<u8, Error> {
        Ok(self.request(devnum, index, 2, &[], DEFAULT_TIMEOUT)?[0])
    }

    /// CHANGE_HOST fn0 getHostInfo.
    pub fn host_info(&mut self, devnum: u8, index: u8) -> Result<HostInfo, Error> {
        let p = self.request(devnum, index, 0, &[], DEFAULT_TIMEOUT)?;
        Ok(HostInfo {
            num_hosts: p[0],
            current: p[1],
        })
    }

    /// CHANGE_HOST fn4 getCapabilities (x1814 v2+). Bit 0 ([`CHANGE_HOST_CAP_ANNOUNCES`])
    /// = the device sends event 0 `[from, to]` before it leaves.
    pub fn change_host_capabilities(&mut self, devnum: u8, index: u8) -> Result<u8, Error> {
        Ok(self.request(devnum, index, 4, &[], DEFAULT_TIMEOUT)?[0])
    }

    /// CHANGE_HOST fn1 setCurrentHost (0-based). The device usually acks before it
    /// leaves; an idle mouse can take ~1 s.
    pub fn set_current_host(
        &mut self,
        devnum: u8,
        index: u8,
        host: u8,
        timeout: Duration,
    ) -> Result<(), Error> {
        self.request(devnum, index, 1, &[host], timeout).map(|_| ())
    }

    /// HOSTS_INFO host names (read-only; Solaar also *writes* the current one, we don't).
    /// Returns `(0-based host, paired/status flag, name)`.
    pub fn host_names(&mut self, devnum: u8, index: u8) -> Result<Vec<(u8, bool, String)>, Error> {
        let p = self.request(devnum, index, 0, &[], DEFAULT_TIMEOUT)?;
        let (caps, num) = (p[0], p[2]);
        let mut out = Vec::new();
        if caps & 0x01 == 0 {
            return Ok(out);
        }
        for host in 0..num {
            let h = self.request(devnum, index, 1, &[host], DEFAULT_TIMEOUT)?;
            let (status, len) = (h[1] != 0, h[4] as usize);
            let mut name = Vec::new();
            while name.len() < len {
                let off = name.len() as u8;
                let c =
                    self.request_where(devnum, index, 3, &[host, off], DEFAULT_TIMEOUT, |c| {
                        c[0] == host
                    })?;
                let take = (len - name.len()).min(14);
                name.extend_from_slice(&c[2..2 + take]);
            }
            out.push((
                host,
                status,
                String::from_utf8_lossy(&name)
                    .trim_end_matches('\0')
                    .to_string(),
            ));
        }
        Ok(out)
    }

    /// REPROG_CONTROLS_V4 fn0 getCount.
    pub fn cid_count(&mut self, devnum: u8, index: u8) -> Result<u8, Error> {
        Ok(self.request(devnum, index, 0, &[], DEFAULT_TIMEOUT)?[0])
    }

    /// REPROG_CONTROLS_V4 fn1 getCidInfo(index).
    pub fn cid_info(&mut self, devnum: u8, index: u8, key: u8) -> Result<CidInfo, Error> {
        let p = self.request(devnum, index, 1, &[key], DEFAULT_TIMEOUT)?;
        Ok(CidInfo {
            cid: u16::from_be_bytes([p[0], p[1]]),
            task_id: u16::from_be_bytes([p[2], p[3]]),
            flags: p[4] as u16 | (p[8] as u16) << 8,
        })
    }

    /// REPROG_CONTROLS_V4 fn3 setCidReporting with the analytics byte (6th param):
    /// `flags_hi = avalid | akey` (`0x03` on, `0x02` off). Volatile.
    pub fn set_analytics(
        &mut self,
        devnum: u8,
        index: u8,
        cid: u16,
        on: bool,
    ) -> Result<(), Error> {
        let [hi, lo] = cid.to_be_bytes();
        let flags_hi = if on { 0x03 } else { 0x02 };
        self.request_where(
            devnum,
            index,
            3,
            &[hi, lo, 0, 0, 0, flags_hi],
            DEFAULT_TIMEOUT,
            |p| p[..2] == [hi, lo],
        )
        .map(|_| ())
    }

    /// REPROG_CONTROLS_V4 fn2 getCidReporting; returns the raw reply params
    /// (byte 5 = analytics flags; `0x01` = akey on).
    pub fn get_cid_reporting(&mut self, devnum: u8, index: u8, cid: u16) -> Result<Vec<u8>, Error> {
        let [hi, lo] = cid.to_be_bytes();
        self.request_where(devnum, index, 2, &[hi, lo], DEFAULT_TIMEOUT, |p| {
            p[..2] == [hi, lo]
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::fake::*;

    #[test]
    fn firmware_version_picks_main_application() {
        let t = FakeTransport::new(|req| {
            let (dev, feat, addr) = (req[1], req[2], req[3]);
            match (feat, addr >> 4, req[4]) {
                (2, 0, _) => vec![long(&[0x11, dev, 2, addr, 2])],
                // Entity 0: bootloader; entity 1: main application.
                (2, 1, 0) => vec![long(&[
                    0x11, dev, 2, addr, 1, b'B', b'O', b'T', 0x01, 0x00, 0x00, 0x05,
                ])],
                (2, 1, 1) => vec![long(&[
                    0x11, dev, 2, addr, 0, b'R', b'B', b'K', 0x68, 0x03, 0x00, 0x10,
                ])],
                _ => vec![],
            }
        });
        let mut s = Session::new(t, 0x0C);
        assert_eq!(s.firmware_version(2, 2), Ok("RBK68.03_B0010".into()));
    }

    #[test]
    fn feature_lookup_and_name() {
        let t = FakeTransport::new(|req| {
            let (dev, feat, addr) = (req[1], req[2], req[3]);
            match (feat, addr >> 4, req[4], req[5]) {
                (0, 0, 0x1B, 0x04) => vec![long(&[0x11, dev, 0, addr, 0x08, 0x00, 0x05])],
                (0, 0, 0x18, 0x15) => vec![long(&[0x11, dev, 0, addr, 0x0A, 0x00, 0x02])],
                (0, 0, 0x18, 0x14) => vec![long(&[0x11, dev, 0, addr, 0x00])], // missing
                (3, 0, _, _) => vec![long(&[0x11, dev, 3, addr, 20])],
                (3, 1, off, _) => {
                    let name = b"MX Mechanical Keyboard"; // 22 bytes, but count says 20
                    let mut r = vec![0x11, dev, 3, addr];
                    r.extend(name.iter().skip(off as usize).take(16));
                    vec![long(&r)]
                }
                _ => vec![],
            }
        });
        let mut s = Session::new(t, 0x0C);
        assert_eq!(s.feature_index(2, REPROG_CONTROLS_V4), Ok(Some(8)));
        assert_eq!(s.feature_index(2, CHANGE_HOST), Ok(None));
        assert_eq!(
            s.feature(2, HOSTS_INFO),
            Ok(Some(FeatureRef {
                index: 10,
                flags: 0,
                version: 2
            }))
        );
        assert_eq!(s.device_name(2, 3).unwrap(), "MX Mechanical Keyboa");
        assert_eq!(s.transport().written[5][4], 16, "second chunk at offset 16");
    }

    #[test]
    fn cid_info_flags_and_channels() {
        let t = FakeTransport::new(|req| {
            vec![long(&[
                0x11, req[1], req[2], req[3], 0x00, 0xD1, 0x00, 0xAE, 0x04, 0x00, 0x00, 0x00, 0x04,
            ])]
        });
        let mut s = Session::new(t, 0x0C);
        let ci = s.cid_info(2, 8, 5).unwrap();
        assert_eq!(ci.cid, 0x00D1);
        assert_eq!(
            ci.flags,
            key_flags::ANALYTICS_KEY_EVENTS | key_flags::NONSTANDARD
        );
        assert_eq!(host_switch_channel(0x00D3), Some(3));
        assert_eq!(host_switch_channel(0x00D4), None);
    }
}
