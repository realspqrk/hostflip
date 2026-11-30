//! macOS Input Monitoring (TCC `ListenEvent`). Opening a Bluetooth keyboard/mouse
//! IOHIDDevice fails with 0xE00002E2 until the responsible app is granted it.

#[cfg(target_os = "macos")]
mod imp {
    const LISTEN_EVENT: u32 = 1; // kIOHIDRequestTypeListenEvent

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOHIDCheckAccess(request: u32) -> u32; // 0 granted, 1 denied, 2 unknown
        fn IOHIDRequestAccess(request: u32) -> bool;
    }

    /// Returns a status line; asks the system (prompt) when access was never decided.
    pub fn ensure_input_monitoring() -> String {
        // SAFETY: plain IOKit C calls without pointers.
        let before = unsafe { IOHIDCheckAccess(LISTEN_EVENT) };
        let label = |v: u32| match v {
            0 => "granted",
            1 => "denied",
            _ => "unknown",
        };
        if before == 0 {
            return "input monitoring: granted".into();
        }
        let asked = unsafe { IOHIDRequestAccess(LISTEN_EVENT) };
        let after = unsafe { IOHIDCheckAccess(LISTEN_EVENT) };
        format!(
            "input monitoring: {} -> requested (returned {asked}) -> {}",
            label(before),
            label(after)
        )
    }
}

#[cfg(target_os = "macos")]
pub use imp::ensure_input_monitoring;

#[cfg(not(target_os = "macos"))]
pub fn ensure_input_monitoring() -> String {
    String::new()
}
