//! macOS App Nap: a background (LSUIElement) app gets its timers coalesced and
//! deferred until the user touches the Mac. The engine's settle timer then fired
//! late, so a keyboard that linked up stayed unidentified and its switches were
//! missed. An activity assertion for the process lifetime keeps timers on time;
//! idle system sleep stays allowed. No-op elsewhere.

#[cfg(target_os = "macos")]
pub fn disable() -> String {
    use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};

    let reason = NSString::from_str("Follow Easy-Switch host changes");
    let token = NSProcessInfo::processInfo().beginActivityWithOptions_reason(
        NSActivityOptions::UserInitiatedAllowingIdleSystemSleep
            | NSActivityOptions::LatencyCritical,
        &reason,
    );
    // Held until exit: ending the activity would let App Nap back in.
    std::mem::forget(token);
    "App Nap off (activity: user initiated, latency critical)".into()
}

#[cfg(not(target_os = "macos"))]
pub fn disable() -> String {
    String::new()
}
