//! Decoding of unsolicited reports: receiver connection notifications and the
//! feature events Hostflip cares about.

use crate::report::{Report, SHORT};

/// Feature indexes of one device, needed to recognise its events.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EventIndexes {
    pub reprog: Option<u8>,
    pub change_host: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notification {
    /// Receiver notification `0x41` (device connection), short report.
    Connection {
        devnum: u8,
        link_up: bool,
        /// Wireless protocol byte (0x10 seen on Bolt).
        protocol: u8,
        /// HID++1.0 device type, low nibble of the flags byte (1 keyboard, 2 mouse).
        kind: u8,
        wpid: u16,
    },
    /// REPROG_CONTROLS_V4 event 2 (analytics key events): up to five (cid, state) pairs,
    /// state 1 = press, 0 = release.
    Analytics { devnum: u8, keys: Vec<(u16, u8)> },
    /// CHANGE_HOST event 0, sent by announcing keyboards before they leave:
    /// `from` = current host, `to` = target host, both 0-based.
    HostChange { devnum: u8, from: u8, to: u8 },
}

/// Decode a notification. `indexes(devnum)` supplies the device's feature indexes.
/// Feature events must have swid 0 *and* the exact event number: a reply to our own
/// getCidReporting (fn 2) has `addr = 0x2<swid>` and must not count as an event.
pub fn decode(r: &Report, indexes: impl Fn(u8) -> EventIndexes) -> Option<Notification> {
    let p = r.params();
    if r.id() == SHORT && r.sub() == 0x41 {
        return Some(Notification::Connection {
            devnum: r.devnum(),
            link_up: p[0] & 0x40 == 0,
            protocol: r.addr(),
            kind: p[0] & 0x0F,
            wpid: u16::from_le_bytes([p[1], p[2]]),
        });
    }
    let idx = indexes(r.devnum());
    if idx.reprog == Some(r.sub()) && r.addr() == 0x20 {
        let keys = p
            .as_chunks::<3>()
            .0
            .iter()
            .map(|c| (u16::from_be_bytes([c[0], c[1]]), c[2]))
            .filter(|&(cid, _)| cid != 0)
            .collect();
        return Some(Notification::Analytics {
            devnum: r.devnum(),
            keys,
        });
    }
    if idx.change_host == Some(r.sub()) && r.addr() == 0x00 {
        return Some(Notification::HostChange {
            devnum: r.devnum(),
            from: p[0],
            to: p[1],
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rep(bytes: &[u8]) -> Report {
        Report::parse(bytes).unwrap()
    }

    fn idx(dev: u8) -> EventIndexes {
        match dev {
            2 => EventIndexes {
                reprog: Some(8),
                change_host: Some(9),
            },
            1 => EventIndexes {
                reprog: Some(0x0B),
                change_host: Some(10),
            },
            _ => EventIndexes::default(),
        }
    }

    #[test]
    fn connection_up_down() {
        // From docs/poc-linux-observe.log.
        let down = decode(&rep(&[0x10, 0x02, 0x41, 0x10, 0x41, 0x66, 0xB3]), idx);
        assert_eq!(
            down,
            Some(Notification::Connection {
                devnum: 2,
                link_up: false,
                protocol: 0x10,
                kind: 1,
                wpid: 0xB366
            })
        );
        let up = decode(&rep(&[0x10, 0x01, 0x41, 0x10, 0x02, 0x34, 0xB0]), idx);
        assert_eq!(
            up,
            Some(Notification::Connection {
                devnum: 1,
                link_up: true,
                protocol: 0x10,
                kind: 2,
                wpid: 0xB034
            })
        );
    }

    #[test]
    fn analytics_event_vs_reply_trap() {
        let ev = rep(&[
            0x11, 0x02, 0x08, 0x20, 0x00, 0xD1, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ]);
        assert_eq!(
            decode(&ev, idx),
            Some(Notification::Analytics {
                devnum: 2,
                keys: vec![(0x00D1, 1)]
            })
        );
        // Release: cid present with state 0.
        let rel = rep(&[0x11, 0x02, 0x08, 0x20, 0x00, 0xD1, 0x00]);
        assert_eq!(
            decode(&rel, idx),
            Some(Notification::Analytics {
                devnum: 2,
                keys: vec![(0x00D1, 0)]
            })
        );
        // getCidReporting replies (ours swid 0xC, Solaar's 0xB) look the same apart from addr.
        assert_eq!(
            decode(
                &rep(&[0x11, 0x02, 0x08, 0x2C, 0x00, 0xD1, 0, 0, 0, 0x01]),
                idx
            ),
            None
        );
        assert_eq!(
            decode(
                &rep(&[0x11, 0x02, 0x08, 0x2B, 0x00, 0xD1, 0, 0, 0, 0x01]),
                idx
            ),
            None
        );
        // Same bytes on a device whose 1B04 sits elsewhere: not an analytics event.
        assert_eq!(decode(&ev, |_| EventIndexes::default()), None);
    }

    #[test]
    fn host_change_event() {
        // docs/poc-linux-follow.log: ch3 -> ch1 press.
        let ev = rep(&[0x11, 0x02, 0x09, 0x00, 0x02, 0x00]);
        assert_eq!(
            decode(&ev, idx),
            Some(Notification::HostChange {
                devnum: 2,
                from: 2,
                to: 0
            })
        );
        // Direct (Bluetooth) device: devnum 0xFF.
        let bt = rep(&[0x11, 0xFF, 0x09, 0x00, 0x00, 0x01]);
        let bt_idx = |d| {
            if d == 0xFF {
                EventIndexes {
                    reprog: Some(8),
                    change_host: Some(9),
                }
            } else {
                EventIndexes::default()
            }
        };
        assert_eq!(
            decode(&bt, bt_idx),
            Some(Notification::HostChange {
                devnum: 0xFF,
                from: 0,
                to: 1
            })
        );
        // Mouse ack of our setCurrentHost (fn1) is not an event.
        assert_eq!(decode(&rep(&[0x11, 0x01, 0x0A, 0x1C]), idx), None);
    }
}
