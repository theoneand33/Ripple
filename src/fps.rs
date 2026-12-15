//! FPS counter: the frames per second of the game in front, and its 1% low, as a live activity.
//!
//! Nothing is injected into or hooked in a game.
//! Each OS's frames come from what the system already records about every app:
//! - Windows: ETW, the way PresentMon reads it: Present calls from the DXGI (Direct3D 10-12) and
//!   D3D9 providers, and the kernel's present event (DxgKrnl) for Vulkan and OpenGL. Starting a
//!   trace session takes an administrator, or an account in Performance Log Users: else Windows
//!   refuses it and Settings says why.
//! - Linux: X Present completion timestamps on the focused X11/XWayland window.
//!   Games using other presentation paths and native Wayland windows are not counted.
//! - macOS: nothing system-wide tells one app another's frames, so it is off there.
//!
//! The counter runs only while the setting is on and a game is in front: a known game, a Steam
//! game, or a full screen app. Blocking; `watch` runs on a thread of its own.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(any(windows, target_os = "linux"))]
use std::time::Duration;

/// How the game in front is doing now.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rate {
    /// Frames shown over the last second.
    pub fps: u32,
    /// The 1% low: the frame rate the slowest 1% of the last 10 seconds' frames ran at. None
    /// until there are 100 frames to take it from.
    pub low: Option<u32>,
}

impl Rate {
    /// The live activity's text, such as "144 fps · 1% 97".
    pub fn label(&self) -> String {
        match self.low {
            Some(low) => format!("{} fps · 1% {low}", self.fps),
            None => format!("{} fps", self.fps),
        }
    }

    /// The live activity read aloud.
    pub fn spoken(&self) -> String {
        match self.low {
            Some(low) => format!("{} frames per second, 1% low {low}", self.fps),
            None => format!("{} frames per second", self.fps),
        }
    }
}

/// What Settings says when Windows refuses the trace session.
pub const WINDOWS_REFUSAL: &str = "Windows lets apps read frame times only when they run as administrator, or when your account is in the Performance Log Users group. Add it there and sign in again, then turn the FPS counter off and on.";

const SECOND: u64 = 1_000_000_000;
/// The span the 1% low is taken over.
const LOW_SPAN: u64 = 10 * SECOND;
/// A gap this long is a pause (a loading screen, the game minimised), not a slow frame.
const PAUSE: u64 = SECOND;
/// Frames the 1% low needs: with fewer, the slowest 1% is not one frame.
const LOW_FRAMES: usize = 100;

/// The times frames were presented, in nanoseconds on one clock, and the rates they make.
#[derive(Default)]
pub struct Frames {
    times: VecDeque<u64>,
}

impl Frames {
    /// One frame presented at `at`. One older than the last is out of order and dropped.
    pub fn push(&mut self, at: u64) {
        if self.times.back().is_some_and(|last| at < *last) { return }
        self.times.push_back(at);
    }

    /// The rate at `now`, on the clock of `push`; None when no frame came in the last second
    /// (the game paused, or presents nothing) or there are too few to time.
    pub fn rate(&mut self, now: u64) -> Option<Rate> {
        while self.times.front().is_some_and(|t| now.saturating_sub(*t) > LOW_SPAN) { self.times.pop_front(); }
        let last = *self.times.back()?;
        if now.saturating_sub(last) > SECOND { return None }
        // The frames of the last second, timed between the first and the last of them.
        // ETW hands over batches, sometimes nearly a second late. End the window
        // at the last present so delivery jitter doesn't shrink it to a few frames.
        let count = self.recent();
        let span = last - self.times[self.times.len() - count];
        if span == 0 { return None }
        let fps = ((count - 1) as f64 * SECOND as f64 / span as f64).round() as u32;
        let mut gaps: Vec<u64> = self.times.iter().zip(self.times.iter().skip(1)).map(|(a, b)| b - a).filter(|g| *g < PAUSE).collect();
        let low = (gaps.len() >= LOW_FRAMES).then(|| {
            let n = gaps.len() / 100;
            let split = gaps.len() - n;
            gaps.select_nth_unstable(split);
            let slow = gaps[split..].iter().sum::<u64>().max(1);
            (SECOND as f64 * n as f64 / slow as f64).round() as u32
        });
        Some(Rate { fps, low })
    }

    /// The frames in the second up to the last one.
    fn recent(&self) -> usize {
        let Some(last) = self.times.back() else { return 0 };
        self.times.iter().rev().take_while(|t| last - **t <= SECOND).count()
    }
}

/// Ends the counter for good as Ripple quits: a Windows trace session outlives its process
/// unless it is stopped, so none may start after this.
#[derive(Clone, Default)]
pub struct Quit(Arc<AtomicBool>);

impl Quit {
    /// Stops the counter and keeps it from starting again, without waiting for a start under
    /// way: the UI thread calls this. A session that start finishes after Ripple exits is the
    /// stale one the next launch stops.
    pub fn now(&self) {
        self.0.store(true, Ordering::Release);
        #[cfg(windows)]
        etw::stop_active();
    }

    #[cfg(any(windows, target_os = "linux"))]
    fn done(&self) -> bool { self.0.load(Ordering::Acquire) }
}

/// The shared foreground watcher wakes the idle counter; settings wake it immediately.
#[derive(Clone)]
pub struct Wake {
    enabled: Arc<std::sync::atomic::AtomicBool>,
    tx: std::sync::mpsc::Sender<Change>,
}

#[derive(PartialEq)]
pub enum Change { Setting, Focus }

impl Wake {
    pub fn new(enabled: bool) -> (Self, std::sync::mpsc::Receiver<Change>) {
        let (tx, rx) = std::sync::mpsc::channel();
        (Self { enabled: Arc::new(enabled.into()), tx }, rx)
    }

    pub fn set(&self, enabled: bool) {
        self.enabled.store(enabled, std::sync::atomic::Ordering::Release);
        let _ = self.tx.send(Change::Setting);
    }

    pub fn enabled(&self) -> bool { self.enabled.load(std::sync::atomic::Ordering::Acquire) }

    pub fn changed(&self) {
        if self.enabled() { let _ = self.tx.send(Change::Focus); }
    }
}

