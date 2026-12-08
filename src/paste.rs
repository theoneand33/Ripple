//! Pasting into another app's window: each item goes on the clipboard, then the paste shortcut is
//! pressed for the user, only once the window is confirmed to have the keyboard.
//!
//! - Linux (X11): XTEST, with the key looked up in the current layout. Terminals get Ctrl+Shift+V.
//!   Wayland: never. XTEST reaches only XWayland's windows there, and nothing says dependably
//!   which window has the keyboard.
//! - Windows: `SendInput`. Windows drops it silently for an app running as administrator, so such
//!   a window is refused up front.
//! - macOS: a Cmd+V event, which needs the Accessibility permission; without it nothing is sent,
//!   and Ripple never asks for it by itself.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use rune::{ClipboardContent, ClipboardOffer};

use crate::platform::{self, WindowId};

/// How often a wait looks again.
const STEP: Duration = Duration::from_millis(10);
/// How long the window may take to get the keyboard back, and the user to let go of the keys.
const READY: Duration = Duration::from_millis(1000);
/// Between a copy and its paste: clipboard managers read each new copy at once, and their read
/// mustn't pass for the window's.
const MANAGERS: Duration = Duration::from_millis(80);
/// How long a window gets to read the clipboard before its content may change. On X11 its read
/// shows (the bytes are made when asked for), and this is only the limit. Windows and macOS hold
/// the bytes themselves and tell no one who reads them, so there it is always waited out: apps
/// read within a few tens of ms of the shortcut, and this leaves a slow one ten times that.
const READ: Duration = Duration::from_millis(if cfg!(target_os = "linux") { 1500 } else { 500 });

/// A window that can be pasted into.
pub struct Target {
    window: WindowId,
    /// Pastes with Ctrl+Shift+V, as terminals do.
    shift: bool,
}

/// How many items were pasted, and why the rest were not.
#[derive(Debug, PartialEq)]
pub struct Outcome {
    pub pasted: usize,
    pub stopped: Option<Stop>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Stop {
    /// The window didn't have the keyboard, or lost it.
    Focus,
    /// The user kept a key down.
    Keys,
    /// Nothing read the clipboard after the shortcut (X11 only; elsewhere it can't be known).
    Unread,
    /// Something else was copied meanwhile.
    Replaced,
    /// The clipboard refused the item.
    Clipboard,
}

impl Stop {
    pub fn reason(self) -> &'static str {
        match self {
            Stop::Focus => "the window lost focus",
            Stop::Keys => "a key was held down",
            Stop::Unread => "the window didn't take it",
            Stop::Replaced => "something else was copied",
            Stop::Clipboard => "the clipboard refused it",
        }
    }
}

/// Whether this session lets Ripple paste at all.
pub fn possible() -> bool {
    #[cfg(target_os = "linux")]
    { !crate::system::wayland_session() }
    #[cfg(not(target_os = "linux"))]
    { true }
}

impl Target {
    /// `window` if Ripple can paste into it, else what to tell the user.
    pub fn of(window: Option<WindowId>) -> Result<Target, String> {
        if !possible() { return Err(format!("Press {} to paste", keys(false))) }
        let window = window.filter(|w| !ours(*w)).ok_or("No window to paste into")?;
        #[cfg(target_os = "macos")]
        {
            #[link(name = "ApplicationServices", kind = "framework")]
            unsafe extern "C" { fn AXIsProcessTrusted() -> u8; }
            // SAFETY: no arguments; it only reads the permission, without asking for it.
            if unsafe { AXIsProcessTrusted() } == 0 { return Err("To paste from here, allow Ripple in System Settings, Privacy & Security, Accessibility".into()) }
            Ok(Target { window, shift: false })
        }
        #[cfg(not(target_os = "macos"))]
        {
            #[cfg(windows)]
            if outranks_us(window) { return Err("That app runs as administrator. Press Ctrl+V there to paste".into()) }
            match shifted(&class(window)) {
                Some(shift) => Ok(Target { window, shift }),
                None => Err("That app has its own paste keys".into()),
            }
        }
    }

    /// The shortcut the window pastes with.
    pub fn keys(&self) -> &'static str { keys(self.shift) }

