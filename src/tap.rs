//! macOS's system audio: the output's peak level through a Core Audio process tap (macOS 14.2
//! and later), and whether the user lets Ripple record system audio. A tap asks only for
//! "System Audio Recording", not screen recording; macOS asks the first time one starts.

use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{class, msg_send};

use crate::system::AudioAccess;

type ObjectId = u32;
const SYSTEM_OBJECT: ObjectId = 1;

const fn four(code: &[u8; 4]) -> u32 { u32::from_be_bytes(*code) }

#[repr(C)]
struct Address { selector: u32, scope: u32, element: u32 }

#[repr(C)]
struct Buffer { channels: u32, bytes: u32, data: *mut c_void }

#[repr(C)]
struct BufferList { count: u32, buffers: [Buffer; 1] }

/// AudioDeviceIOProc: input arrives in `input`; the timestamps go unread.
type IoProc = unsafe extern "C" fn(ObjectId, *const c_void, *const BufferList, *const c_void, *mut BufferList, *const c_void, *mut c_void) -> i32;

#[link(name = "CoreAudio", kind = "framework")]
unsafe extern "C" {
    fn AudioObjectGetPropertyData(id: ObjectId, address: *const Address, qualifier_size: u32, qualifier: *const c_void, size: *mut u32, data: *mut c_void) -> i32;
    fn AudioHardwareCreateAggregateDevice(description: *const AnyObject, id: *mut ObjectId) -> i32;
    fn AudioHardwareDestroyAggregateDevice(id: ObjectId) -> i32;
    fn AudioDeviceCreateIOProcID(device: ObjectId, proc_: IoProc, client: *mut c_void, proc_id: *mut *mut c_void) -> i32;
    fn AudioDeviceDestroyIOProcID(device: ObjectId, proc_id: *mut c_void) -> i32;
    fn AudioDeviceStart(device: ObjectId, proc_id: *mut c_void) -> i32;
    fn AudioDeviceStop(device: ObjectId, proc_id: *mut c_void) -> i32;
}

/// The tap functions, looked up at run time: linking them would stop Ripple from starting on
/// macOS before 14.2. None there, or where CATapDescription is missing.
fn tap_api() -> Option<(unsafe extern "C" fn(*mut AnyObject, *mut ObjectId) -> i32, unsafe extern "C" fn(ObjectId) -> i32)> {
    static API: std::sync::OnceLock<Option<(usize, usize)>> = std::sync::OnceLock::new();
    let (create, destroy) = (*API.get_or_init(|| {
        AnyClass::get(c"CATapDescription")?;
        // SAFETY: dlsym with NUL-terminated names in the images already loaded (CoreAudio is linked).
        let find = |name: &std::ffi::CStr| Some(unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) } as usize).filter(|&f| f != 0);
        Some((find(c"AudioHardwareCreateProcessTap")?, find(c"AudioHardwareDestroyProcessTap")?))
    }))?;
    // SAFETY: the addresses of those two functions, which have these signatures.
    unsafe { Some((std::mem::transmute::<usize, _>(create), std::mem::transmute::<usize, _>(destroy))) }
}

fn ns_string(s: &str) -> Retained<AnyObject> {
    let s = std::ffi::CString::new(s).unwrap_or_default();
    // SAFETY: a NUL-terminated UTF-8 string; NSString copies it. Never nil for valid UTF-8.
    unsafe { msg_send![class!(NSString), stringWithUTF8String: s.as_ptr()] }
}

/// Whether Ripple may record system audio; None where a tap can't be used: before macOS 14.2,
/// or when the app has no NSAudioCaptureUsageDescription (run outside its bundle, macOS would
/// end it on the first tap instead of asking). Never asks the user.
pub fn access() -> Option<AudioAccess> {
    tap_api()?;
    // SAFETY: NSBundle is safe from any thread; the pool drains the key and the bundle's reply.
    let described = objc2::rc::autoreleasepool(|_| unsafe {
        let bundle: *mut AnyObject = msg_send![class!(NSBundle), mainBundle];
        let value: *mut AnyObject = msg_send![bundle, objectForInfoDictionaryKey: &*ns_string("NSAudioCaptureUsageDescription")];
        !value.is_null()
    });
    if !described { return None }
    Some(match preflight() {
        Some(0) => AudioAccess::Allowed,
        Some(1) => AudioAccess::Denied,
        // TCC's answer for a service it hasn't asked about yet.
        Some(_) => AudioAccess::Unasked,
        // No public call reads this permission. Without TCC's own check, start the tap and let
        // macOS ask; a refusal then reads as silence.
        None => AudioAccess::Allowed,
    })
}

