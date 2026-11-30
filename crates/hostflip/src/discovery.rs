//! Blocking HID++ jobs over one [`Session`]: receiver setup, device inventory and
//! analytics arming. The agent runs them on per-slot worker threads (so a sleeping
//! device only ever blocks its own slot); `hostflip status` runs the inventory
//! directly. Inventory is read-only.

use std::sync::Mutex;
use std::time::Duration;

use hidpp::features::{self as f, HostInfo};
use hidpp::receiver::{NOTIFY_SOFTWARE_PRESENT, NOTIFY_WIRELESS};
use hidpp::{Error, Session, Transport};

use crate::engine::{ChangeHost, DeviceInfo, Discovery, Inventory, LinkKind, Paired};

const PING_TIMEOUT: Duration = Duration::from_millis(1500);

/// Serializes receiver register requests (devnum 0xFF) of one link across its
/// workers: HID++ 1.0 error replies (`10 ff 8f 83 b5 08 00`) do not echo the
/// register selector, so two concurrent pairing reads could take each other's error.
/// The lock alone does not cover replies still in flight to the previous holder; the
/// agent's worker transport also drops reports read before its own request.
pub type RegisterLock = Mutex<()>;

fn locked(l: &RegisterLock) -> std::sync::MutexGuard<'_, ()> {
    l.lock().unwrap_or_else(|e| e.into_inner())
}

/// Enable the receiver's link notifications (register 0x00, wireless + software
/// present; existing bits kept, written only when missing) and ask it to announce
/// every paired device (register 0x02), so `0x41` works without Solaar.
pub fn setup_receiver<T: Transport>(
    s: &mut Session<T>,
    lock: &RegisterLock,
) -> Result<String, Error> {
    let _g = locked(lock);
    s.clear_pending();
    let cur = s.notification_flags()?;
    let want = cur | NOTIFY_WIRELESS | NOTIFY_SOFTWARE_PRESENT;
    let flags = if want != cur {
        s.set_notification_flags(want)?;
        format!("notification flags 0x{cur:06X} -> 0x{want:06X}")
    } else {
        format!("notification flags 0x{cur:06X} already set")
    };
    s.request_arrivals()?;
    Ok(format!("{flags}; arrivals requested"))
}

/// Read one slot's inventory. Stops at the first timeout (a device that falls asleep
/// mid-way is retried on its next sign of life); other errors are kept as notes.
/// `known_cids`: Easy-Switch CIDs already cached for this device (skips the key list).
pub fn inventory<T: Transport>(
    s: &mut Session<T>,
    kind: LinkKind,
    devnum: u8,
    known_cids: Option<&[u16]>,
    lock: &RegisterLock,
) -> Inventory {
    let mut paired = None;
    if kind == LinkKind::Bolt {
        let g = locked(lock);
        s.clear_pending();
        let pairing = s.bolt_pairing(devnum);
        let codename = pairing
            .is_ok()
            .then(|| s.bolt_codename(devnum).unwrap_or_default());
        drop(g);
        match pairing {
            Ok(pairing) => {
                paired = Some(Paired {
                    pairing,
                    codename: codename.unwrap_or_default(),
                });
            }
            Err(Error::Hidpp10(_)) => {
                return Inventory {
                    paired: None,
                    state: Discovery::Empty,
                };
            }
            Err(e) => {
                return Inventory {
                    paired: None,
                    state: Discovery::Unreachable(format!("pairing info: {e}")),
                };
            }
        }
    }
    let state = match read_device(s, devnum, known_cids) {
        Ok(info) => Discovery::Online(info),
        // Receiver: paired, link not established.
        Err(Error::Hidpp10(0x04)) => Discovery::Offline,
        // Unifying (no pairing read): any other receiver error = empty slot.
        Err(Error::Hidpp10(_)) if kind == LinkKind::Unifying => Discovery::Empty,
        Err(Error::Hidpp10(_)) => Discovery::Offline,
        Err(e) => Discovery::Unreachable(e.to_string()),
    };
    Inventory { paired, state }
}

/// Fatal for the inventory: no answer at all, or the link died.
fn fatal(e: &Error) -> bool {
    matches!(e, Error::Timeout | Error::Transport(_))
}

