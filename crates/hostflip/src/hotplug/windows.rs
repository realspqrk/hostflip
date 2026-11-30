//! `CM_Register_Notification` for arrivals/removals of HID device interfaces.
//! Callbacks run on the system thread pool; `CM_Unregister_Notification` waits for
//! callbacks in flight, so it is only called from `Drop`, never from a callback.

use std::ffi::c_void;
use std::io;

use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_NOTIFY_ACTION, CM_NOTIFY_ACTION_DEVICEINTERFACEARRIVAL,
    CM_NOTIFY_ACTION_DEVICEINTERFACEREMOVAL, CM_NOTIFY_EVENT_DATA, CM_NOTIFY_FILTER,
    CM_NOTIFY_FILTER_0_0, CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE, CM_Register_Notification,
    CM_Unregister_Notification, CR_SUCCESS, HCMNOTIFICATION,
};
use windows_sys::Win32::Devices::HumanInterfaceDevice::GUID_DEVINTERFACE_HID;

use super::Notify;

pub struct Watcher {
    handle: HCMNOTIFICATION,
    ctx: *mut Notify,
}

pub fn start(notify: Notify) -> io::Result<Watcher> {
    let ctx = Box::into_raw(Box::new(notify));
    let mut filter = CM_NOTIFY_FILTER {
        cbSize: std::mem::size_of::<CM_NOTIFY_FILTER>() as u32,
        FilterType: CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE,
        ..Default::default()
    };
    filter.u.DeviceInterface = CM_NOTIFY_FILTER_0_0 {
        ClassGuid: GUID_DEVINTERFACE_HID,
    };
    let mut handle: HCMNOTIFICATION = std::ptr::null_mut();
    // SAFETY: `filter` and `handle` are valid for the call; `ctx` stays alive until
    // `Drop` has unregistered (which waits for running callbacks).
    let cr = unsafe {
        CM_Register_Notification(&filter, ctx as *const c_void, Some(callback), &mut handle)
    };
    if cr != CR_SUCCESS {
        // SAFETY: registration failed, so no callback can hold `ctx`.
        drop(unsafe { Box::from_raw(ctx) });
        return Err(io::Error::other(format!(
            "CM_Register_Notification failed (CONFIGRET {cr})"
        )));
    }
    Ok(Watcher { handle, ctx })
}

unsafe extern "system" fn callback(
    _h: HCMNOTIFICATION,
    context: *const c_void,
    action: CM_NOTIFY_ACTION,
    _data: *const CM_NOTIFY_EVENT_DATA,
    _size: u32,
) -> u32 {
    if action == CM_NOTIFY_ACTION_DEVICEINTERFACEARRIVAL
        || action == CM_NOTIFY_ACTION_DEVICEINTERFACEREMOVAL
    {
        // SAFETY: `context` is the `Box<Notify>` from `start`, freed only after
        // unregistering, which waits for callbacks in flight.
        let notify = unsafe { &*(context as *const Notify) };
        notify();
    }
    0 // ERROR_SUCCESS
}

impl Drop for Watcher {
    fn drop(&mut self) {
        // SAFETY: `handle` came from a successful registration; after it returns no
        // callback runs, so freeing `ctx` is sound.
        unsafe {
            CM_Unregister_Notification(self.handle);
            drop(Box::from_raw(self.ctx));
        }
    }
}
