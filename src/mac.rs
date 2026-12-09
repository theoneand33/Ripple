//! macOS pieces Rune doesn't provide: an Island window AppKit never pushes below the menu bar
//! (Notch Mode puts it in the notch, over the menu bar), screen-capture sharing, the frontmost
//! app, file drags and download progress.

use std::ffi::{CString, c_void};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use objc2::encode::{Encode, Encoding};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Imp, Sel};
use objc2::{class, msg_send, sel};

#[repr(C)]
#[derive(Clone, Copy)]
struct Point { x: f64, y: f64 }
#[repr(C)]
#[derive(Clone, Copy)]
struct Size { width: f64, height: f64 }
#[repr(C)]
#[derive(Clone, Copy)]
struct Rect { origin: Point, size: Size }

// SAFETY: these match CoreGraphics' CGPoint, CGSize and CGRect on 64-bit macOS.
unsafe impl Encode for Point { const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]); }
unsafe impl Encode for Size { const ENCODING: Encoding = Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]); }
unsafe impl Encode for Rect { const ENCODING: Encoding = Encoding::Struct("CGRect", &[Point::ENCODING, Size::ENCODING]); }

fn ns_string(s: &str) -> *mut AnyObject {
    let s = CString::new(s).unwrap_or_default();
    // SAFETY: a NUL-terminated UTF-8 string; NSString copies it.
    unsafe { msg_send![class!(NSString), stringWithUTF8String: s.as_ptr()] }
}

// --- No frame constraint for the Island ---

/// The Island's current NSWindow (retained); AppKit's frame constraint is skipped for it alone.
static ISLAND_WINDOW: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL: OnceLock<usize> = OnceLock::new();

unsafe extern "C-unwind" fn constrain(this: *mut AnyObject, sel: Sel, frame: Rect, screen: *mut AnyObject) -> Rect {
    if ISLAND_WINDOW.load(Ordering::Acquire) == this as usize { return frame }
    let original: unsafe extern "C-unwind" fn(*mut AnyObject, Sel, Rect, *mut AnyObject) -> Rect =
        // SAFETY: ORIGINAL holds the replaced implementation of this same method.
        unsafe { std::mem::transmute(*ORIGINAL.get().unwrap_or(&0)) };
    // SAFETY: forwards the call unchanged.
    unsafe { original(this, sel, frame, screen) }
}

/// Lets the Island's window sit exactly where it's placed, over the menu bar in Notch Mode, as
/// the Electron app's native helper did. Call it on the main thread with the window's NSView.
pub fn unconstrain(ns_view: *mut c_void) {
    if ns_view.is_null() { return }
    // SAFETY: a live NSView on the main thread; the method swap keeps the original for every
    // other window of the class.
    unsafe {
        let window: *mut AnyObject = msg_send![ns_view.cast::<AnyObject>(), window];
        if window.is_null() { return }
        let Some(method) = (*window).class().instance_method(sel!(constrainFrameRect:toScreen:)) else { return };
        // A recreated window replaces the old one; the old one is released, the new one retained
        // so its address can't be reused by another object while it's remembered.
        let _: *mut AnyObject = msg_send![window, retain];
        let old = ISLAND_WINDOW.swap(window as usize, Ordering::AcqRel);
        if old != 0 && old != window as usize { let _: () = msg_send![old as *mut AnyObject, release]; }
        // Swap the method once; the original is stored first, so a racing call never misses it.
        if ORIGINAL.get().is_some() { return }
        let _ = ORIGINAL.set(method.implementation() as usize);
        let replacement: Imp = std::mem::transmute(constrain as unsafe extern "C-unwind" fn(*mut AnyObject, Sel, Rect, *mut AnyObject) -> Rect);
        method.set_implementation(replacement);
    }
}

/// NSWindowSharingReadOnly, or NSWindowSharingNone to keep the window out of captures. Call it
/// on the main thread with the window's NSView.
pub fn set_sharing(ns_view: *mut c_void, shared: bool) {
    if ns_view.is_null() { return }
    // SAFETY: a live NSView on the main thread.
    unsafe {
        let window: *mut AnyObject = msg_send![ns_view.cast::<AnyObject>(), window];
        if window.is_null() { return }
        let _: () = msg_send![window, setSharingType: usize::from(shared)];
    }
}

// --- Desktop drags ---

