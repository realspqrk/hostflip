//! udev monitor over a raw `NETLINK_KOBJECT_UEVENT` socket (no libudev).

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use super::Notify;

/// Multicast group of udevd's re-broadcast (1 = raw kernel events, before rules).
const UDEV_GROUP: u32 = 2;
const POLL_MS: i32 = 500;

pub struct Watcher {
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

pub fn start(notify: Notify) -> io::Result<Watcher> {
    // SAFETY: plain syscall with constant arguments; the result is checked and the
    // descriptor is owned by `OwnedFd` right away.
    let fd = unsafe {
        libc::socket(
            libc::AF_NETLINK,
            libc::SOCK_RAW | libc::SOCK_CLOEXEC,
            libc::NETLINK_KOBJECT_UEVENT,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fd` is a fresh, valid descriptor nobody else owns.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: sockaddr_nl is plain old data; all-zero is a valid value.
    let mut addr: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    addr.nl_family = libc::AF_NETLINK as libc::sa_family_t;
    addr.nl_groups = UDEV_GROUP;
    // SAFETY: `addr` is a valid sockaddr_nl for the duration of the call and the
    // length matches its type.
    let r = unsafe {
        libc::bind(
            fd.as_raw_fd(),
            (&raw const addr).cast::<libc::sockaddr>(),
            std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
        )
    };
    if r < 0 {
        return Err(io::Error::last_os_error());
    }
    let stop = Arc::new(AtomicBool::new(false));
    let s = stop.clone();
    let join = std::thread::Builder::new()
        .name("hotplug".into())
        .spawn(move || watch(fd, notify, s))?;
    Ok(Watcher {
        stop,
        join: Some(join),
    })
}

fn watch(fd: OwnedFd, notify: Notify, stop: Arc<AtomicBool>) {
    let mut buf = vec![0u8; 16 * 1024];
    while !stop.load(Ordering::Relaxed) {
        let mut pfd = libc::pollfd {
            fd: fd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid pollfd, count 1.
        let r = unsafe { libc::poll(&raw mut pfd, 1, POLL_MS) };
        if r <= 0 {
            continue;
        }
        // SAFETY: `buf` is valid for `buf.len()` bytes; MSG_DONTWAIT never blocks.
        let n = unsafe {
            libc::recv(
                fd.as_raw_fd(),
                buf.as_mut_ptr().cast(),
                buf.len(),
                libc::MSG_DONTWAIT,
            )
        };
        if n > 0 && is_hidraw(&buf[..n as usize]) {
            notify();
        }
    }
}

/// udev netlink message: `libudev\0` + header (magic 0xfeedcafe big-endian, then
/// native-endian header_size, properties_off, properties_len, ...) + NUL-separated
/// `KEY=value` properties.
fn is_hidraw(msg: &[u8]) -> bool {
    if msg.len() < 24 || !msg.starts_with(b"libudev\0") || msg[8..12] != [0xfe, 0xed, 0xca, 0xfe] {
        return false;
    }
    let word = |o: usize| u32::from_ne_bytes([msg[o], msg[o + 1], msg[o + 2], msg[o + 3]]) as usize;
    let (off, len) = (word(16), word(20));
    let Some(props) = msg.get(off..off.saturating_add(len)) else {
        return false;
    };
    props.split(|b| *b == 0).any(|kv| kv == b"SUBSYSTEM=hidraw")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(props: &[&str]) -> Vec<u8> {
        let mut p = vec![];
        for kv in props {
            p.extend_from_slice(kv.as_bytes());
            p.push(0);
        }
        let mut m = b"libudev\0".to_vec();
        m.extend_from_slice(&[0xfe, 0xed, 0xca, 0xfe]);
        m.extend_from_slice(&40u32.to_ne_bytes()); // header_size
        m.extend_from_slice(&40u32.to_ne_bytes()); // properties_off
        m.extend_from_slice(&(p.len() as u32).to_ne_bytes());
        m.resize(40, 0);
        m.extend(p);
        m
    }

    #[test]
    fn recognises_hidraw_events_only() {
        assert!(is_hidraw(&msg(&[
            "ACTION=add",
            "DEVPATH=/devices/x/hidraw/hidraw3",
            "SUBSYSTEM=hidraw"
        ])));
        assert!(!is_hidraw(&msg(&["ACTION=add", "SUBSYSTEM=usb"])));
        assert!(!is_hidraw(b"add@/devices/x\0SUBSYSTEM=hidraw\0"));
        let mut m = msg(&["SUBSYSTEM=hidraw"]);
        m[20] = 0xff; // properties_len beyond the message
        assert!(!is_hidraw(&m));
    }
}