    /// Pastes `items` one after another, with nothing between them, stopping when the window
    /// loses the keyboard. The last one tried stays on the clipboard. Blocks; call it off the UI thread.
    pub fn paste(&self, items: &[ClipboardContent]) -> Outcome {
        match Screen::new(self) {
            Some(mut screen) => run(&mut screen, items),
            None => Outcome { pasted: 0, stopped: Some(match copy(&items[0]) { Ok(_) => Stop::Focus, Err(stop) => stop }) },
        }
    }
}

fn keys(shift: bool) -> &'static str { if cfg!(target_os = "macos") { "⌘V" } else if shift { "Ctrl+Shift+V" } else { "Ctrl+V" } }

/// Whether the app of this class (Linux) or program (Windows) pastes with Shift held too. None for
/// one where both shortcuts do something else: xterm and PuTTY don't paste the clipboard by them,
/// Emacs scrolls and Vim selects a block.
#[cfg(not(target_os = "macos"))]
fn shifted(class: &[String]) -> Option<bool> {
    const OWN: [&str; 10] = ["xterm", "uxterm", "urxvt", "rxvt", "mintty", "putty", "emacs", "gvim", "eterm", "mlterm"];
    // Besides every class with "terminal" in it.
    const SHIFT: [&str; 27] = ["alacritty", "kitty", "konsole", "org.kde.konsole", "yakuake", "terminator", "tilix", "guake", "tilda", "terminology", "kgx", "org.gnome.console",
        "ptyxis", "org.gnome.ptyxis", "st", "st-256color", "wezterm", "wezterm-gui", "org.wezfurlong.wezterm", "ghostty", "com.mitchellh.ghostty", "sakura", "hyper", "tabby", "rio", "contour", "cool-retro-term"];
    let is = |list: &[&str]| class.iter().any(|c| list.contains(&c.to_lowercase().as_str()));
    if is(&OWN) { return None }
    Some(is(&SHIFT) || class.iter().any(|c| c.to_lowercase().contains("terminal")))
}

/// An item on the clipboard.
struct Copied {
    /// How often its bytes were asked for.
    reads: Arc<AtomicUsize>,
    /// Another copy took its place.
    lost: Arc<AtomicBool>,
    len: usize,
}

impl Copied {
    fn reads(&self) -> usize { self.reads.load(Ordering::SeqCst) }
    fn lost(&self) -> bool { self.lost.load(Ordering::SeqCst) }
}

fn copy(item: &ClipboardContent) -> Result<Copied, Stop> {
    let (bytes, mimes): (Arc<[u8]>, &[&str]) = match item.image() {
        Some(image) => (image.png().into(), &["image/png"]),
        None => (item.text().as_bytes().into(), &["text/plain;charset=utf-8", "text/plain"]),
    };
    let copied = Copied { reads: Arc::default(), lost: Arc::default(), len: bytes.len() };
    let lost = copied.lost.clone();
    let offer = mimes.iter().fold(ClipboardOffer::new(), |offer, mime| {
        let (bytes, reads) = (bytes.clone(), copied.reads.clone());
        offer.mime_lazy(*mime, move || { reads.fetch_add(1, Ordering::SeqCst); Some(bytes.to_vec()) })
    });
    rune::clipboard::clipboard_write_formats(offer.on_lost(move || lost.store(true, Ordering::SeqCst))).map_err(|e| { eprintln!("Ripple: could not copy: {e}"); Stop::Clipboard })?;
    Ok(copied)
}

/// What a run acts on: the real clipboard and target window, or a test's.
trait Desk {
    fn copy(&mut self, item: &ClipboardContent) -> Result<Copied, Stop>;
    /// The target has the keyboard.
    fn focused(&mut self) -> bool;
    /// No key is down that would change the shortcut, or go on repeating into the target.
    fn keys_up(&mut self) -> bool;
    /// Presses the paste shortcut, unless the target just lost the keyboard.
    fn press(&mut self) -> bool;
    fn sleep(&mut self, time: Duration);

    /// Waits until `done`, at most `limit`; whether it came.
    fn until(&mut self, limit: Duration, mut done: impl FnMut(&mut Self) -> bool) -> bool where Self: Sized {
        let mut waited = Duration::ZERO;
        loop {
            if done(self) { return true }
            if waited >= limit { return false }
            self.sleep(STEP);
            waited += STEP;
        }
    }
}

