//! IOHIDManager matching/removal callbacks for vendor 0x046D on a run loop of its
//! own thread. The manager is never opened, so it needs no Input Monitoring grant.
//! Hand-written FFI for the dozen IOKit/CoreFoundation calls used (hidapi already
//! links both frameworks).

use std::ffi::{c_char, c_void};
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use super::Notify;

type CFTypeRef = *const c_void;
type CFAllocatorRef = *const c_void;
type CFStringRef = *const c_void;
type CFNumberRef = *const c_void;
type CFMutableDictionaryRef = *mut c_void;
type CFRunLoopRef = *mut c_void;
type CFIndex = isize;
type IOHIDManagerRef = *mut c_void;
type IOHIDDeviceRef = *mut c_void;
type IOReturn = i32;
type IOHIDDeviceCallback =
    Option<unsafe extern "C" fn(*mut c_void, IOReturn, *mut c_void, IOHIDDeviceRef)>;

#[repr(C)]
struct CFDictionaryKeyCallBacks {
    version: CFIndex,
    retain: *const c_void,
    release: *const c_void,
    copy_description: *const c_void,
    equal: *const c_void,
    hash: *const c_void,
}

#[repr(C)]
struct CFDictionaryValueCallBacks {
    version: CFIndex,
    retain: *const c_void,
    release: *const c_void,
    copy_description: *const c_void,
    equal: *const c_void,
}

const K_CF_NUMBER_SINT32_TYPE: CFIndex = 3;
const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const LOGITECH: i32 = 0x046D;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFAllocatorDefault: CFAllocatorRef;
    static kCFRunLoopDefaultMode: CFStringRef;
    static kCFTypeDictionaryKeyCallBacks: CFDictionaryKeyCallBacks;
    static kCFTypeDictionaryValueCallBacks: CFDictionaryValueCallBacks;
    fn CFDictionaryCreateMutable(
        alloc: CFAllocatorRef,
        capacity: CFIndex,
        keys: *const CFDictionaryKeyCallBacks,
        values: *const CFDictionaryValueCallBacks,
    ) -> CFMutableDictionaryRef;
    fn CFDictionarySetValue(dict: CFMutableDictionaryRef, key: *const c_void, value: *const c_void);
    fn CFNumberCreate(alloc: CFAllocatorRef, kind: CFIndex, value: *const c_void) -> CFNumberRef;
    fn CFStringCreateWithCString(alloc: CFAllocatorRef, s: *const c_char, enc: u32) -> CFStringRef;
    fn CFRelease(cf: CFTypeRef);
    fn CFRunLoopGetCurrent() -> CFRunLoopRef;
    fn CFRunLoopRunInMode(mode: CFStringRef, seconds: f64, return_after_source: u8) -> i32;
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOHIDManagerCreate(alloc: CFAllocatorRef, options: u32) -> IOHIDManagerRef;
    fn IOHIDManagerSetDeviceMatching(mgr: IOHIDManagerRef, matching: CFMutableDictionaryRef);
    fn IOHIDManagerRegisterDeviceMatchingCallback(
        mgr: IOHIDManagerRef,
        cb: IOHIDDeviceCallback,
        ctx: *mut c_void,
    );
    fn IOHIDManagerRegisterDeviceRemovalCallback(
        mgr: IOHIDManagerRef,
        cb: IOHIDDeviceCallback,
        ctx: *mut c_void,
    );
    fn IOHIDManagerScheduleWithRunLoop(mgr: IOHIDManagerRef, rl: CFRunLoopRef, mode: CFStringRef);
    fn IOHIDManagerUnscheduleFromRunLoop(mgr: IOHIDManagerRef, rl: CFRunLoopRef, mode: CFStringRef);
}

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
    let stop = Arc::new(AtomicBool::new(false));
    let s = stop.clone();
    let join = std::thread::Builder::new()
        .name("hotplug".into())
        .spawn(move || run(notify, s))?;
    Ok(Watcher {
        stop,
        join: Some(join),
    })
}

unsafe extern "C" fn callback(ctx: *mut c_void, _r: IOReturn, _s: *mut c_void, _d: IOHIDDeviceRef) {
    // SAFETY: `ctx` points at the `Notify` owned by `run`'s frame, which outlives
    // the run loop that delivers this callback.
    let notify = unsafe { &*(ctx as *const Notify) };
    notify();
}

fn run(notify: Notify, stop: Arc<AtomicBool>) {
    let ctx = (&raw const notify) as *mut c_void;
    // SAFETY: standard CoreFoundation/IOKit ownership: every object created here is
    // released here; the manager is unscheduled before `notify` (the callback
    // context) goes out of scope. All calls happen on this thread.
    unsafe {
        let mgr = IOHIDManagerCreate(kCFAllocatorDefault, 0);
        if mgr.is_null() {
            return;
        }
        let dict = CFDictionaryCreateMutable(
            kCFAllocatorDefault,
            0,
            &raw const kCFTypeDictionaryKeyCallBacks,
            &raw const kCFTypeDictionaryValueCallBacks,
        );
        let key = CFStringCreateWithCString(
            kCFAllocatorDefault,
            c"VendorID".as_ptr(),
            K_CF_STRING_ENCODING_UTF8,
        );
        let vid = LOGITECH;
        let num = CFNumberCreate(
            kCFAllocatorDefault,
            K_CF_NUMBER_SINT32_TYPE,
            (&raw const vid).cast(),
        );
        CFDictionarySetValue(dict, key, num);
        CFRelease(key);
        CFRelease(num);
        IOHIDManagerSetDeviceMatching(mgr, dict);
        CFRelease(dict as CFTypeRef);
        IOHIDManagerRegisterDeviceMatchingCallback(mgr, Some(callback), ctx);
        IOHIDManagerRegisterDeviceRemovalCallback(mgr, Some(callback), ctx);
        let rl = CFRunLoopGetCurrent();
        IOHIDManagerScheduleWithRunLoop(mgr, rl, kCFRunLoopDefaultMode);
        while !stop.load(Ordering::Relaxed) {
            CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.5, 0);
        }
        IOHIDManagerUnscheduleFromRunLoop(mgr, rl, kCFRunLoopDefaultMode);
        IOHIDManagerRegisterDeviceMatchingCallback(mgr, None, std::ptr::null_mut());
        IOHIDManagerRegisterDeviceRemovalCallback(mgr, None, std::ptr::null_mut());
        CFRelease(mgr as CFTypeRef);
    }
}