/// TCCAccessPreflight for system audio recording: 0 allowed, 1 refused, 2 not asked yet. The
/// framework is private, so it's loaded at run time; None where it or the function is missing.
fn preflight() -> Option<i32> {
    type Preflight = unsafe extern "C" fn(service: *const AnyObject, options: *const c_void) -> i32;
    static FN: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let f = *FN.get_or_init(|| {
        // SAFETY: dlopen and dlsym with NUL-terminated names; the library stays loaded for good.
        unsafe {
            let lib = libc::dlopen(c"/System/Library/PrivateFrameworks/TCC.framework/Versions/A/TCC".as_ptr(), libc::RTLD_LAZY);
            if lib.is_null() { 0 } else { libc::dlsym(lib, c"TCCAccessPreflight".as_ptr()) as usize }
        }
    });
    if f == 0 { return None }
    // SAFETY: TCCAccessPreflight takes a CFString service (toll-free bridged from NSString) and
    // optional options, and never prompts.
    objc2::rc::autoreleasepool(|_| unsafe { Some(std::mem::transmute::<usize, Preflight>(f)(&*ns_string("kTCCServiceAudioCapture"), std::ptr::null())) })
}

/// Opens System Settings at Screen & System Audio Recording, where a refusal is undone.
pub fn open_settings() {
    let _ = std::process::Command::new("open").arg("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
        .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn();
}

/// The default output device, which the tap's aggregate device keeps time with.
fn default_output() -> Option<ObjectId> {
    let address = Address { selector: four(b"dOut"), scope: four(b"glob"), element: 0 };
    let (mut id, mut size) = (0 as ObjectId, size_of::<ObjectId>() as u32);
    // SAFETY: the property is one AudioObjectID, written into `id`.
    let status = unsafe { AudioObjectGetPropertyData(SYSTEM_OBJECT, &address, 0, std::ptr::null(), &mut size, (&raw mut id).cast()) };
    (status == 0 && id != 0).then_some(id)
}

/// A device's UID, as the aggregate device's description names its sub-device.
fn device_uid(device: ObjectId) -> Option<Retained<AnyObject>> {
    let address = Address { selector: four(b"uid "), scope: four(b"glob"), element: 0 };
    let (mut uid, mut size): (*mut AnyObject, u32) = (std::ptr::null_mut(), size_of::<*mut AnyObject>() as u32);
    // SAFETY: the property is a CFString the caller owns (Copy rule), bridged to NSString.
    let status = unsafe { AudioObjectGetPropertyData(device, &address, 0, std::ptr::null(), &mut size, (&raw mut uid).cast()) };
    // SAFETY: an owned, non-null object handed over once.
    if status == 0 { unsafe { Retained::from_raw(uid) } } else { None }
}

/// The loudest sample since the last `take`, as f32 bits: non-negative floats order as their
/// bits do, so `fetch_max` keeps the loudest.
type Peak = AtomicU32;

unsafe extern "C" fn heard(_: ObjectId, _: *const c_void, input: *const BufferList, _: *const c_void, _: *mut BufferList, _: *const c_void, client: *mut c_void) -> i32 {
    // SAFETY: Core Audio hands over a valid list (or null) and our `Peak`, which outlives the IO proc.
    unsafe {
        let Some(list) = input.as_ref() else { return 0 };
        let buffers = std::slice::from_raw_parts(list.buffers.as_ptr(), list.count as usize);
        let loudest = buffers.iter().filter(|b| !b.data.is_null()).map(|b| {
            crate::system::float_peak(std::slice::from_raw_parts(b.data as *const f32, b.bytes as usize / size_of::<f32>()))
        }).fold(0.0, f32::max);
        (*(client as *const Peak)).fetch_max(loudest.to_bits(), Ordering::Relaxed);
    }
    0
}

/// A running tap on everything playing, mixed to mono, read through a private aggregate device
/// on `output`. Dropping it stops reading and lets go of the output.
pub struct Tap {
    output: ObjectId,
    tap: ObjectId,
    device: ObjectId,
    proc_id: *mut c_void,
    peak: Arc<Peak>,
}

fn tap_description() -> Option<Retained<AnyObject>> {
    // SAFETY: tap_api checked CATapDescription. Excluding no process taps every process.
    // Leave playback unmuted (the default) and hide the tap from other apps.
    unsafe {
        let none: *mut AnyObject = msg_send![class!(NSArray), array];
        let description: Allocated<AnyObject> = msg_send![class!(CATapDescription), alloc];
        let description: Option<Retained<AnyObject>> = msg_send![description, initMonoGlobalTapButExcludeProcesses: none];
        let description = description?;
        let _: () = msg_send![&*description, setPrivate: true];
        Some(description)
    }
}

#[test]
fn visualizer_description_is_private_without_starting_capture() {
    if tap_api().is_none() { return }
    objc2::rc::autoreleasepool(|_| {
        let description = tap_description().unwrap();
        // SAFETY: the BOOL getter on the CATapDescription created above.
        let private: bool = unsafe { msg_send![&*description, isPrivate] };
        assert!(private);
    });
}

impl Tap {
    /// Starts a tap on the default output. The first start asks the user, unless they were asked.
    pub fn start() -> Option<Tap> {
        let (create_tap, _) = tap_api()?;
        let output = default_output()?;
        let output_uid = device_uid(output)?;
        objc2::rc::autoreleasepool(|_| {
            let description = tap_description()?;
            let mut tap = 0;
            // SAFETY: a configured description; the new tap's id lands in `tap`.
            if unsafe { create_tap(Retained::as_ptr(&description).cast_mut(), &mut tap) } != 0 { return None }
            let mut this = Tap { output, tap, device: 0, proc_id: std::ptr::null_mut(), peak: Arc::default() };
            // SAFETY: the description's UUID names the tap in the aggregate device's tap list.
            let tap_uid: *mut AnyObject = unsafe { let uuid: *mut AnyObject = msg_send![&*description, UUID]; msg_send![uuid, UUIDString] };
            let dict = |pairs: &[(&str, *const AnyObject)]| -> Retained<AnyObject> {
                let keys: Vec<Retained<AnyObject>> = pairs.iter().map(|p| ns_string(p.0)).collect();
                let keys: Vec<*const AnyObject> = keys.iter().map(|k| Retained::as_ptr(k)).collect();
                let values: Vec<*const AnyObject> = pairs.iter().map(|p| p.1).collect();
                // SAFETY: equal-length arrays of live objects, copied into the dictionary.
                unsafe { msg_send![class!(NSDictionary), dictionaryWithObjects: values.as_ptr(), forKeys: keys.as_ptr(), count: pairs.len()] }
            };
            // SAFETY: plain Foundation constructors; none returns nil.
            let array = |item: &AnyObject| -> Retained<AnyObject> { unsafe { msg_send![class!(NSArray), arrayWithObject: item] } };
            let flag = |on: bool| -> Retained<AnyObject> { unsafe { msg_send![class!(NSNumber), numberWithBool: on] } };
            let (yes, no) = (flag(true), flag(false));
            let uid = ns_string(&format!("ripple-level-{}", std::process::id()));
            let name = ns_string("Ripple Visualizer");
            let sub = array(&dict(&[("uid", Retained::as_ptr(&output_uid))]));
            let taps = array(&dict(&[("uid", tap_uid), ("drift", Retained::as_ptr(&yes))]));
            // kAudioAggregateDevice{Name,UID,MainSubDevice,IsPrivate,IsStacked,TapAutoStart,SubDeviceList,TapList}Key.
            let description = dict(&[("name", Retained::as_ptr(&name)), ("uid", Retained::as_ptr(&uid)), ("master", Retained::as_ptr(&output_uid)),
                ("private", Retained::as_ptr(&yes)), ("stacked", Retained::as_ptr(&no)), ("tapautostart", Retained::as_ptr(&yes)),
                ("subdevices", Retained::as_ptr(&sub)), ("taps", Retained::as_ptr(&taps))]);
            // SAFETY: a CFDictionary (bridged) describing the device; its id lands in `device`.
            if unsafe { AudioHardwareCreateAggregateDevice(Retained::as_ptr(&description), &mut this.device) } != 0 { this.device = 0; return None }
            // SAFETY: `heard` reads only `peak`, which `this` keeps alive until the IO proc is destroyed.
            unsafe {
                if AudioDeviceCreateIOProcID(this.device, heard, Arc::as_ptr(&this.peak) as *mut c_void, &mut this.proc_id) != 0 { this.proc_id = std::ptr::null_mut(); return None }
                if AudioDeviceStart(this.device, this.proc_id) != 0 { return None }
            }
            Some(this)
        })
    }

    /// The loudest sample (0 to 1) since the last call.
    pub fn take(&self) -> f32 { f32::from_bits(self.peak.swap(0, Ordering::Relaxed)).min(1.0) }

    /// The default output is no longer the one this tap keeps time with.
    pub fn stale(&self) -> bool { default_output() != Some(self.output) }
}

impl Drop for Tap {
    fn drop(&mut self) {
        // SAFETY: each id was made by `start` and is released once, IO proc first, so `heard`
        // never runs after `peak` goes. Stopping a device that never started only fails.
        unsafe {
            if !self.proc_id.is_null() {
                AudioDeviceStop(self.device, self.proc_id);
                AudioDeviceDestroyIOProcID(self.device, self.proc_id);
            }
            if self.device != 0 { AudioHardwareDestroyAggregateDevice(self.device); }
            if let Some((_, destroy)) = tap_api() { destroy(self.tap); }
        }
    }
}

// SAFETY: the ids and the IO proc id are plain handles Core Audio accepts from any thread.
unsafe impl Send for Tap {}