fn run(desk: &mut impl Desk, items: &[ClipboardContent]) -> Outcome {
    let mut last: Option<Copied> = None;
    for (i, item) in items.iter().enumerate() {
        // Not over what the user just copied.
        let step = if last.as_ref().is_some_and(Copied::lost) { Err(Stop::Replaced) } else { one(desk, item, i == 0) };
        match step {
            Ok(copied) => last = Some(copied),
            Err(stop) => return Outcome { pasted: i, stopped: Some(stop) },
        }
    }
    Outcome { pasted: items.len(), stopped: None }
}

/// Copies and pastes one item. Only the first waits for focus: the Island is just handing it back.
fn one(desk: &mut impl Desk, item: &ClipboardContent, first: bool) -> Result<Copied, Stop> {
    let copied = desk.copy(item)?;
    desk.sleep(MANAGERS);
    if !desk.until(if first { READY } else { Duration::ZERO }, |d| d.focused()) { return Err(Stop::Focus) }
    // Losing focus ends this wait too: `press` then refuses.
    if !desk.until(READY, |d| d.keys_up() || !d.focused()) { return Err(Stop::Keys) }
    if copied.lost() { return Err(Stop::Replaced) }
    let before = copied.reads();
    if !desk.press() { return Err(Stop::Focus) }
    if desk.until(READ, |_| copied.reads() > before || copied.lost()) {
        // A big item goes over in pieces after the read starts, and the next copy would cut it short.
        desk.sleep(Duration::from_millis(100 + (copied.len / 10_000) as u64));
    } else if copied.reads() == 0 { return Err(Stop::Unread) }
    // Read before but not since: a program that fetched the copy ahead (a virtual machine's, a
    // remote desktop's) pastes what it has, and the whole of `READ` was waited out for it.
    Ok(copied)
}

// --- Linux (X11) ---

/// The window is Ripple's own: the Island or Settings.
#[cfg(target_os = "linux")]
pub fn ours(window: WindowId) -> bool {
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt};
    let WindowId::X11(id) = window else { return false };
    let pid = || -> Result<Option<u32>, Box<dyn std::error::Error>> {
        let (conn, _) = x11rb::connect(None)?;
        let atom = conn.intern_atom(false, b"_NET_WM_PID")?.reply()?.atom;
        let reply = conn.get_property(false, id, atom, AtomEnum::CARDINAL, 0, 1)?.reply()?;
        Ok(reply.value32().and_then(|mut v| v.next()))
    };
    pid().ok().flatten() == Some(std::process::id())
}

/// The window's two class names, without its title, which can be anything.
#[cfg(target_os = "linux")]
fn class(window: WindowId) -> Vec<String> {
    let WindowId::X11(id) = window else { return Vec::new() };
    let Ok((conn, _)) = x11rb::connect(None) else { return Vec::new() };
    platform::x11_names(&conn, id).map(|names| names.into_iter().take(2).collect()).unwrap_or_default()
}

#[cfg(target_os = "linux")]
struct Screen {
    conn: x11rb::rust_connection::RustConnection,
    root: u32,
    window: u32,
    shift: bool,
}

#[cfg(target_os = "linux")]
impl Screen {
    fn new(target: &Target) -> Option<Screen> {
        use x11rb::connection::Connection;
        let WindowId::X11(window) = target.window else { return None };
        let (conn, screen) = x11rb::connect(None).ok()?;
        let root = conn.setup().roots.get(screen)?.root;
        Some(Screen { conn, root, window, shift: target.shift })
    }

    /// Where the X server sends keys now is the target, or a window inside it. Not
    /// `_NET_ACTIVE_WINDOW`: the window manager only writes that beside the real change.
    fn has_focus(&self) -> Result<bool, Box<dyn std::error::Error>> {
        use x11rb::protocol::xproto::ConnectionExt;
        let mut at = self.conn.get_input_focus()?.reply()?.focus;
        // 0 is no focus, 1 whatever is under the pointer.
        while at > 1 && at != self.root {
            if at == self.window { return Ok(true) }
            at = self.conn.query_tree(at)?.reply()?.parent;
        }
        Ok(false)
    }