/// `system::watch_drags`: a drag writes the drag pasteboard as it starts, with a mouse button down.
pub fn watch_drags(on: impl Fn(bool)) {
    // SAFETY: NSPasteboard and NSEvent's class queries are safe off the main thread; a nil board ends the watch.
    let board: Option<Retained<AnyObject>> = objc2::rc::autoreleasepool(|_| unsafe {
        msg_send![class!(NSPasteboard), pasteboardWithName: ns_string("Apple CFPasteboard drag")]
    });
    let Some(board) = board else { return };
    // SAFETY: as above.
    let read = || unsafe {
        let count: isize = msg_send![&*board, changeCount];
        let buttons: usize = msg_send![class!(NSEvent), pressedMouseButtons];
        (count, buttons != 0)
    };
    // SAFETY: as above; the types array is autoreleased, so it's read inside a pool.
    let has_files = || objc2::rc::autoreleasepool(|_| unsafe {
        let types: *mut AnyObject = msg_send![&*board, types];
        !types.is_null() && { let on: objc2::runtime::Bool = msg_send![types, containsObject: ns_string("public.file-url")]; on.as_bool() }
    });
    let (mut last, mut dragging) = (read().0, false);
    loop {
        std::thread::sleep(std::time::Duration::from_millis(100));
        let (count, held) = read();
        if !dragging && held && count != last && has_files() { dragging = true; on(true) }
        else if dragging && !held { dragging = false; on(false) }
        last = count;
    }
}

// --- Liquid Glass ---

/// Whether AppKit has Liquid Glass (`NSGlassEffectView`, macOS 26 and later). Looked up once.
pub fn liquid_glass() -> bool {
    static HAS: OnceLock<bool> = OnceLock::new();
    *HAS.get_or_init(|| objc2::runtime::AnyClass::get(c"NSGlassEffectView").is_some())
}

// --- Focus hand-back ---

pub fn frontmost_pid() -> Option<i32> {
    // SAFETY: NSWorkspace is safe from any thread; a nil app gives None.
    unsafe {
        let workspace: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
        let app: *mut AnyObject = msg_send![workspace, frontmostApplication];
        if app.is_null() { return None }
        let pid: i32 = msg_send![app, processIdentifier];
        Some(pid)
    }
}

/// The frontmost app's name as macOS shows it, and its bundle's file name without `.app`.
pub fn frontmost_names() -> Vec<String> {
    // SAFETY: as in `frontmost_pid`; each string is checked for nil and copied inside the pool.
    objc2::rc::autoreleasepool(|_| unsafe {
        let workspace: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
        let app: *mut AnyObject = msg_send![workspace, frontmostApplication];
        if app.is_null() { return Vec::new() }
        let name: *mut AnyObject = msg_send![app, localizedName];
        let bundle: *mut AnyObject = msg_send![app, bundleURL];
        let file: *mut AnyObject = if bundle.is_null() { bundle } else { msg_send![bundle, lastPathComponent] };
        [name, file].into_iter().filter(|s| !s.is_null()).map(|s| {
            let utf8: *const std::ffi::c_char = msg_send![s, UTF8String];
            if utf8.is_null() { return String::new() }
            let s = std::ffi::CStr::from_ptr(utf8).to_string_lossy();
            s.strip_suffix(".app").unwrap_or(&s).to_string()
        }).collect()
    })
}

/// The screen is locked, or another user's session has it; None when macOS doesn't say.
pub fn screen_locked() -> Option<bool> {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" { fn CGSessionCopyCurrentDictionary() -> *mut AnyObject; }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" { fn CFRelease(object: *const c_void); }
    // SAFETY: a CFDictionary, toll-free bridged to NSDictionary and released as the Copy rule says,
    // whose values for these keys are CFBooleans. The pool drains the key strings.
    objc2::rc::autoreleasepool(|_| unsafe {
        let session = CGSessionCopyCurrentDictionary();
        if session.is_null() { return None }
        let flag = |key: &str| -> Option<bool> {
            let v: *mut AnyObject = msg_send![session, objectForKey: ns_string(key)];
            (!v.is_null()).then(|| { let on: objc2::runtime::Bool = msg_send![v, boolValue]; on.as_bool() })
        };
        // The first key is there only while locked.
        let locked = flag("CGSSessionScreenIsLocked") == Some(true) || flag("kCGSSessionOnConsoleKey") == Some(false);
        CFRelease(session as *const c_void);
        Some(locked)
    })
}