fn read_device<T: Transport>(
    s: &mut Session<T>,
    devnum: u8,
    known_cids: Option<&[u16]>,
) -> Result<DeviceInfo, Error> {
    let protocol = s.protocol_version(devnum, PING_TIMEOUT)?;
    let mut d = DeviceInfo {
        protocol,
        ..Default::default()
    };
    if protocol.0 < 2 {
        d.notes.push("HID++ 1.0 device".into());
        return Ok(d);
    }
    // Keep fatal errors fatal, turn the rest into notes.
    macro_rules! soft {
        ($what:expr, $call:expr) => {
            match $call {
                Ok(v) => Some(v),
                Err(e) if fatal(&e) => return Err(e),
                Err(e) => {
                    d.notes.push(format!("{}: {e}", $what));
                    None
                }
            }
        };
    }
    let name_idx = soft!("DEVICE_NAME", s.feature_index(devnum, f::DEVICE_NAME)).flatten();
    let fw_idx = soft!(
        "DEVICE_FW_VERSION",
        s.feature_index(devnum, f::DEVICE_FW_VERSION)
    )
    .flatten();
    let ch = soft!("CHANGE_HOST", s.feature(devnum, f::CHANGE_HOST)).flatten();
    let hosts_idx = soft!("HOSTS_INFO", s.feature_index(devnum, f::HOSTS_INFO)).flatten();
    d.reprog = soft!(
        "REPROG_CONTROLS_V4",
        s.feature_index(devnum, f::REPROG_CONTROLS_V4)
    )
    .flatten();
    if let Some(i) = name_idx {
        d.name = soft!("name", s.device_name(devnum, i)).unwrap_or_default();
        d.kind = soft!("type", s.device_kind(devnum, i));
    }
    if let Some(i) = fw_idx {
        d.unit_id = soft!("unit id", s.unit_id(devnum, i));
        d.firmware = soft!("firmware", s.firmware_version(devnum, i));
    }
    if let Some(ch) = ch {
        if let Some(HostInfo { num_hosts, current }) =
            soft!("getHostInfo", s.host_info(devnum, ch.index))
        {
            d.num_hosts = Some(num_hosts);
            d.current_host = Some(current);
        }
        let caps = if ch.version >= 2 {
            soft!(
                "getCapabilities",
                s.change_host_capabilities(devnum, ch.index)
            )
        } else {
            None
        };
        d.change_host = Some(ChangeHost {
            index: ch.index,
            version: ch.version,
            caps,
        });
    }
    if let Some(i) = hosts_idx
        && let Some(names) = soft!("host names", s.host_names(devnum, i))
    {
        d.host_names = names.into_iter().map(|(h, _, n)| (h, n)).collect();
    }
    // Easy-Switch keys matter for keyboards only (role and analytics arming).
    if let Some(i) = d.reprog
        && matches!(d.kind, None | Some(0))
    {
        d.host_switch_cids = match known_cids {
            Some(c) => c.to_vec(),
            None => {
                let n = soft!("getCount", s.cid_count(devnum, i)).unwrap_or(0);
                let mut cids = vec![];
                for k in 0..n {
                    if let Some(c) = soft!("getCidInfo", s.cid_info(devnum, i, k))
                        && f::host_switch_channel(c.cid).is_some()
                    {
                        cids.push(c.cid);
                    }
                }
                cids
            }
        };
    }
    Ok(d)
}