/// Calls `on` once a second with the game in front's rate while enabled, and with None when
/// there is none; `refused` once with why, when the OS won't let Ripple count frames. Asleep
/// while off or idle until a setting or foreground check. Call it on a thread of its own.
pub fn watch(wake: Wake, kicked: std::sync::mpsc::Receiver<Change>, quit: Quit, on: impl Fn(Option<Rate>), refused: impl Fn(String)) {
    #[cfg(not(any(windows, target_os = "linux")))]
    { let _ = (wake, kicked, quit, on, refused); }
    #[cfg(any(windows, target_os = "linux"))]
    {
        // Clean up after a crash only if no other Ripple owns the trace.
        #[cfg(windows)]
        if let Some(_owner) = etw::Owner::claim() { etw::stop_stale() }
        let mut source = os::Source::default();
        let (mut target, mut counting, mut shown, mut denied) = (None, false, false, false);
        // The front read after the last sample, reused rather than asked for again.
        let mut seen = None;
        // The last failure logged: a busy trace fails again on each foreground check.
        let mut failed = None;
        loop {
            if quit.done() { return source.stop() }
            if kicked.try_iter().any(|change| change == Change::Setting) {
                source.stop();
                (target, counting, denied, seen) = (None, false, false, None);
            }
            let front = match seen.take() {
                Some(front) => front,
                None if wake.enabled() && !denied => source.front(),
                None => None,
            };
            if front != target || (front.is_some() && !counting) {
                source.stop();
                if std::mem::take(&mut shown) { on(None) }
                (target, counting) = (front, false);
                if let Some(t) = target {
                    match source.start(t) {
                        // `now` may have run while this started: stop what it couldn't see.
                        _ if quit.done() => return source.stop(),
                        Ok(()) => { counting = true; failed = None }
                        Err(Refusal::Denied(why)) => { denied = true; refused(why) }
                        Err(Refusal::Failed(why)) => {
                            if failed.as_ref() != Some(&why) { eprintln!("Ripple: could not count frames: {why}") }
                            failed = Some(why);
                        }
                    }
                }
            }
            if !counting {
                if std::mem::take(&mut shown) { on(None) }
                let Ok(change) = kicked.recv() else { return };
                if change == Change::Setting { (target, denied) = (None, false) }
                continue
            }
            let rate = source.sample(Duration::from_secs(1));
            if !wake.enabled() { continue }
            let front = source.front();
            seen = Some(front);
            if front != target { continue }
            if rate.is_some() || shown { on(rate) }
            shown = rate.is_some();
        }
    }
}

/// Why counting didn't start.
#[cfg(any(windows, target_os = "linux"))]
enum Refusal {
    /// The OS doesn't allow it: shown in Settings; not tried again until a setting changes.
    Denied(String),
    /// Anything else, such as a busy trace: tried again on the next foreground check.
    Failed(String),
}

/// A known game, or any Steam game (Proton names its window `steam_app_<id>`).
#[cfg(any(windows, target_os = "linux"))]
fn is_game<S: AsRef<str>>(names: &[S]) -> bool {
    crate::games::game(names).is_some() || names.iter().any(|n| n.as_ref().trim().get(..10).is_some_and(|p| p.eq_ignore_ascii_case("steam_app_")))
}

// --- Windows ---

#[cfg(windows)]
mod os {
    use super::{Rate, Refusal, etw};
    use std::time::Duration;

    /// Counts the game process in front through an ETW session, while one runs.
    #[derive(Default)]
    pub struct Source {
        session: Option<etw::Session>,
    }

    impl Source {
        /// The process of the window in front, when it is a game.
        pub fn front(&mut self) -> Option<u32> {
            use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
            let mut pid = 0;
            // SAFETY: no arguments, then a valid out pointer; a stale window only makes the call fail.
            let hwnd = unsafe { GetForegroundWindow() };
            if hwnd.is_null() { return None }
            // SAFETY: as above.
            unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
            if pid == 0 || pid == std::process::id() { return None }
            (super::is_game(&crate::platform::window_names(hwnd as isize)) || crate::platform::fullscreen()).then_some(pid)
        }

        pub fn start(&mut self, pid: u32) -> Result<(), Refusal> {
            self.session = Some(etw::Session::start(pid)?);
            Ok(())
        }

        pub fn stop(&mut self) { self.session = None }

        /// Waits `period` for presents to arrive, then the rate. ETW hands events over in batches
        /// (at most a second apart, `FlushTimer`), so a shorter wait would see none.
        pub fn sample(&mut self, period: Duration) -> Option<Rate> {
            std::thread::sleep(period);
            let session = self.session.as_mut()?;
            session.rate()
        }
    }
}

// Kept independent of Windows so CI can exercise stream selection on every OS.
#[cfg(any(windows, test))]
mod presents {
    use super::{Frames, Rate};
    use std::collections::BTreeMap;

    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    pub enum Kind { Dxgi, D3d9, Kernel }

    /// API presents are grouped by swapchain; kernel presents by window.
    #[derive(Default)]
    pub struct Presents {
        streams: BTreeMap<(Kind, u64), Frames>,
        pending: BTreeMap<(Kind, u32), (u64, u32, u64)>,
    }

    impl Presents {
        /// Runtime start/stop pairs belong to the same thread. Keep the original frame time,
        /// but do not count a call until the runtime reports that it submitted a frame.
        pub fn begin(&mut self, kind: Kind, thread: u32, stream: u64, flags: u32, at: u64) {
            self.pending.insert((kind, thread), (stream, flags, at));
        }

        pub fn end(&mut self, kind: Kind, thread: u32, result: u32) {
            let Some((stream, flags, at)) = self.pending.remove(&(kind, thread)) else { return };
            // These HRESULT success statuses also submit no frame: DXGI occlusion,
            // mode-change-in-progress, no-desktop-access, and D3D9 S_PRESENT_OCCLUDED.
            let visible = match kind {
                Kind::Dxgi => !matches!(result, 0x087a0001 | 0x087a0008 | 0x087a0005),
                Kind::D3d9 => result != 0x08760878,
                Kind::Kernel => false,
            };
            if (result as i32) >= 0 && visible { self.push(kind, stream, flags, at) }
        }

        pub fn push(&mut self, kind: Kind, stream: u64, flags: u32, at: u64) {
            // DXGI_PRESENT_TEST checks status without presenting. D3D9's flags
            // have different meanings and must not be interpreted as DXGI flags.
            if kind == Kind::Dxgi && flags & 1 != 0 { return }
            self.streams.entry((kind, stream)).or_default().push(at);
        }

        /// A kernel present submits a frame only on STATUS_SUCCESS; failures may be retried.
        pub fn kernel(&mut self, window: u64, result: u32, at: u64) {
            if result == 0 { self.push(Kind::Kernel, window, 0, at) }
        }