/// The frontmost app has a window covering a whole display at the normal level: a full screen
/// Space (a zoomed window leaves the menu bar showing, so it doesn't count).
pub fn frontmost_fullscreen() -> bool {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> *mut AnyObject;
        fn CGGetActiveDisplayList(max: u32, displays: *mut u32, count: *mut u32) -> i32;
        fn CGDisplayBounds(display: u32) -> Rect;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" { fn CFRelease(object: *const c_void); }
    let Some(pid) = frontmost_pid() else { return false };
    let mut ids = [0u32; 16];
    let mut count = 0;
    // SAFETY: `ids` holds 16 entries and `count` receives how many were filled.
    if unsafe { CGGetActiveDisplayList(16, ids.as_mut_ptr(), &mut count) } != 0 { return false }
    // SAFETY: plain display queries.
    let sizes: Vec<(f64, f64)> = ids[..count as usize].iter().map(|&d| { let r = unsafe { CGDisplayBounds(d) }; (r.size.width, r.size.height) }).collect();
    // SAFETY: on-screen windows (1) without desktop elements (16). The CFArray of CFDictionaries is
    // toll-free bridged to NSArray/NSDictionary, read by key, then released as the Copy rule says.
    // The pool drains the key strings; this runs on a polling thread that has none.
    objc2::rc::autoreleasepool(|_| unsafe {
        let list = CGWindowListCopyWindowInfo(1 | 16, 0);
        if list.is_null() { return false }
        let n: usize = msg_send![list, count];
        let num = |w: *mut AnyObject, key: &str| -> Option<f64> {
            let v: *mut AnyObject = msg_send![w, objectForKey: ns_string(key)];
            (!v.is_null()).then(|| msg_send![v, doubleValue])
        };
        let full = (0..n).any(|i| {
            let w: *mut AnyObject = msg_send![list, objectAtIndex: i];
            let bounds: *mut AnyObject = msg_send![w, objectForKey: ns_string("kCGWindowBounds")];
            num(w, "kCGWindowOwnerPID") == Some(f64::from(pid)) && num(w, "kCGWindowLayer") == Some(0.0) && !bounds.is_null()
                && matches!((num(bounds, "Width"), num(bounds, "Height")), (Some(w), Some(h)) if sizes.contains(&(w, h)))
        });
        CFRelease(list as *const c_void);
        full
    })
}

/// Brings the app with `pid` to the front; Ripple, being active, may hand activation over.
pub fn activate_pid(pid: i32) {
    // SAFETY: a nil app (it quit) is skipped.
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSRunningApplication), runningApplicationWithProcessIdentifier: pid];
        if app.is_null() { return }
        let _: objc2::runtime::Bool = msg_send![app, activateWithOptions: 0usize];
    }
}

// --- Download progress ---

/// Calls `put` once a second with a report on each download another app publishes for a file
/// in `dir`: the NSProgress Finder draws on a downloading file.
/// Runs for good: call it on a thread of its own.
pub fn watch_progress(dir: &std::path::Path, put: impl Fn(Vec<crate::downloads::Report>)) {
    use crate::downloads::Report;
    use block2::{Block, RcBlock};
    use std::sync::{Arc, Mutex};
    // Each published progress by address, with the block that drops it when it is unpublished.
    type Live = Arc<Mutex<Vec<(usize, Retained<AnyObject>, RcBlock<dyn Fn()>)>>>;
    let live: Live = Arc::default();
    let handler = {
        let live = live.clone();
        RcBlock::new(move |progress: *mut AnyObject| -> *mut Block<dyn Fn()> {
            // SAFETY: the system hands over a live NSProgress (or nil, skipped).
            let Some(p) = (unsafe { Retained::retain(progress) }) else { return std::ptr::null_mut() };
            let key = progress as usize;
            let gone: RcBlock<dyn Fn()> = { let live = live.clone(); RcBlock::new(move || live.lock().unwrap_or_else(|e| e.into_inner()).retain(|e| e.0 != key)) };
            // The caller copies the block it is given; ours stays alive in `live` until it runs.
            let ptr = RcBlock::as_ptr(&gone);
            live.lock().unwrap_or_else(|e| e.into_inner()).push((key, p, gone));
            ptr
        })
    };
    // SAFETY: a file URL for the folder; the subscriber token is kept for good, as the watch is.
    let _token: *mut AnyObject = objc2::rc::autoreleasepool(|_| unsafe {
        let url: *mut AnyObject = msg_send![class!(NSURL), fileURLWithPath: ns_string(&dir.to_string_lossy())];
        let token: *mut AnyObject = msg_send![class!(NSProgress), addSubscriberForFileURL: url, withPublishingHandler: &*handler];
        let _: *mut AnyObject = msg_send![token, retain];
        token
    });
    loop {
        let started = std::time::Instant::now();
        // Publishing calls can arrive on this thread's run loop; run it for up to a second.
        // SAFETY: this thread's own run loop; the pool drains the date.
        objc2::rc::autoreleasepool(|_| unsafe {
            let run_loop: *mut AnyObject = msg_send![class!(NSRunLoop), currentRunLoop];
            let until: *mut AnyObject = msg_send![class!(NSDate), dateWithTimeIntervalSinceNow: 1.0f64];
            let _: () = msg_send![run_loop, runUntilDate: until];
        });
        // A run loop with no sources returns at once: wait out the rest of the second.
        std::thread::sleep(std::time::Duration::from_secs(1).saturating_sub(started.elapsed()));
        // Read outside the lock, so an unpublish arriving meanwhile can't wait on it.
        let progresses: Vec<Retained<AnyObject>> = live.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|e| e.1.clone()).collect();
        // SAFETY: NSProgress is thread-safe; these are plain property reads.
        let fractions = progresses.iter().filter_map(|p| unsafe {
            let ended: bool = msg_send![&**p, isFinished];
            let cancelled: bool = msg_send![&**p, isCancelled];
            let unknown: bool = msg_send![&**p, isIndeterminate];
            // Finished until it is unpublished, so `downloads::watch` knows it wasn't cancelled.
            if ended && !cancelled { return Some(Report::Finished) }
            (!ended && !cancelled).then(|| Report::Running((!unknown).then(|| -> f64 { msg_send![&**p, fractionCompleted] })))
        }).collect();
        put(fractions);
    }
}