    fn try_press(&self) -> Result<bool, Box<dyn std::error::Error>> {
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::{ConnectionExt, KEY_PRESS_EVENT, KEY_RELEASE_EVENT};
        use x11rb::protocol::xtest::ConnectionExt as _;
        self.conn.xtest_get_version(2, 2)?.reply()?;
        let (min, max) = (self.conn.setup().min_keycode, self.conn.setup().max_keycode);
        let map = self.conn.get_keyboard_mapping(min, max - min + 1)?.reply()?;
        // XKB puts the layout in use in bits 13 and 14 of the state.
        let layout = usize::from(u16::from(self.conn.query_pointer(self.root)?.reply()?.mask) >> 13 & 3);
        let code = |sym| keycode(&map.keysyms, usize::from(map.keysyms_per_keycode), min, sym, layout);
        // Control_L, Shift_L, v.
        let Some((ctrl, shift, v)) = (|| Some((code(0xffe3)?, code(0xffe1)?, code(0x76)?)))() else { return Err("the keyboard layout has no V".into()) };
        let keys: &[u8] = if self.shift { &[ctrl, shift, v] } else { &[ctrl, v] };
        // With the server held, focus can't move between the check and the keys. Closing the
        // connection, which an error does, lets go of it too.
        self.conn.grab_server()?;
        let focused = self.has_focus()?;
        if focused {
            for key in keys { self.conn.xtest_fake_input(KEY_PRESS_EVENT, *key, 0, x11rb::NONE, 0, 0, 0)?; }
            for key in keys.iter().rev() { self.conn.xtest_fake_input(KEY_RELEASE_EVENT, *key, 0, x11rb::NONE, 0, 0, 0)?; }
        }
        self.conn.ungrab_server()?;
        self.conn.get_input_focus()?.reply()?;
        Ok(focused)
    }
}

/// The key that types `sym` unshifted: in the layout in use, else in the first two, where apps
/// look for a shortcut's letter when the layout in use (Cyrillic, say) has none.
#[cfg(target_os = "linux")]
fn keycode(map: &[u32], per: usize, min: u8, sym: u32, layout: usize) -> Option<u8> {
    // The core keymap lists the first two layouts as columns 0-1 and 2-3.
    let columns = [if layout < 2 { layout * 2 } else { 0 }, 0, 2];
    columns.into_iter().filter(|c| *c < per).find_map(|c| map.chunks_exact(per).position(|key| key[c] == sym)).map(|i| min + i as u8)
}

#[cfg(target_os = "linux")]
impl Desk for Screen {
    fn copy(&mut self, item: &ClipboardContent) -> Result<Copied, Stop> { copy(item) }
    fn focused(&mut self) -> bool { self.has_focus().unwrap_or(false) }
    fn keys_up(&mut self) -> bool {
        use x11rb::protocol::xproto::ConnectionExt;
        self.conn.query_keymap().ok().and_then(|c| c.reply().ok()).is_some_and(|r| r.keys.iter().all(|k| *k == 0))
    }
    fn press(&mut self) -> bool { self.try_press().unwrap_or_else(|e| { eprintln!("Ripple: could not paste: {e}"); false }) }
    fn sleep(&mut self, time: Duration) { std::thread::sleep(time) }
}

// --- Windows ---

#[cfg(windows)]
fn pid(window: WindowId) -> u32 {
    let WindowId::Hwnd(hwnd) = window;
    let mut pid = 0;
    // SAFETY: a valid out pointer; a stale window leaves it 0.
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(hwnd as _, &mut pid) };
    pid
}

/// The window is Ripple's own: the Island or Settings.
#[cfg(windows)]
pub fn ours(window: WindowId) -> bool { pid(window) == std::process::id() }

/// The program's name, without the window's title, which can be anything.
#[cfg(windows)]
fn class(window: WindowId) -> Vec<String> {
    let WindowId::Hwnd(hwnd) = window;
    platform::window_names(hwnd).into_iter().take(1).collect()
}

/// The window's app has a higher integrity level than Ripple (run as administrator): Windows then
/// drops the keys, and `SendInput` still reports them sent. One that can't be asked counts as higher.
#[cfg(windows)]
fn outranks_us(window: WindowId) -> bool {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows_sys::Win32::Foundation::CloseHandle;
    // SAFETY: the opened process handle is checked and closed; our own is a constant that needs no closing.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid(window));
        if process.is_null() { return true }
        let theirs = integrity(process);
        CloseHandle(process);
        match (theirs, integrity(GetCurrentProcess())) { (Some(theirs), Some(own)) => theirs > own, _ => true }
    }
}