        /// Use the busiest active API swapchain, falling back to a kernel window
        /// only without API frames: those same frames also reach the kernel.
        /// Stable key ordering breaks ties without mixing streams or their lows.
        pub fn rate(&mut self, now: u64) -> Option<Rate> {
            let mut best = None;
            self.streams.retain(|(kind, _), frames| {
                if let Some(rate) = frames.rate(now) {
                    let priority = (*kind != Kind::Kernel, frames.recent());
                    if best.as_ref().is_none_or(|(p, _)| priority > *p) { best = Some((priority, rate)) }
                }
                !frames.times.is_empty()
            });
            best.map(|(_, rate)| rate)
        }
    }
}

#[cfg(windows)]
mod etw {
    //! One real-time ETW session, "Ripple FPS", with the present providers on.
    use super::{Refusal, presents::{Kind, Presents}};
    use std::sync::{Arc, Mutex};
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_SUCCESS};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::System::Diagnostics::Etw::*;
    use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    use windows_sys::core::GUID;

    const NAME: &str = "Ripple FPS";
    /// Microsoft-Windows-DXGI: Present start/stop (42/43), multiplane overlay (55/56).
    const DXGI: GUID = GUID::from_u128(0xCA11C036_0102_4A2D_A6AD_F03CFED5D3C9);
    /// Microsoft-Windows-D3D9: Present start/stop (1/2).
    const D3D9: GUID = GUID::from_u128(0x783ACA0A_790E_4D7F_8451_AA850511C6B9);
    /// Microsoft-Windows-DxgKrnl: Present_Info (184), under its Present keyword alone.
    const DXGKRNL: GUID = GUID::from_u128(0x802EC45A_1E99_4B83_9920_87C98277BA9D);
    /// The keyword DXGI's and D3D9's Present_Start carry.
    const API_KEYWORD: u64 = 0x8000_0000_0000_0002;
    const PRESENT_KEYWORD: u64 = 0x800_0000;

    fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain([0]).collect() }

    /// EVENT_TRACE_PROPERTIES with room for the session's name after it, as ETW wants them.
    /// u64s keep the struct aligned.
    fn properties() -> Vec<u64> {
        let size = size_of::<EVENT_TRACE_PROPERTIES>() + wide(NAME).len() * 2;
        let mut buf = vec![0u64; size.div_ceil(8)];
        let p = buf.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES;
        // SAFETY: the buffer is zeroed, aligned and large enough for the struct.
        unsafe {
            (*p).Wnode.BufferSize = size as u32;
            (*p).Wnode.Flags = WNODE_FLAG_TRACED_GUID;
            // Timestamps from the performance counter, the clock `now` reads.
            (*p).Wnode.ClientContext = 1;
            (*p).LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
            // Small buffers, handed over each second: a frame shows within a second or so.
            (*p).BufferSize = 16;
            (*p).FlushTimer = 1;
            (*p).LoggerNameOffset = size_of::<EVENT_TRACE_PROPERTIES>() as u32;
        }
        buf
    }

    // ETW session names are machine-wide. Keep a named handle for the session's
    // lifetime so another Ripple can distinguish a live trace from a stale one.
    pub struct Owner(HANDLE);

    impl Owner {
        pub fn claim() -> Option<Self> {
            let name = wide(r"Global\Ripple FPS owner");
            // SAFETY: default security, NUL-terminated name. The handle alone marks
            // ownership and Windows closes it even if the process crashes.
            unsafe {
                let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
                if handle.is_null() { return None }
                let owner = Self(handle);
                (GetLastError() != ERROR_ALREADY_EXISTS).then_some(owner)
            }
        }
    }

    impl Drop for Owner {
        fn drop(&mut self) {
            // SAFETY: the single handle returned by CreateMutexW.
            unsafe { CloseHandle(self.0); }
        }
    }

    static ACTIVE: Mutex<Option<CONTROLTRACE_HANDLE>> = Mutex::new(None);

    // Shutdown can race with the sampling thread dropping its session.
    pub fn stop_active() {
        let mut active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(control) = active.take() {
            let mut props = properties();
            // SAFETY: the control handle from StartTraceW, stopped exactly once.
            unsafe { ControlTraceW(control, std::ptr::null(), props.as_mut_ptr() as *mut _, EVENT_TRACE_CONTROL_STOP); }
        }
    }

    pub fn stop_stale() {
        let mut props = properties();
        let name = wide(NAME);
        // SAFETY: a NUL-terminated name and a properties buffer sized as `properties` says.
        unsafe { ControlTraceW(CONTROLTRACE_HANDLE { Value: 0 }, name.as_ptr(), props.as_mut_ptr() as *mut _, EVENT_TRACE_CONTROL_STOP) };
    }

    /// What the callback writes and `rate` reads.
    struct Shared {
        pid: u32,
        /// The performance counter's ticks per second.
        frequency: i64,
        events: Mutex<Events>,
    }

    /// A running session and the thread that reads it. Dropping it stops both.
    pub struct Session {
        _owner: Owner,
        /// None until OpenTraceW returns a valid handle.
        trace: Option<PROCESSTRACE_HANDLE>,
        reader: Option<std::thread::JoinHandle<()>>,
        shared: Arc<Shared>,
    }

    impl Session {
        pub fn start(pid: u32) -> Result<Session, Refusal> {
            let owner = Owner::claim().ok_or_else(|| Refusal::Failed("couldn't reserve the Ripple FPS trace".into()))?;
            let name = wide(NAME);
            let mut props = properties();
            let mut control = CONTROLTRACE_HANDLE { Value: 0 };
            // SAFETY: a NUL-terminated name, a properties buffer sized as `properties` says, and a valid out pointer.
            let mut code = unsafe { StartTraceW(&mut control, name.as_ptr(), props.as_mut_ptr() as *mut _) };
            if code == ERROR_ALREADY_EXISTS {
                // Left by a Ripple that didn't stop it.
                stop_stale();
                props = properties();
                // SAFETY: as above.
                code = unsafe { StartTraceW(&mut control, name.as_ptr(), props.as_mut_ptr() as *mut _) };
            }
            match code {
                ERROR_SUCCESS => {}
                ERROR_ACCESS_DENIED => return Err(Refusal::Denied(super::WINDOWS_REFUSAL.into())),
                code => return Err(Refusal::Failed(format!("Windows didn't start the trace session (error {code})"))),
            }
            *ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) = Some(control);
            let mut frequency = 0;
            // SAFETY: a valid out pointer.
            unsafe { QueryPerformanceFrequency(&mut frequency) };
            let shared = Arc::new(Shared { pid, frequency, events: Mutex::default() });
            let mut session = Session { _owner: owner, trace: None, reader: None, shared };
            for (provider, keywords) in [(DXGI, API_KEYWORD), (D3D9, API_KEYWORD), (DXGKRNL, PRESENT_KEYWORD)] {
                // SAFETY: the session just started; the GUID outlives the call.
                let code = unsafe { EnableTraceEx2(control, &provider, EVENT_CONTROL_CODE_ENABLE_PROVIDER, TRACE_LEVEL_INFORMATION as u8, keywords, 0, 0, std::ptr::null()) };
                if code == ERROR_ACCESS_DENIED { return Err(Refusal::Denied(super::WINDOWS_REFUSAL.into())) }
                if code != ERROR_SUCCESS { return Err(Refusal::Failed(format!("Windows didn't turn on a present provider (error {code})"))) }
            }
            // SAFETY: a zeroed EVENT_TRACE_LOGFILEW is valid; the name and the context outlive the
            // trace: OpenTraceW copies the name, and `shared` lives until `drop` closed the trace.
            let trace = unsafe {
                let mut logfile: EVENT_TRACE_LOGFILEW = std::mem::zeroed();
                let mut name = name;
                logfile.LoggerName = name.as_mut_ptr();
                logfile.Anonymous1.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD | PROCESS_TRACE_MODE_RAW_TIMESTAMP;
                logfile.Anonymous2.EventRecordCallback = Some(on_event);
                logfile.Context = Arc::as_ptr(&session.shared) as *mut _;
                OpenTraceW(&mut logfile)
            };
            // INVALID_PROCESSTRACE_HANDLE, as 64-bit and as 32-bit Windows spell it.
            if trace.Value == u64::MAX || trace.Value == u32::MAX as u64 { return Err(Refusal::Failed("Windows didn't open the trace session".into())) }
            session.trace = Some(trace);
            // ProcessTrace blocks, calling `on_event`, until the session stops or the trace closes.
            // SAFETY: a handle OpenTraceW returned, closed only after this thread is joined.
            session.reader = Some(std::thread::spawn(move || unsafe { ProcessTrace(&trace, 1, std::ptr::null(), std::ptr::null()); }));
            Ok(session)
        }

        /// The rate from the presents read so far.
        pub fn rate(&mut self) -> Option<super::Rate> {
            let mut ticks = 0;
            // SAFETY: a valid out pointer.
            unsafe { QueryPerformanceCounter(&mut ticks) };
            let now = to_ns(ticks, self.shared.frequency);
            self.shared.events.lock().unwrap_or_else(|e| e.into_inner()).presents.rate(now)
        }
    }

    impl Drop for Session {
        fn drop(&mut self) {
            stop_active();
            // SAFETY: the handles this session opened; stopping it ends ProcessTrace, closing it
            // frees the trace once the reader is done, after which no callback reads `shared`.
            if let Some(trace) = self.trace { unsafe { CloseTrace(trace); } }
            if let Some(reader) = self.reader.take() { let _ = reader.join(); }
        }
    }

    fn to_ns(ticks: i64, frequency: i64) -> u64 { (ticks.max(0) as u128 * 1_000_000_000 / frequency.max(1) as u128) as u64 }

    /// Each event the session reads: a present by the game's process is kept.
    unsafe extern "system" fn on_event(record: *mut EVENT_RECORD) {
        // SAFETY: ETW passes a valid record whose context is the session's `Shared`, alive until the trace closes.
        let (record, shared) = unsafe { (&*record, &*(( *record).UserContext as *const Shared)) };
        let header = &record.EventHeader;
        if header.ProcessId != shared.pid { return }
        let (provider, id) = (header.ProviderId, header.EventDescriptor.Id);
        let is = |g: GUID| (provider.data1, provider.data2, provider.data3, provider.data4) == (g.data1, g.data2, g.data3, g.data4);
        let (kind, property, stop) = if is(DXGI) && matches!(id, 42 | 43 | 55 | 56) {
            let stop = matches!(id, 43 | 56);
            (Kind::Dxgi, if stop { "Result" } else { "pIDXGISwapChain" }, stop)
        } else if is(D3D9) && matches!(id, 1 | 2) {
            let stop = id == 2;
            (Kind::D3d9, if stop { "Result" } else { "pSwapchain" }, stop)
        } else if is(DXGKRNL) && id == 184 {
            (Kind::Kernel, "hWindow", false)
        } else { return };
        let mut events = shared.events.lock().unwrap_or_else(|e| e.into_inner());
        // Cache each manifest version and pointer width, including unsupported layouts.
        let key = (kind, id, header.EventDescriptor.Version, header.Flags & (EVENT_HEADER_FLAG_32_BIT_HEADER | EVENT_HEADER_FLAG_64_BIT_HEADER) as u16);
        let extra = match kind {
            Kind::Dxgi if !stop => Some("Flags"),
            Kind::Kernel => Some("ReturnStatus"),
            _ => None,
        };
        let Some(layout) = events.layouts.entry(key).or_insert_with(|| Layout::load(record, property, extra)) else { return };
        if record.UserData.is_null() { return }
        // SAFETY: ETW owns UserDataLength bytes for the duration of the callback.
        let data = unsafe { std::slice::from_raw_parts(record.UserData as *const u8, record.UserDataLength as usize) };
        let Some(value) = layout.value.read(data) else { return };
        let extra = match layout.extra { Some(field) => { let Some(value) = field.read(data) else { return }; value as u32 }, None => 0 };
        let at = to_ns(header.TimeStamp, shared.frequency);
        if stop {
            events.presents.end(kind, header.ThreadId, value as u32);
        } else if kind == Kind::Kernel {
            events.presents.kernel(value, extra, at);
        } else {
            events.presents.begin(kind, header.ThreadId, value, extra, at);
        }
    }

    #[derive(Default)]
    struct Events {
        layouts: std::collections::BTreeMap<(Kind, u16, u8, u16), Option<Layout>>,
        presents: Presents,
    }

    #[derive(Clone, Copy)]
    struct Field { offset: usize, size: usize }

    impl Field {
        fn read(self, data: &[u8]) -> Option<u64> {
            let mut value = [0u8; 8];
            value.get_mut(..self.size)?.copy_from_slice(data.get(self.offset..self.offset.checked_add(self.size)?)?);
            Some(u64::from_le_bytes(value))
        }
    }

    struct Layout { value: Field, extra: Option<Field> }

    impl Layout {
        /// Resolve fixed scalar fields once per schema. No TDH calls on subsequent frames.
        /// Reject variable-length or structured prefixes: their offsets cannot be cached.
        fn load(record: &EVENT_RECORD, value_name: &str, extra_name: Option<&str>) -> Option<Self> {
            let mut bytes = 0;
            // SAFETY: the record is valid during this callback; the first call queries size.
            unsafe { TdhGetEventInformation(record, 0, std::ptr::null(), std::ptr::null_mut(), &mut bytes); }
            if (bytes as usize) < size_of::<TRACE_EVENT_INFO>() { return None }
            let mut storage = vec![0u64; (bytes as usize).div_ceil(8)];
            let info = storage.as_mut_ptr() as *mut TRACE_EVENT_INFO;
            // SAFETY: aligned storage sized by TDH, valid for this call and all reads below.
            if unsafe { TdhGetEventInformation(record, 0, std::ptr::null(), info, &mut bytes) } != ERROR_SUCCESS { return None }
            let data = unsafe { std::slice::from_raw_parts(storage.as_ptr() as *const u8, bytes as usize) };
            let mut offset = 0usize;
            let (mut value, mut extra) = (None, None);
            for i in 0..unsafe { (*info).TopLevelPropertyCount } as usize {
                let start = std::mem::offset_of!(TRACE_EVENT_INFO, EventPropertyInfoArray).checked_add(i.checked_mul(size_of::<EVENT_PROPERTY_INFO>())?)?;
                let property = data.get(start..start.checked_add(size_of::<EVENT_PROPERTY_INFO>())?)?;
                // SAFETY: bounds checked above; read_unaligned avoids relying on field alignment.
                let property = unsafe { std::ptr::read_unaligned(property.as_ptr() as *const EVENT_PROPERTY_INFO) };
                if property.Flags != 0 { return None }
                // SAFETY: no flags means non-struct type and fixed count/length unions.
                let ty = unsafe { property.Anonymous1.nonStructType.InType } as i32;
                if !matches!(ty, TDH_INTYPE_UINT8 | TDH_INTYPE_INT8 | TDH_INTYPE_UINT16 | TDH_INTYPE_INT16 | TDH_INTYPE_UINT32 | TDH_INTYPE_INT32 | TDH_INTYPE_UINT64 | TDH_INTYPE_INT64 | TDH_INTYPE_HEXINT32 | TDH_INTYPE_HEXINT64 | TDH_INTYPE_POINTER | TDH_INTYPE_SIZET | TDH_INTYPE_BOOLEAN) { return None }
                if unsafe { property.Anonymous2.count } != 1 { return None }
                let name_data = data.get(property.NameOffset as usize..)?;
                let name: Vec<u16> = name_data.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).take_while(|c| *c != 0).chain([0]).collect();
                let descriptor = PROPERTY_DATA_DESCRIPTOR { PropertyName: name.as_ptr() as u64, ArrayIndex: u32::MAX, Reserved: 0 };
                let mut size = 0;
                // SAFETY: the NUL-terminated property name and output live through the call.
                if unsafe { TdhGetPropertySize(record, 0, std::ptr::null(), 1, &descriptor, &mut size) } != ERROR_SUCCESS { return None }
                let field = Field { offset, size: size as usize };
                let name = String::from_utf16(&name[..name.len() - 1]).ok()?;
                if name == value_name { value = Some(field) }
                if extra_name == Some(name.as_str()) { extra = Some(field) }
                if value.is_some() && (extra_name.is_none() || extra.is_some()) { return Some(Self { value: value?, extra }) }
                offset = offset.checked_add(size as usize)?;
            }
            None
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn scalar_fields_are_bounded_and_zero_extend_32_bit_values() {
            let bytes = [9, 0x78, 0x56, 0x34, 0x12, 0xff];
            assert_eq!(Field { offset: 1, size: 4 }.read(&bytes), Some(0x12345678));
            assert_eq!(Field { offset: 1, size: 8 }.read(&bytes), None);
            assert_eq!(Field { offset: usize::MAX, size: 4 }.read(&bytes), None);
        }

        #[test]
        fn kernel_manifest_return_status_filters_failed_presents() {
            let shared = Shared { pid: 123, frequency: 1000, events: Mutex::default() };
            for i in 0..=200 {
                for (offset, result) in [(0, 0u32), (1, 0xc000000d)] {
                    // Present_Info v1, with 64-bit pointers: hContext, hWindow,
                    // VidPnSourceId, FlipInterval, Flags, ReturnStatus, allocation handles.
                    let mut payload = [0u8; 44];
                    payload[4..12].copy_from_slice(&7u64.to_le_bytes());
                    payload[24..28].copy_from_slice(&result.to_le_bytes());
                    let mut record = EVENT_RECORD {
                        EventHeader: EVENT_HEADER {
                            Size: size_of::<EVENT_HEADER>() as u16,
                            ProviderId: DXGKRNL,
                            ProcessId: shared.pid,
                            Flags: EVENT_HEADER_FLAG_64_BIT_HEADER as u16,
                            EventDescriptor: EVENT_DESCRIPTOR { Id: 184, Version: 1, Keyword: PRESENT_KEYWORD, ..Default::default() },
                            TimeStamp: i * 10 + offset,
                            ..Default::default()
                        },
                        UserData: payload.as_mut_ptr() as *mut _,
                        UserDataLength: payload.len() as u16,
                        UserContext: &shared as *const Shared as *mut _,
                        ..Default::default()
                    };
                    // SAFETY: the record, payload and context live through the callback.
                    unsafe { on_event(&mut record) };
                }
            }
            let mut events = shared.events.lock().unwrap();
            assert_eq!(events.layouts.len(), 1);
            assert!(events.layouts.values().all(Option::is_some));
            assert_eq!(events.presents.rate(2 * super::super::SECOND), Some(super::super::Rate { fps: 100, low: Some(100) }));
        }

        #[test]
        fn dxgi_manifest_layouts_are_reused_across_frames() {
            let shared = Shared { pid: 123, frequency: 1000, events: Mutex::default() };
            for id in [42, 55] {
                for i in 0..=200 {
                    let mut payload = [0u8; 16];
                    payload[..8].copy_from_slice(&(id as u64).to_le_bytes());
                    let mut record = EVENT_RECORD {
                        EventHeader: EVENT_HEADER {
                            Size: size_of::<EVENT_HEADER>() as u16,
                            ProviderId: DXGI,
                            ProcessId: shared.pid,
                            ThreadId: 7,
                            Flags: EVENT_HEADER_FLAG_64_BIT_HEADER as u16,
                            EventDescriptor: EVENT_DESCRIPTOR { Id: id, Opcode: 1, Level: TRACE_LEVEL_INFORMATION as u8, Keyword: API_KEYWORD, ..Default::default() },
                            TimeStamp: i * 10,
                            ..Default::default()
                        },
                        UserData: payload.as_mut_ptr() as *mut _,
                        UserDataLength: payload.len() as u16,
                        UserContext: &shared as *const Shared as *mut _,
                        ..Default::default()
                    };
                    // SAFETY: the record, payload and context live through the callback.
                    unsafe { on_event(&mut record) };
                    let mut result = 0u32;
                    record.EventHeader.EventDescriptor.Id = id + 1;
                    record.EventHeader.EventDescriptor.Opcode = 2;
                    record.UserData = &mut result as *mut u32 as *mut _;
                    record.UserDataLength = size_of::<u32>() as u16;
                    // SAFETY: the completion payload and context also live through the callback.
                    unsafe { on_event(&mut record) };
                }
            }
            let mut events = shared.events.lock().unwrap();
            assert_eq!(events.layouts.len(), 4);
            assert!(events.layouts.values().all(Option::is_some));
            assert_eq!(events.presents.rate(2 * super::super::SECOND).unwrap().fps, 100);
        }
    }
}