// --- Display brightness ---

/// DisplayServices' `name`. The framework is private, so it's loaded at run time; None where it or the function is missing.
fn display_services(name: &std::ffi::CStr) -> Option<*mut c_void> {
    static LIB: OnceLock<usize> = OnceLock::new();
    // SAFETY: dlopen and dlsym with NUL-terminated names; the library stays loaded for good.
    unsafe {
        let lib = *LIB.get_or_init(|| libc::dlopen(c"/System/Library/PrivateFrameworks/DisplayServices.framework/DisplayServices".as_ptr(), libc::RTLD_LAZY) as usize);
        if lib == 0 { return None }
        Some(libc::dlsym(lib as *mut c_void, name.as_ptr())).filter(|f| !f.is_null())
    }
}

/// Each active display whose brightness reads (the built-in panel, or an Apple display): its id,
/// whether it is built in, and its level from 0 to 1.
pub fn display_levels() -> Vec<(u32, bool, f32)> {
    type Get = unsafe extern "C" fn(display: u32, brightness: *mut f32) -> i32;
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGGetActiveDisplayList(max: u32, displays: *mut u32, count: *mut u32) -> i32;
        fn CGDisplayIsBuiltin(display: u32) -> u32;
    }
    let Some(get) = display_services(c"DisplayServicesGetBrightness") else { return Vec::new() };
    // SAFETY: the address of DisplayServicesGetBrightness, which has this signature.
    let get: Get = unsafe { std::mem::transmute(get) };
    let mut ids = [0u32; 16];
    let mut count = 0;
    // SAFETY: `ids` holds 16 entries and `count` receives how many were filled.
    if unsafe { CGGetActiveDisplayList(16, ids.as_mut_ptr(), &mut count) } != 0 { return Vec::new() }
    ids[..count as usize].iter().filter_map(|&d| {
        let mut level = 0f32;
        // SAFETY: a display id from the list and a place for the 0-1 level; 0 means it was read.
        unsafe { (get(d, &mut level) == 0).then(|| (d, CGDisplayIsBuiltin(d) != 0, level.clamp(0.0, 1.0))) }
    }).collect()
}

/// Sets a display from `display_levels` to a level from 0 to 1.
pub fn set_display_level(display: u32, level: f32) {
    type Set = unsafe extern "C" fn(display: u32, brightness: f32) -> i32;
    let Some(set) = display_services(c"DisplayServicesSetBrightness") else { return };
    // SAFETY: the address of DisplayServicesSetBrightness, which has this signature; a display gone since only makes it fail.
    unsafe { std::mem::transmute::<*mut c_void, Set>(set)(display, level); }
}

/// The first display's brightness that reads, as a percent.
pub fn brightness() -> Option<u8> { display_levels().first().map(|d| (d.2 * 100.0).round() as u8) }