/// A process's integrity level: the last part of its token's label.
///
/// # Safety
/// `process` is a live process handle.
#[cfg(windows)]
unsafe fn integrity(process: windows_sys::Win32::Foundation::HANDLE) -> Option<u32> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Security::{GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenIntegrityLevel};
    use windows_sys::Win32::System::Threading::OpenProcessToken;
    // Aligned for the label, with room for the SID behind it.
    let mut buf = [0u64; 16];
    // SAFETY: a sized, aligned buffer with its length; the label's SID points into it and is read
    // only when the call filled it. The token is closed.
    unsafe {
        let mut token = std::ptr::null_mut();
        if OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 { return None }
        let mut len = 0;
        let ok = GetTokenInformation(token, TokenIntegrityLevel, buf.as_mut_ptr().cast(), size_of_val(&buf) as u32, &mut len) != 0;
        CloseHandle(token);
        if !ok { return None }
        let sid = (*buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        Some(*GetSidSubAuthority(sid, u32::from((*GetSidSubAuthorityCount(sid)).checked_sub(1)?)))
    }
}

#[cfg(windows)]
struct Screen { window: WindowId, shift: bool }

#[cfg(windows)]
impl Screen {
    fn new(target: &Target) -> Option<Screen> { Some(Screen { window: target.window, shift: target.shift }) }
}

#[cfg(windows)]
impl Desk for Screen {
    fn copy(&mut self, item: &ClipboardContent) -> Result<Copied, Stop> { copy(item) }
    fn focused(&mut self) -> bool { platform::focused_window() == Some(self.window) }
    fn keys_up(&mut self) -> bool {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RETURN, VK_RWIN, VK_SHIFT, VK_SPACE};
        // SAFETY: plain virtual-key queries. Enter and Space are what presses a row from the keyboard.
        [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN, VK_RETURN, VK_SPACE].into_iter().all(|key| unsafe { GetAsyncKeyState(i32::from(key)) } >= 0)
    }
    fn press(&mut self) -> bool {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VK_CONTROL, VK_SHIFT, VK_V};
        let keys: &[u16] = if self.shift { &[VK_CONTROL, VK_SHIFT, VK_V] } else { &[VK_CONTROL, VK_V] };
        let key = |vk: &u16, flags| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: *vk, wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 } } };
        let inputs: Vec<INPUT> = keys.iter().map(|k| key(k, 0)).chain(keys.iter().rev().map(|k| key(k, KEYEVENTF_KEYUP))).collect();
        // SAFETY: an array of INPUTs with its count and element size.
        self.focused() && unsafe { SendInput(inputs.len() as u32, inputs.as_ptr(), size_of::<INPUT>() as i32) } == inputs.len() as u32
    }
    fn sleep(&mut self, time: Duration) { std::thread::sleep(time) }
}

// --- macOS ---

/// Ripple itself is the app.
#[cfg(target_os = "macos")]
pub fn ours(window: WindowId) -> bool {
    let WindowId::App(pid) = window;
    u32::try_from(pid) == Ok(std::process::id())
}

#[cfg(target_os = "macos")]
struct Screen { window: WindowId }

#[cfg(target_os = "macos")]
impl Screen {
    fn new(target: &Target) -> Option<Screen> { Some(Screen { window: target.window }) }
}

