//! FPS counter: the frames per second of the game in front, and its 1% low, as a live activity.
//!
//! Nothing is injected into or hooked in a game.
//! Each OS's frames come from what the system already records about every app:
//! - Windows: ETW, the way PresentMon reads it: Present calls from the DXGI (Direct3D 10-12) and
//!   D3D9 providers, and the kernel's present event (DxgKrnl) for Vulkan and OpenGL. Starting a
//!   trace session takes an administrator, or an account in Performance Log Users: else Windows
//!   refuses it and Settings says why.
//! - Linux: the X Damage extension on the focused X11 window, XWayland's included (Proton games):
//!   each frame drawn damages it. Native Wayland windows tell no other client when they draw.
//! - macOS: nothing system-wide tells one app another's frames, so it is off there.
//!
//! The counter runs only while the setting is on and a game is in front: a known game, a Steam
//! game, or a full screen app. Blocking; `watch` runs on a thread of its own.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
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
        let count = self.times.iter().rev().take_while(|t| last - **t <= SECOND).count();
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
}

/// Ends the counter for good as Ripple quits: a Windows trace session outlives its process
/// unless it is stopped, so none may start after this.
#[derive(Clone, Default)]
pub struct Quit(Arc<Mutex<bool>>);

impl Quit {
    /// Stops the counter, and keeps it from starting again. Blocks for as long as a start takes.
    pub fn now(&self) {
        let mut quit = self.0.lock().unwrap_or_else(|e| e.into_inner());
        *quit = true;
        #[cfg(windows)]
        etw::stop_active();
    }

    /// Runs `start` unless Ripple is quitting; holds off `now` until it's done.
    #[cfg(any(windows, target_os = "linux"))]
    fn start<T>(&self, start: impl FnOnce() -> T) -> Option<T> {
        let quit = self.0.lock().unwrap_or_else(|e| e.into_inner());
        (!*quit).then(start)
    }

    #[cfg(any(windows, target_os = "linux"))]
    fn done(&self) -> bool { *self.0.lock().unwrap_or_else(|e| e.into_inner()) }
}