// --- Linux ---

#[cfg(target_os = "linux")]
mod os {
    use super::{Frames, Rate, Refusal};
    use std::time::{Duration, Instant};
    use x11rb::connection::{Connection, RequestConnection};
    use x11rb::protocol::Event;
    use x11rb::protocol::present::{self, ConnectionExt as _};
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _};
    use x11rb::rust_connection::RustConnection;

    struct Display {
        conn: RustConnection,
        root: u32,
        active: u32,
        state: u32,
        fullscreen: u32,
        pid: u32,
    }

    impl Display {
        fn connect() -> Result<Display, Box<dyn std::error::Error>> {
            let (conn, screen) = x11rb::connect(None)?;
            let root = conn.setup().roots[screen].root;
            let atom = |name: &[u8]| -> Result<u32, Box<dyn std::error::Error>> { Ok(conn.intern_atom(false, name)?.reply()?.atom) };
            let (active, state, fullscreen, pid) = (atom(b"_NET_ACTIVE_WINDOW")?, atom(b"_NET_WM_STATE")?, atom(b"_NET_WM_STATE_FULLSCREEN")?, atom(b"_NET_WM_PID")?);
            Ok(Display { conn, root, active, state, fullscreen, pid })
        }

        /// The focused X11 window, when it is a game. A native Wayland window in front leaves
        /// XWayland's active window empty.
        fn front(&self) -> Result<Option<u32>, Box<dyn std::error::Error>> {
            let c = &self.conn;
            let Some(window) = c.get_property(false, self.root, self.active, AtomEnum::WINDOW, 0, 1)?.reply()?.value32().and_then(|mut v| v.next()).filter(|w| *w != x11rb::NONE) else { return Ok(None) };
            // A window that just closed answers errors: nothing is in front yet.
            let Ok(owner) = c.get_property(false, window, self.pid, AtomEnum::CARDINAL, 0, 1)?.reply() else { return Ok(None) };
            if owner.value32().and_then(|mut v| v.next()) == Some(std::process::id()) { return Ok(None) }
            let full = c.get_property(false, window, self.state, AtomEnum::ATOM, 0, 32)?.reply().is_ok_and(|r| r.value32().is_some_and(|mut v| v.any(|a| a == self.fullscreen)));
            Ok((full || super::is_game(&crate::platform::x11_names(c, window)?)).then_some(window))
        }
    }

    /// Counts completed pixmap presentations on the focused window, using server timestamps.
    #[derive(Default)]
    pub struct Source {
        display: Option<Display>,
        subscription: Option<(u32, u32)>,
        frames: Frames,
        // A remote X server's UST need not share this machine's clock origin.
        epoch: Option<(u64, Instant)>,
    }

    impl Source {
        pub fn front(&mut self) -> Option<u32> {
            if self.display.is_none() { self.display = Display::connect().ok() }
            let found = self.display.as_ref()?.front();
            // Lost the X server: connect again next time.
            found.unwrap_or_else(|_| { self.stop(); self.display = None; None })
        }

        pub fn start(&mut self, window: u32) -> Result<(), Refusal> {
            let d = self.display.as_ref().ok_or_else(|| Refusal::Failed("no X server".into()))?;
            let failed = |e: &dyn std::fmt::Display| Refusal::Failed(e.to_string());
            if d.conn.extension_information(present::X11_EXTENSION_NAME).map_err(|e| failed(&e))?.is_none() {
                return Err(Refusal::Denied("This X server has no Present extension, which the FPS counter reads frames from.".into()));
            }
            d.conn.present_query_version(1, 0).map_err(|e| failed(&e))?.reply().map_err(|e| failed(&e))?;
            let id = d.conn.generate_id().map_err(|e| failed(&e))?;
            // Subscribe independently of the game: CompleteNotify includes when each
            // pixmap was presented, even when delivery to Ripple is delayed.
            d.conn.present_select_input(id, window, present::EventMask::COMPLETE_NOTIFY).map_err(|e| failed(&e))?.check().map_err(|e| failed(&e))?;
            (self.subscription, self.frames, self.epoch) = (Some((id, window)), Frames::default(), None);
            Ok(())
        }

        pub fn stop(&mut self) {
            if let (Some(d), Some((id, window))) = (&self.display, self.subscription.take()) {
                // Destroying the window also destroys its subscription.
                let _ = d.conn.present_select_input(id, window, present::EventMask::NO_EVENT);
                let _ = d.conn.flush();
            }
        }

        /// Reads presentation completions for `period`, then the rate.
        pub fn sample(&mut self, period: Duration) -> Option<Rate> {
            self.subscription?;
            let end = Instant::now() + period;
            loop {
                while let Ok(Some(event)) = self.display.as_ref()?.conn.poll_for_event() {
                    if let Event::PresentCompleteNotify(e) = event {
                        self.record(&e, Instant::now());
                    }
                }
                let d = self.display.as_ref()?;
                if d.conn.flush().is_err() { break }
                let left = end.saturating_duration_since(Instant::now());
                if left.is_zero() { break }
                // Sleeps until the X server writes, or the period ends.
                use std::os::fd::AsRawFd;
                let mut fd = libc::pollfd { fd: d.conn.stream().as_raw_fd(), events: libc::POLLIN, revents: 0 };
                // SAFETY: one valid pollfd.
                if unsafe { libc::poll(&mut fd, 1, left.as_millis().max(1) as i32) } < 0 { break }
                if fd.revents & (libc::POLLHUP | libc::POLLERR) != 0 { break }
            }
            self.rate(Instant::now())
        }

        /// Only displayed pixmaps count: MSC notifications and skipped swaps are not frames.
        fn record(&mut self, e: &present::CompleteNotifyEvent, received: Instant) {
            if self.subscription != Some((e.event, e.window)) || e.kind != present::CompleteKind::PIXMAP || e.mode == present::CompleteMode::SKIP { return }
            let at = e.ust.saturating_mul(1000);
            self.frames.push(at);
            // A buffered batch can advance past the clock established by its first event.
            // Move the clock forward to catch up, never backward when delivery is delayed.
            if self.epoch.is_none_or(|(ust, local)| at > ust.saturating_add(received.duration_since(local).as_nanos() as u64)) {
                self.epoch = Some((at, received));
            }
        }

        fn rate(&mut self, now: Instant) -> Option<Rate> {
            let (ust, received) = self.epoch?;
            self.frames.rate(ust.saturating_add(now.duration_since(received).as_nanos() as u64))
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn completions_keep_server_timing_when_delivered_in_a_batch() {
            let mut source = Source { subscription: Some((1, 2)), ..Default::default() };
            let received = Instant::now();
            let mut event = present::CompleteNotifyEvent { event: 1, window: 2, kind: present::CompleteKind::PIXMAP, mode: present::CompleteMode::FLIP, ..Default::default() };
            for i in 0..=200 {
                event.ust = 5_000_000 + i * 10_000;
                source.record(&event, received);
            }
            assert_eq!(source.rate(received), Some(Rate { fps: 100, low: Some(100) }));
            assert_eq!(source.rate(received + Duration::from_millis(1500)), None, "a buffered batch must not keep a stopped game alive");
            let count = source.frames.times.len();
            event.ust += 1000;
            event.kind = present::CompleteKind::NOTIFY_MSC;
            source.record(&event, received);
            event.kind = present::CompleteKind::PIXMAP;
            event.mode = present::CompleteMode::SKIP;
            source.record(&event, received);
            event.mode = present::CompleteMode::COPY;
            event.event = 3;
            source.record(&event, received);
            (event.event, event.window) = (1, 3);
            source.record(&event, received);
            assert_eq!(source.frames.times.len(), count);
            assert_eq!(source.rate(received + Duration::from_secs(2)), None);
        }

        #[test]
        fn later_delayed_batches_do_not_rewind_the_clock() {
            let mut source = Source { subscription: Some((1, 2)), ..Default::default() };
            let received = Instant::now();
            let mut event = present::CompleteNotifyEvent { event: 1, window: 2, kind: present::CompleteKind::PIXMAP, mode: present::CompleteMode::FLIP, ..Default::default() };
            for i in 0..=200 {
                event.ust = 5_000_000 + i * 10_000;
                source.record(&event, received);
            }
            for i in 1..=200 {
                event.ust = 7_000_000 + i * 10_000;
                source.record(&event, received + Duration::from_secs(5));
            }
            assert_eq!(source.rate(received + Duration::from_secs(5)), None, "late delivery must not revive stale frames");
            assert_eq!(source.rate(received + Duration::from_secs(13)), None);
            assert!(source.frames.times.is_empty(), "history expires on the aligned server clock");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;

    #[test]
    fn failed_kernel_presents_do_not_inflate_fps_or_keep_it_alive() {
        let mut p = presents::Presents::default();
        for i in 0..=200 {
            let at = i * 10 * MS;
            p.kernel(1, 0, at); // STATUS_SUCCESS
            for retry in 1..10 {
                p.kernel(1, 0xc000000d, at + retry * MS); // STATUS_INVALID_PARAMETER
            }
        }
        assert_eq!(p.rate(2009 * MS), Some(Rate { fps: 100, low: Some(100) }));
        p.kernel(1, 0xc000000d, 4 * SECOND);
        assert_eq!(p.rate(4 * SECOND), None);
    }

    #[test]
    fn failed_present_retries_do_not_inflate_fps_or_keep_it_alive() {
        use presents::{Kind, Presents};
        for kind in [Kind::Dxgi, Kind::D3d9] {
            let mut p = Presents::default();
            for i in 0..=200 {
                let at = i * 10 * MS;
                p.begin(kind, 7, 1, 0, at);
                p.end(kind, 7, 0);
                for retry in 1..10 {
                    p.begin(kind, 7, 1, 0, at + retry * MS);
                    p.end(kind, 7, 0x887a000a); // DXGI_ERROR_WAS_STILL_DRAWING
                }
            }
            assert_eq!(p.rate(2009 * MS), Some(Rate { fps: 100, low: Some(100) }));
            p.begin(kind, 7, 1, 0, 4 * SECOND);
            p.end(kind, 7, 0x88760868); // D3DERR_DEVICELOST
            assert_eq!(p.rate(4 * SECOND), None);
        }
    }

    #[test]
    fn present_completions_match_threads_and_exclude_non_frames() {
        use presents::{Kind, Presents};
        let mut p = Presents::default();
        for i in 0..=200 {
            let at = i * 10 * MS;
            p.begin(Kind::Dxgi, 1, 1, 0, at);
            p.begin(Kind::D3d9, 1, 2, 0, at + MS);
            p.begin(Kind::Dxgi, 2, 3, 0, at + 2 * MS);
            p.end(Kind::Dxgi, 99, 0); // A stop without a start cannot complete another thread.
            p.end(Kind::Dxgi, 2, 0x087a0001); // DXGI_STATUS_OCCLUDED
            p.end(Kind::D3d9, 1, 0x08760878); // S_PRESENT_OCCLUDED
            p.end(Kind::Dxgi, 1, 0);
            p.end(Kind::Dxgi, 1, 0); // A duplicate completion cannot add a frame.
            p.begin(Kind::Dxgi, 1, 1, 1, at + 3 * MS); // DXGI_PRESENT_TEST
            p.end(Kind::Dxgi, 1, 0);
        }
        assert_eq!(p.rate(2003 * MS), Some(Rate { fps: 100, low: Some(100) }));
        for status in [0x087a0001, 0x087a0008, 0x087a0005] {
            p.begin(Kind::Dxgi, 1, 1, 0, 4 * SECOND);
            p.end(Kind::Dxgi, 1, status);
        }
        // An incomplete Present call is not a submitted frame either.
        p.begin(Kind::D3d9, 1, 2, 1, 4 * SECOND);
        assert_eq!(p.rate(4 * SECOND), None);
        // A later start replaces the incomplete call on that thread.
        for i in 0..=100 {
            p.begin(Kind::D3d9, 1, 2, 1, 5 * SECOND + i * 20 * MS);
            p.end(Kind::D3d9, 1, 0x08760877); // S_PRESENT_MODE_CHANGED is a visible success.
        }
        assert_eq!(p.rate(7 * SECOND), Some(Rate { fps: 50, low: Some(50) }));
    }

    #[test]
    fn swapchains_are_timed_separately_and_follow_the_active_stream() {
        use presents::{Kind, Presents};
        let mut p = Presents::default();
        for i in 0..=200 {
            p.push(Kind::Dxgi, 1, 0, i * 10 * MS);
            p.push(Kind::Dxgi, 2, 0, i * 10 * MS + MS);
            p.push(Kind::Kernel, 3, 0, i * 10 * MS + 2 * MS);
        }
        assert_eq!(p.rate(2002 * MS), Some(Rate { fps: 100, low: Some(100) }));
        // A new swapchain takes over, without inheriting the old one's gaps.
        for i in 0..=150 { p.push(Kind::Dxgi, 4, 0, 4 * SECOND + i * 20 * MS) }
        assert_eq!(p.rate(7 * SECOND), Some(Rate { fps: 50, low: Some(50) }));
        assert_eq!(p.rate(18 * SECOND), None);
    }

    #[test]
    fn test_presents_do_not_change_the_rate_or_keep_it_alive() {
        use presents::{Kind, Presents};
        let mut p = Presents::default();
        for i in 0..=200 {
            p.push(Kind::Dxgi, 1, 0, i * 10 * MS);
            p.push(Kind::Dxgi, 1, 0x201, i * 10 * MS + MS);
            p.push(Kind::Dxgi, 2, 1, i * 10 * MS + 2 * MS);
        }
        assert_eq!(p.rate(2002 * MS), Some(Rate { fps: 100, low: Some(100) }));
        p.push(Kind::Dxgi, 1, 1, 4 * SECOND);
        assert_eq!(p.rate(4 * SECOND), None);
    }

    #[test]
    fn api_streams_take_priority_and_kernel_windows_stay_separate() {
        use presents::{Kind, Presents};
        let mut p = Presents::default();
        for i in 0..=200 {
            p.push(Kind::Kernel, 1, 0, i * 10 * MS);
            p.push(Kind::Kernel, 2, 0, i * 10 * MS + MS);
        }
        assert_eq!(p.rate(2001 * MS).unwrap().fps, 100);
        for i in 0..=100 {
            // Bit 0 is not DXGI_PRESENT_TEST in D3D9.
            p.push(Kind::D3d9, 1, 1, i * 20 * MS);
        }
        assert_eq!(p.rate(2001 * MS), Some(Rate { fps: 50, low: Some(50) }));
    }

    /// Frames at these gaps (milliseconds) after a start, and where the clock ends.
    fn frames(gaps: impl IntoIterator<Item = f64>) -> (Frames, u64) {
        let (mut f, mut at) = (Frames::default(), 5 * SECOND);
        f.push(at);
        for g in gaps { at += (g * MS as f64) as u64; f.push(at) }
        (f, at)
    }

    #[test]
    fn a_steady_game_reads_its_frame_rate() {
        // 144 Hz for 3 seconds: 6.944 ms apart.
        let (mut f, end) = frames(std::iter::repeat_n(1000.0 / 144.0, 432));
        assert_eq!(f.rate(end), Some(Rate { fps: 144, low: Some(144) }));
        let (mut f, end) = frames(std::iter::repeat_n(1000.0 / 60.0, 30));
        assert_eq!(f.rate(end), Some(Rate { fps: 60, low: None }), "half a second: too few frames for a 1% low");
    }

    #[test]
    fn stutters_pull_down_the_1_percent_low_not_the_average() {
        // A 120 fps run with a 40 ms hitch every 50 frames.
        let gaps = (1..=600).map(|i| if i % 50 == 0 { 40.0 } else { 1000.0 / 120.0 });
        let (mut f, end) = frames(gaps);
        let rate = f.rate(end).unwrap();
        assert!((105..=115).contains(&rate.fps), "{rate:?}");
        assert_eq!(rate.low, Some(25), "the hitches are 2% of frames: the 1% low is theirs");
        assert_eq!(rate.label(), format!("{} fps · 1% 25", rate.fps));
    }

    #[test]
    fn recorded_x_present_completions() {
        // Xvfb PresentCompleteNotify UST in µs relative to the first swap, including
        // a deliberate three-refresh interval. One slow frame out of exactly 100.
        let mut f = Frames::default();
        for us in [
            0, 16157, 35664, 49846, 67001, 85586, 100320, 122336, 134941, 149164,
            166319, 182509, 200101, 216328, 232501, 249686, 265869, 283807, 299734, 315980,
            333139, 349326, 366500, 382687, 399856, 416043, 433222, 449446, 466641, 482840,
            500138, 516315, 532560, 549779, 565964, 583141, 599503, 618804, 632994, 649188,
            668551, 683733, 700054, 716265, 732505, 749747, 766099, 783563, 799784, 815956,
            833133, 849541, 866729, 882931, 899186, 916547, 932751, 949967, 966186, 983768,
            1000016, 1016578, 1032808, 1082975, 1099167, 1116476, 1132656, 1149836, 1166027, 1183204,
            1199459, 1216664, 1232867, 1249100, 1266284, 1282459, 1316651, 1332833, 1350017, 1366176,
            1383351, 1399506, 1416675, 1433907, 1449677, 1465848, 1483013, 1499214, 1516412, 1532596,
            1549766, 1565946, 1583112, 1599283, 1616874, 1633219, 1649503, 1666090, 1683292, 1699468,
            1716653,
        ] { f.push(us * 1000) }
        assert_eq!(f.rate(1_716_653_000), Some(Rate { fps: 57, low: Some(20) }));
    }

    #[test]
    fn a_paused_game_shows_nothing_and_a_pause_is_not_a_slow_frame() {
        let (mut f, end) = frames(std::iter::repeat_n(10.0, 300));
        assert!(f.rate(end + 900 * MS).is_some());
        assert_eq!(f.rate(end + 1100 * MS), None, "no frame for over a second");
        // Back after a 3 second loading screen.
        let mut at = end + 3 * SECOND;
        for _ in 0..200 { at += 10 * MS; f.push(at) }
        assert_eq!(f.rate(at), Some(Rate { fps: 100, low: Some(100) }), "the loading screen isn't a frame");
    }

    #[test]
    fn old_frames_drop_out_and_out_of_order_ones_are_ignored() {
        let (mut f, end) = frames(std::iter::repeat_n(5.0, 3000));
        f.push(end - 50 * MS);
        assert_eq!(f.rate(end).map(|r| r.fps), Some(200));
        assert!(f.times.len() <= 2001, "kept no more than 10 seconds: {}", f.times.len());
        assert_eq!(Frames::default().rate(end), None);
        let mut one = Frames::default();
        one.push(end);
        assert_eq!(one.rate(end), None, "one frame can't be timed");
    }
}
