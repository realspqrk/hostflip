//! OS device add/remove notifications. They carry no data the driver uses: any
//! notification means "rescan via hidapi and diff the links". No keyboard polling;
//! the driver adds a 60 s enumeration-only reconcile in case one is missed.
//!
//! - Linux: udev netlink (group 2, after rules ran, so the `uaccess` ACL is in place),
//!   subsystem `hidraw`.
//! - Windows: `CM_Register_Notification` on the HID device interface class.
//! - macOS: IOHIDManager matching/removal callbacks for vendor 0x046D on a run loop
//!   of its own thread; the manager is never opened (no Input Monitoring prompt).

use std::sync::Arc;

/// Called from the watcher's thread (or the OS thread pool); must not block.
pub type Notify = Arc<dyn Fn() + Send + Sync>;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as imp;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as imp;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as imp;

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
mod imp {
    pub struct Watcher;
    pub fn start(_: super::Notify) -> std::io::Result<Watcher> {
        Err(std::io::Error::other("no hotplug source on this OS"))
    }
}

/// Stops watching when dropped.
pub struct Hotplug {
    _w: imp::Watcher,
}

pub fn start(notify: Notify) -> std::io::Result<Hotplug> {
    Ok(Hotplug {
        _w: imp::start(notify)?,
    })
}