#[cfg(target_os = "macos")]
impl Desk for Screen {
    fn copy(&mut self, item: &ClipboardContent) -> Result<Copied, Stop> { copy(item) }
    fn focused(&mut self) -> bool { platform::focused_window() == Some(self.window) }
    fn keys_up(&mut self) -> bool {
        #[link(name = "CoreGraphics", kind = "framework")]
        unsafe extern "C" { fn CGEventSourceKeyState(state: i32, key: u16) -> bool; }
        // Cmd, Shift, Option and Control on both sides, Fn; then Return, Enter and Space, which press a row from the keyboard.
        // SAFETY: plain key queries on the hardware's state (1).
        [55, 54, 56, 60, 58, 61, 59, 62, 63, 36, 76, 49].into_iter().all(|key| !unsafe { CGEventSourceKeyState(1, key) })
    }
    fn press(&mut self) -> bool {
        use std::ffi::c_void;
        #[link(name = "CoreGraphics", kind = "framework")]
        unsafe extern "C" {
            fn CGEventCreateKeyboardEvent(source: *const c_void, key: u16, down: bool) -> *mut c_void;
            fn CGEventSetFlags(event: *mut c_void, flags: u64);
            fn CGEventKeyboardGetUnicodeString(event: *mut c_void, max: usize, len: *mut usize, text: *mut u16);
            fn CGEventPost(tap: u32, event: *mut c_void);
        }
        #[link(name = "CoreFoundation", kind = "framework")]
        unsafe extern "C" { fn CFRelease(object: *const c_void); }
        // Command, and the bit for its left key, which some apps look for.
        const COMMAND: u64 = 0x10_0000 | 0x8;
        let event = |key: u16, down: bool| {
            // SAFETY: a null source is the default one; a null event is passed over by every caller.
            unsafe {
                let event = CGEventCreateKeyboardEvent(std::ptr::null(), key, down);
                if !event.is_null() { CGEventSetFlags(event, COMMAND) }
                event
            }
        };
        // Key codes are places on the keyboard: V is elsewhere on Dvorak. Layouts without one use the US place, 9.
        let types_v = |key: &u16| {
            let event = event(*key, true);
            if event.is_null() { return false }
            let (mut len, mut text) = (0, [0u16; 4]);
            // SAFETY: a live event, released here, and a buffer with its length.
            unsafe { CGEventKeyboardGetUnicodeString(event, text.len(), &mut len, text.as_mut_ptr()); CFRelease(event) }
            len == 1 && text[0] == u16::from(b'v')
        };
        let key = std::iter::once(9).chain(0..128).find(types_v).unwrap_or(9);
        let (down, up) = (event(key, true), event(key, false));
        let ready = !down.is_null() && !up.is_null() && self.focused();
        for event in [down, up] {
            // SAFETY: each live event is posted to the session (1) at most once, then released.
            if !event.is_null() { unsafe { if ready { CGEventPost(1, event) } CFRelease(event) } }
        }
        ready
    }
    fn sleep(&mut self, time: Duration) { std::thread::sleep(time) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A desk whose window reads each paste `reads_after` later, with events at set times.
    struct Fake {
        now: u64,
        /// When the target has the keyboard, from and until.
        focus: (u64, u64),
        keys_up_at: u64,
        /// None: it never reads.
        reads_after: Option<u64>,
        /// A clipboard manager reads each copy at once.
        manager: bool,
        /// When something else is copied.
        replaced_at: u64,
        board: Option<(String, Copied)>,
        read_at: Option<u64>,
        pasted: Vec<String>,
        presses: usize,
    }

    impl Fake {
        fn new() -> Fake { Fake { now: 0, focus: (0, u64::MAX), keys_up_at: 0, reads_after: Some(50), manager: false, replaced_at: u64::MAX, board: None, read_at: None, pasted: Vec::new(), presses: 0 } }
        fn run(&mut self, items: &[&str]) -> Outcome { run(self, &items.iter().map(|t| ClipboardContent::new(*t)).collect::<Vec<_>>()) }
        fn on_board(&self) -> &str { self.board.as_ref().map_or("", |b| &b.0) }
    }

    impl Desk for Fake {
        fn copy(&mut self, item: &ClipboardContent) -> Result<Copied, Stop> {
            let copied = || Copied { reads: Arc::default(), lost: Arc::default(), len: item.text().len() };
            let (kept, given) = (copied(), copied());
            let kept = Copied { reads: given.reads.clone(), lost: given.lost.clone(), ..kept };
            if self.manager { kept.reads.fetch_add(1, Ordering::SeqCst); }
            self.board = Some((item.text().into(), kept));
            Ok(given)
        }
        fn focused(&mut self) -> bool { (self.focus.0..self.focus.1).contains(&self.now) }
        fn keys_up(&mut self) -> bool { self.now >= self.keys_up_at }
        fn press(&mut self) -> bool {
            if !self.focused() { return false }
            assert!(self.keys_up());
            self.presses += 1;
            self.read_at = self.reads_after.map(|ms| self.now + ms);
            true
        }
        fn sleep(&mut self, time: Duration) {
            self.now += time.as_millis() as u64;
            let Some((text, copied)) = &self.board else { return };
            // The target pastes what the clipboard holds when it reads, not when the keys came.
            if self.read_at.is_some_and(|at| self.now >= at) { self.read_at = None; self.pasted.push(text.clone()); copied.reads.fetch_add(1, Ordering::SeqCst); }
            if self.now >= self.replaced_at { self.replaced_at = u64::MAX; copied.lost.store(true, Ordering::SeqCst); self.board = None }
        }
    }

    #[test]
    fn items_arrive_in_order_and_the_last_stays_copied() {
        let slow = READ.as_millis() as u64 * 3 / 5;
        for (reads_after, manager) in [(0, false), (50, false), (slow, false), (50, true), (slow, true)] {
            let mut desk = Fake { reads_after: Some(reads_after), manager, focus: (300, u64::MAX), keys_up_at: 400, ..Fake::new() };
            assert_eq!(desk.run(&["a", "b", "c"]), Outcome { pasted: 3, stopped: None });
            assert_eq!((desk.pasted.join(""), desk.on_board()), ("abc".into(), "c"), "a read {reads_after} ms after the keys");
        }
    }

    #[test]
    fn no_key_goes_to_a_window_without_focus() {
        let mut desk = Fake { focus: (u64::MAX, u64::MAX), ..Fake::new() };
        assert_eq!(desk.run(&["a"]), Outcome { pasted: 0, stopped: Some(Stop::Focus) });
        assert_eq!((desk.presses, desk.on_board()), (0, "a"), "copied all the same");
        // Focus leaves after the first paste, and the run neither waits for it nor takes it back.
        let mut desk = Fake { focus: (0, 200), ..Fake::new() };
        assert_eq!(desk.run(&["a", "b", "c"]), Outcome { pasted: 1, stopped: Some(Stop::Focus) });
        assert_eq!((desk.presses, desk.pasted.join(""), desk.on_board()), (1, "a".into(), "b"));
    }

    #[test]
    fn a_key_held_too_long_ends_it() {
        let mut desk = Fake { keys_up_at: 60_000, ..Fake::new() };
        assert_eq!(desk.run(&["a"]), Outcome { pasted: 0, stopped: Some(Stop::Keys) });
        assert_eq!(desk.presses, 0);
    }

    #[test]
    fn a_paste_nobody_read_ends_it() {
        let mut desk = Fake { reads_after: None, ..Fake::new() };
        assert_eq!(desk.run(&["a", "b"]), Outcome { pasted: 0, stopped: Some(Stop::Unread) });
        assert_eq!((desk.presses, desk.on_board()), (1, "a"));
    }

    #[test]
    fn the_users_own_copy_is_never_written_over_or_pasted() {
        // Before the first keys, and between two items.
        for (at, pasted) in [(10, 0), (150, 1)] {
            let mut desk = Fake { replaced_at: at, ..Fake::new() };
            assert_eq!(desk.run(&["a", "b"]), Outcome { pasted, stopped: Some(Stop::Replaced) });
            assert_eq!((desk.presses, desk.on_board()), (pasted, ""));
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn terminals_paste_with_shift_and_some_apps_not_at_all() {
        let of = |names: &[&str]| shifted(&names.iter().map(|n| n.to_string()).collect::<Vec<_>>());
        assert_eq!(of(&["Navigator", "firefox"]), Some(false));
        assert_eq!(of(&[]), Some(false));
        assert_eq!(of(&["gnome-terminal-server", "Gnome-terminal"]), Some(true));
        assert_eq!(of(&["kitty", "kitty"]), Some(true));
        assert_eq!(of(&["xterm", "XTerm"]), None);
        assert_eq!(of(&["emacs", "Emacs"]), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_key_comes_from_the_layout_in_use() {
        // Four columns: layout 1 plain and shifted, then layout 2. Keys 8, 9 and 10.
        let (v, m) = (0x76, 0x6cd);
        let dvorak_then_us = [[0x6b, 0, v, 0], [v, 0, 0x2e, 0], [0xffe3, 0, 0, 0]].concat();
        assert_eq!(keycode(&dvorak_then_us, 4, 8, v, 0), Some(9));
        assert_eq!(keycode(&dvorak_then_us, 4, 8, v, 1), Some(8));
        assert_eq!(keycode(&dvorak_then_us, 4, 8, 0xffe3, 1), Some(10), "a key only the first layout lists");
        let russian_then_us = [[m, 0, v, 0], [0x20, 0, 0x20, 0]].concat();
        assert_eq!(keycode(&russian_then_us, 4, 8, v, 0), Some(8), "no V in the layout in use");
        assert_eq!(keycode(&[m, 0], 2, 8, v, 0), None);
    }

    #[test]
    fn with_no_window_there_is_nothing_to_paste_into() {
        let why = if possible() { "No window to paste into" } else { "Press Ctrl+V to paste" };
        assert_eq!(Target::of(None).err().as_deref(), Some(why));
    }
}