/// Match found already watches windows. Wake the idle counter only on changes.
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
/// while off or idle until a setting or foreground change. Call it on a thread of its own.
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
        loop {
            if quit.done() { return source.stop() }
            if kicked.try_iter().any(|change| change == Change::Setting) {
                source.stop();
                (target, counting, denied) = (None, false, false);
            }
            let front = if wake.enabled() && !denied { source.front() } else { None };
            if front != target {
                source.stop();
                if std::mem::take(&mut shown) { on(None) }
                (target, counting) = (front, false);
                if let Some(t) = target {
                    match quit.start(|| source.start(t)) {
                        Some(Ok(())) => counting = true,
                        Some(Err(Refusal::Denied(why))) => { denied = true; refused(why) }
                        Some(Err(Refusal::Failed(why))) => eprintln!("Ripple: could not count frames: {why}"),
                        None => return source.stop(),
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
            if !wake.enabled() || source.front() != target { continue }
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
    /// Anything else, such as a window that just closed: tried again with the next game in front.
    Failed(String),
}

/// A known game, or any Steam game (Proton names its window `steam_app_<id>`).
#[cfg(any(windows, target_os = "linux"))]
fn is_game<S: AsRef<str>>(names: &[S]) -> bool {
    crate::games::game(names).is_some() || names.iter().any(|n| n.as_ref().trim().to_ascii_lowercase().starts_with("steam_app_"))
}

// --- Windows ---

#[cfg(windows)]
mod os {
    use super::{Frames, Rate, Refusal, etw};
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

    /// Which presents a process makes: the API's, else the kernel's (Vulkan, OpenGL).
    #[derive(Default)]
    pub struct Presents {
        pub api: Frames,
        pub kernel: Frames,
    }

    impl Presents {
        /// A DXGI or D3D9 present also reaches the kernel, so a process that makes API presents
        /// is timed by those alone: counting both would count each frame twice.
        pub fn rate(&mut self, now: u64) -> Option<Rate> {
            let kernel = self.kernel.rate(now);
            self.api.rate(now).or(kernel)
        }
    }
}

#[cfg(windows)]
mod etw {
    //! One real-time ETW session, "Ripple FPS", with the present providers on.
    use super::{Refusal, os::Presents};
    use std::sync::{Arc, Mutex};
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_SUCCESS};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::System::Diagnostics::Etw::*;
    use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    use windows_sys::core::GUID;

    const NAME: &str = "Ripple FPS";
    /// Microsoft-Windows-DXGI: Present_Start (42), PresentMultiplaneOverlay_Start (55).
    const DXGI: GUID = GUID::from_u128(0xCA11C036_0102_4A2D_A6AD_F03CFED5D3C9);
    /// Microsoft-Windows-D3D9: Present_Start (1).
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
        presents: Mutex<Presents>,
    }

    /// A running session and the thread that reads it. Dropping it stops both.
    pub struct Session {
        _owner: Owner,
        trace: PROCESSTRACE_HANDLE,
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
            let shared = Arc::new(Shared { pid, frequency, presents: Mutex::default() });
            let mut session = Session { _owner: owner, trace: PROCESSTRACE_HANDLE { Value: u64::MAX }, reader: None, shared };
            for (provider, keywords) in [(DXGI, API_KEYWORD), (D3D9, API_KEYWORD), (DXGKRNL, PRESENT_KEYWORD)] {
                // SAFETY: the session just started; the GUID outlives the call.
                let code = unsafe { EnableTraceEx2(control, &provider, EVENT_CONTROL_CODE_ENABLE_PROVIDER, TRACE_LEVEL_INFORMATION as u8, keywords, 0, 0, std::ptr::null()) };
                if code == ERROR_ACCESS_DENIED { return Err(Refusal::Denied(super::WINDOWS_REFUSAL.into())) }
                if code != ERROR_SUCCESS { return Err(Refusal::Failed(format!("Windows didn't turn on a present provider (error {code})"))) }
            }
            // SAFETY: a zeroed EVENT_TRACE_LOGFILEW is valid; the name and the context outlive the
            // trace: OpenTraceW copies the name, and `shared` lives until `drop` closed the trace.
            unsafe {
                let mut logfile: EVENT_TRACE_LOGFILEW = std::mem::zeroed();
                let mut name = name;
                logfile.LoggerName = name.as_mut_ptr();
                logfile.Anonymous1.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD | PROCESS_TRACE_MODE_RAW_TIMESTAMP;
                logfile.Anonymous2.EventRecordCallback = Some(on_event);
                logfile.Context = Arc::as_ptr(&session.shared) as *mut _;
                session.trace = OpenTraceW(&mut logfile);
            }
            // INVALID_PROCESSTRACE_HANDLE, as 64-bit and as 32-bit Windows spell it.
            if session.trace.Value == u64::MAX || session.trace.Value == u32::MAX as u64 { return Err(Refusal::Failed("Windows didn't open the trace session".into())) }
            let trace = session.trace;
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
            self.shared.presents.lock().unwrap_or_else(|e| e.into_inner()).rate(now)
        }
    }

    impl Drop for Session {
        fn drop(&mut self) {
            stop_active();
            // SAFETY: the handles this session opened; stopping it ends ProcessTrace, closing it
            // frees the trace once the reader is done, after which no callback reads `shared`.
            unsafe {
                if self.trace.Value != u64::MAX { CloseTrace(self.trace); }
            }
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
        let api = (is(DXGI) && matches!(id, 42 | 55)) || (is(D3D9) && id == 1);
        let kernel = is(DXGKRNL) && id == 184;
        if !api && !kernel { return }
        let at = to_ns(header.TimeStamp, shared.frequency);
        let mut presents = shared.presents.lock().unwrap_or_else(|e| e.into_inner());
        if api { presents.api.push(at) } else { presents.kernel.push(at) }
    }
}

// --- Linux ---

#[cfg(target_os = "linux")]
mod os {
    use super::{Frames, Rate, Refusal};
    use std::time::{Duration, Instant};
    use x11rb::connection::{Connection, RequestConnection};
    use x11rb::protocol::Event;
    use x11rb::protocol::damage::{self, ConnectionExt as _};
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

    /// Counts damage to the focused window: one event per frame drawn into it or its children.
    #[derive(Default)]
    pub struct Source {
        display: Option<Display>,
        damage: Option<u32>,
        frames: Frames,
        epoch: Option<Instant>,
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
            if d.conn.extension_information(damage::X11_EXTENSION_NAME).map_err(|e| failed(&e))?.is_none() {
                return Err(Refusal::Denied("This X server has no Damage extension, which the FPS counter reads frames from.".into()));
            }
            d.conn.damage_query_version(1, 1).map_err(|e| failed(&e))?.reply().map_err(|e| failed(&e))?;
            let id = d.conn.generate_id().map_err(|e| failed(&e))?;
            // NonEmpty: one event when the window goes from untouched to drawn on; `sample`
            // clears it after each, so each frame makes one.
            d.conn.damage_create(id, window, damage::ReportLevel::NON_EMPTY).map_err(|e| failed(&e))?.check().map_err(|e| failed(&e))?;
            (self.damage, self.frames, self.epoch) = (Some(id), Frames::default(), Some(Instant::now()));
            Ok(())
        }

        pub fn stop(&mut self) {
            if let (Some(d), Some(id)) = (&self.display, self.damage.take()) {
                // The window may be gone, and its damage with it.
                let _ = d.conn.damage_destroy(id);
                let _ = d.conn.flush();
            }
        }

        /// Reads damage for `period`, then the rate.
        pub fn sample(&mut self, period: Duration) -> Option<Rate> {
            let (d, id, epoch) = (self.display.as_ref()?, self.damage?, self.epoch?);
            let end = Instant::now() + period;
            loop {
                while let Ok(Some(event)) = d.conn.poll_for_event() {
                    if let Event::DamageNotify(e) = event && e.damage == id {
                        self.frames.push(epoch.elapsed().as_nanos() as u64);
                        let _ = d.conn.damage_subtract(id, x11rb::NONE, x11rb::NONE);
                    }
                }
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
            self.frames.rate(epoch.elapsed().as_nanos() as u64)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;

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