/// Arm analytics on the Easy-Switch CIDs (volatile) and read each flag back once.
pub fn arm<T: Transport>(
    s: &mut Session<T>,
    devnum: u8,
    index: u8,
    cids: &[u16],
) -> Result<(), String> {
    for &cid in cids {
        s.set_analytics(devnum, index, cid, true)
            .map_err(|e| format!("setCidReporting 0x{cid:04X}: {e}"))?;
        let p = s
            .get_cid_reporting(devnum, index, cid)
            .map_err(|e| format!("getCidReporting 0x{cid:04X}: {e}"))?;
        if p[5] & 0x01 == 0 {
            return Err(format!(
                "cid 0x{cid:04X} read back 0x{:02X}: analytics not accepted",
                p[5]
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::time::Instant;

    use super::*;

    /// Device simulator: answers by (devnum, feature index, function).
    struct Fake {
        inbox: VecDeque<Vec<u8>>,
        written: Vec<Vec<u8>>,
    }

    fn long(b: &[u8]) -> Vec<u8> {
        let mut v = b.to_vec();
        v.resize(20, 0);
        v
    }

    impl Transport for Fake {
        fn write(&mut self, r: &[u8]) -> Result<(), Error> {
            self.written.push(r.to_vec());
            let (dev, sub, addr) = (r[1], r[2], r[3]);
            let reply = |p: &[u8]| {
                let mut v = vec![0x11, dev, sub, addr];
                v.extend_from_slice(p);
                long(&v)
            };
            let feature = u16::from_be_bytes([r[4], r[5]]);
            let out = match (dev, sub, addr >> 4) {
                // Bolt pairing register 0x2B5: slot 1 = mouse, slot 2 = keyboard, rest empty.
                (0xFF, 0x83, _) => match r[4] {
                    0x51 => long(&[
                        0x11, 0xFF, 0x83, 0xB5, 0x51, 0x02, 0x34, 0xB0, 0xCF, 0x92, 0x19, 0x1C,
                    ]),
                    0x52 => long(&[
                        0x11, 0xFF, 0x83, 0xB5, 0x52, 0x01, 0x66, 0xB3, 0x91, 0xAC, 0x36, 0x4B,
                    ]),
                    0x61 | 0x62 => long(&[0x11, 0xFF, 0x83, 0xB5, r[4], 0x01, 0x02, b'M', b'X']),
                    _ => vec![0x10, 0xFF, 0x8F, 0x83, 0xB5, 0x08, 0x00],
                },
                // Slot 2 (keyboard) is on another host.
                (2, _, _) => vec![0x10, 0x02, 0x8F, sub, addr, 0x04, 0x00],
                (1, 0x00, 1) => reply(&[4, 5, 0x5A]),
                (1, 0x00, 0) => reply(match feature {
                    0x0005 => &[3, 0, 0],
                    0x0003 => &[2, 0, 0],
                    0x1814 => &[10, 0, 1],
                    0x1B04 => &[11, 0, 5],
                    _ => &[0, 0, 0],
                }),
                (1, 3, 0) => reply(&[4]),
                (1, 3, 1) => reply(b"MX M"),
                (1, 3, 2) => reply(&[3]),
                (1, 2, 0) => reply(&[1, 0x12, 0x34, 0x56, 0x78]),
                (1, 2, 1) => reply(&[0, b'M', b'P', b'M', 0x25, 0x01, 0x00, 0x21]),
                (1, 10, 0) => reply(&[3, 2]),
                _ => vec![],
            };
            if !out.is_empty() {
                self.inbox.push_back(out);
            }
            Ok(())
        }
        fn read(&mut self, _t: Duration) -> Result<Option<(Instant, Vec<u8>)>, Error> {
            Ok(self.inbox.pop_front().map(|r| (Instant::now(), r)))
        }
    }

    #[test]
    fn bolt_inventory() {
        let mut s = Session::new(
            Fake {
                inbox: VecDeque::new(),
                written: vec![],
            },
            0x0C,
        );
        let lock = RegisterLock::default();
        let inv = inventory(&mut s, LinkKind::Bolt, 1, None, &lock);
        let Discovery::Online(d) = inv.state else {
            panic!("{inv:?}")
        };
        assert_eq!(inv.paired.unwrap().pairing.serial, 0xCF92_191C);
        assert_eq!(
            (d.name.as_str(), d.kind, d.unit_id),
            ("MX M", Some(3), Some(0x1234_5678))
        );
        assert_eq!(d.firmware.as_deref(), Some("MPM25.01_B0021"));
        assert_eq!(
            d.change_host,
            Some(ChangeHost {
                index: 10,
                version: 1,
                caps: None
            })
        );
        assert_eq!((d.num_hosts, d.current_host), (Some(3), Some(2)));
        assert!(d.host_switch_cids.is_empty(), "mouse: key list not read");
        assert_eq!(d.role(Some(2)), crate::engine::Role::Follower);
        assert_eq!(
            d.role(None),
            crate::engine::Role::Follower,
            "type 3 = mouse"
        );
        // Read-only: no register write and no setter function went out.
        assert!(
            s.transport()
                .written
                .iter()
                .all(|w| w[2] != 0x80 && w[2] != 0x82)
        );

        assert_eq!(
            inventory(&mut s, LinkKind::Bolt, 2, None, &lock).state,
            Discovery::Offline
        );
        assert_eq!(
            inventory(&mut s, LinkKind::Bolt, 3, None, &lock).state,
            Discovery::Empty
        );
    }
}
