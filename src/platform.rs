//! The displays, and click-through around the Island. Its window is a transparent rectangle larger than the
//! Island; only the Island itself may take the pointer, so clicks beside it reach the
//! windows underneath.
//!
//! - Linux (X11): the window's input shape is set to the Island's shapes, rounded corners
//!   included. The X server then routes the pointer itself; nothing polls. Without a compositing
//!   manager X can't draw a transparent window (it shows black), so the window's bounding shape
//!   is cut to the same shapes.
//! - Windows and macOS: the whole window ignores the mouse while the pointer is outside the
//!   shapes' bounding rect, checked about 30 times a second.

use rune::{Display, DisplayTarget, Tx, WindowHandle};

/// One display as the window factory saw it at startup.
#[derive(Clone, Debug)]
pub struct Screen {
    pub name: String,
    pub target: DisplayTarget,
    /// Size in points.
    pub size: (f32, f32),
    pub scale: f32,
    /// Top-left in the OS's global space: points on macOS, pixels elsewhere.
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    pub origin: (f64, f64),
    /// Top-left as the window factory places windows, in pixels.
    pub position: (i32, i32),
    pub primary: bool,
}

impl Screen {
    pub fn all(displays: &[Display]) -> Vec<Screen> {
        displays.iter().enumerate().map(|(i, d)| {
            let scale = d.scale.max(0.1) as f32;
            let bounds = d.native_bounds();
            Screen {
                name: d.name.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| format!("Display {}", i + 1)),
                target: d.id.clone().map_or(DisplayTarget::Primary, DisplayTarget::Id),
                size: (d.size.0 as f32 / scale, d.size.1 as f32 / scale),
                scale,
                origin: (bounds[0], bounds[1]),
                position: d.position,
                primary: d.primary,
            }
        }).collect()
    }
}

/// A rect `[x, y, w, h]` with rounded corners, radii top-left, top-right, bottom-right,
/// bottom-left (the order of Rune's `corners`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Rounded {
    pub rect: [f32; 4],
    pub radii: [f32; 4],
}

impl Rounded {
    pub fn square(rect: [f32; 4]) -> Rounded { Rounded { rect, radii: [0.0; 4] } }

    /// `mx` wider on each side and `my` taller. Rounded corners stay concentric: they grow by the
    /// smaller margin, so a capsule stays a capsule. Square ones stay square.
    pub fn grow(self, mx: f32, my: f32) -> Rounded {
        let [x, y, w, h] = self.rect;
        let m = mx.min(my);
        Rounded { rect: [x - mx, y - my, w + 2.0 * mx, h + 2.0 * my], radii: self.radii.map(|r| if r > 0.0 { r + m } else { 0.0 }) }
    }

    pub fn scaled(self, k: f32) -> Rounded { Rounded { rect: self.rect.map(|v| v * k), radii: self.radii.map(|r| r * k) } }

    /// The pixels of row `y` it covers, `[start, end)`. A pixel is in when its centre is.
    #[cfg(target_os = "linux")]
    fn row(&self, y: i32) -> Option<(i32, i32)> {
        let [x0, y0, w, h] = self.rect;
        let cy = y as f32 + 0.5;
        if w <= 0.0 || cy < y0 || cy >= y0 + h { return None }
        // As CSS does for oversized radii, roughly: no corner past half the shorter side.
        let [tl, tr, br, bl] = self.radii.map(|r| r.clamp(0.0, w.min(h) / 2.0));
        // How far a corner of radius `r` cuts in, `d` points from its straight edge's end.
        let cut = |r: f32, d: f32| if d < r { r - (r * r - (r - d) * (r - d)).max(0.0).sqrt() } else { 0.0 };
        let (from_top, from_bottom) = (cy - y0, y0 + h - cy);
        let left = cut(tl, from_top).max(cut(bl, from_bottom));
        let right = cut(tr, from_top).max(cut(br, from_bottom));
        let (start, end) = ((x0 + left - 0.5).ceil() as i32, (x0 + w - right - 0.5).ceil() as i32);
        (end > start).then_some((start, end))
    }
}

/// The pixels `shapes` cover, as rects `[x, y, w, h]`: each row's runs, with neighbouring rows
/// that have the same runs merged into one band. Sorted by y, then x.
#[cfg(target_os = "linux")]
fn mask(shapes: &[Rounded]) -> Vec<[i32; 4]> {
    let top = shapes.iter().map(|s| s.rect[1].floor() as i32).min().unwrap_or(0);
    let bottom = shapes.iter().map(|s| (s.rect[1] + s.rect[3]).ceil() as i32).max().unwrap_or(0);
    let mut bands: Vec<(i32, i32, Vec<(i32, i32)>)> = Vec::new();
    for y in top..bottom {
        let mut spans: Vec<(i32, i32)> = shapes.iter().filter_map(|s| s.row(y)).collect();
        spans.sort_unstable();
        let mut runs: Vec<(i32, i32)> = Vec::with_capacity(spans.len());
        for (a, b) in spans {
            match runs.last_mut() {
                Some(last) if a <= last.1 => last.1 = last.1.max(b),
                _ => runs.push((a, b)),
            }
        }
        match bands.last_mut() {
            Some((at, height, last)) if *at + *height == y && *last == runs => *height += 1,
            _ if !runs.is_empty() => bands.push((y, 1, runs)),
            _ => {}
        }
    }
    bands.into_iter().flat_map(|(y, h, runs)| runs.into_iter().map(move |(a, b)| [a, y, b - a, h])).collect()
}

/// How far around the Island, in points, a file drag held down elsewhere reaches it (Windows).
pub const DROP_NEAR: f32 = 40.0;

#[derive(Default)]
pub struct Passthrough {
    window: Option<WindowHandle>,
    /// The region last applied, in device pixels inside the window: the mask on Linux, the bounding rect elsewhere.
    applied: Option<Vec<[i32; 4]>>,
    #[cfg(target_os = "linux")]
    /// The X connection and its screen's `_NET_WM_CM_Sn` atom, owned while a compositor runs.
    x11: Option<(x11rb::rust_connection::RustConnection, u32)>,
    #[cfg(target_os = "linux")]
    /// Whether a compositor ran when `applied` was set.
    composited: bool,
    #[cfg(not(target_os = "linux"))]
    through: Option<bool>,
}

impl Passthrough {
    /// Resizes the window, in points.
    pub fn resize(&self, size: (f32, f32)) {
        if let Some(w) = &self.window { w.resize_instant(size) }
    }

    pub fn window(&self) -> Option<&WindowHandle> { self.window.as_ref() }

    /// A new native window: whatever was applied to the old one is gone.
    pub fn set_window(&mut self, window: WindowHandle) {
        self.window = Some(window);
        self.applied = None;
        #[cfg(not(target_os = "linux"))]
        { self.through = None; }
    }

    /// Makes `shapes` (points inside the window) the only part of the window that takes the
    /// pointer. `window_at` is the window's top-left on `screen`, in points. Call it before
    /// every frame; it does nothing while nothing changed.
    pub fn sync(&mut self, shapes: &[Rounded], window_at: (f32, f32), screen: &Screen, tx: &mut Tx) {
        let Some(window) = &self.window else { return };
        let scale = screen.scale;
        #[cfg(target_os = "linux")]
        {
            let _ = (window_at, tx);
            if self.x11.is_none() { self.x11 = connect() }
            let Some((conn, cm)) = &self.x11 else { return };
            // Checked every frame, not only on a change, as a compositor can start or stop while idle.
            let Ok(composited) = composited(conn, *cm) else { return };
            let scaled: Vec<Rounded> = shapes.iter().map(|s| s.scaled(scale)).collect();
            let px = mask(&scaled);
            if self.applied.as_ref() == Some(&px) && self.composited == composited { return }
            let Ok(Some(id)) = window.with_raw_handle(x11_window) else { return };
            if set_shape(conn, id, &px, composited).is_ok() { (self.applied, self.composited) = (Some(px), composited) }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let (l, t) = shapes.iter().fold((f32::MAX, f32::MAX), |(l, t), s| (l.min(s.rect[0]), t.min(s.rect[1])));
            let (r, b) = shapes.iter().fold((f32::MIN, f32::MIN), |(r, b), s| (r.max(s.rect[0] + s.rect[2]), b.max(s.rect[1] + s.rect[3])));
            let region = if shapes.is_empty() { [0.0; 4] } else { [l, t, r - l, b - t] };
            self.applied = Some(vec![region.map(|v| (v * scale).round() as i32)]);
            // The OS's global space is points on macOS and pixels on Windows.
            let unit = if cfg!(target_os = "macos") { 1.0 } else { f64::from(scale) };
            // A press held from elsewhere (maybe a file drag) takes no click here, so the window
            // may take the pointer near the Island too; its drop then lands on `drop-near`.
            let near = if cfg!(windows) && button_held() { DROP_NEAR } else { 0.0 };
            let left = screen.origin.0 + f64::from(window_at.0 + region[0] - near) * unit;
            let top = screen.origin.1 + f64::from(window_at.1 + region[1] - near) * unit;
            let (width, height) = (f64::from(region[2] + 2.0 * near) * unit, f64::from(region[3] + 2.0 * near) * unit);
            if let Some((x, y)) = pointer() {
                let inside = x >= left && y >= top && x < left + width && y < top + height;
                if self.through != Some(!inside) && window.set_click_through(!inside).is_ok() { self.through = Some(!inside) }
            }
            tx.wake_after(std::time::Duration::from_millis(33));
        }
    }
}

#[cfg(target_os = "linux")]
fn x11_window(handle: rune::raw_window_handle::WindowHandle<'_>) -> Option<u32> {
    use rune::raw_window_handle::RawWindowHandle;
    match handle.as_raw() {
        RawWindowHandle::Xlib(h) => u32::try_from(h.window).ok(),
        RawWindowHandle::Xcb(h) => Some(h.window.get()),
        _ => None,
    }
}

#[cfg(target_os = "linux")]
fn connect() -> Option<(x11rb::rust_connection::RustConnection, u32)> {
    use x11rb::protocol::xproto::ConnectionExt as _;
    let (conn, screen) = x11rb::connect(None).ok()?;
    let cm = conn.intern_atom(false, format!("_NET_WM_CM_S{screen}").as_bytes()).ok()?.reply().ok()?.atom;
    Some((conn, cm))
}

/// A compositing manager owns this selection (EWMH).
#[cfg(target_os = "linux")]
fn composited(conn: &x11rb::rust_connection::RustConnection, cm: u32) -> Result<bool, Box<dyn std::error::Error>> {
    use x11rb::protocol::xproto::ConnectionExt as _;
    Ok(conn.get_selection_owner(cm)?.reply()?.owner != x11rb::NONE)
}

/// ShapeInput always. Under a compositor the window keeps its full transparent bounds, so
/// nothing redraws; without one, ShapeBounding cuts away what would show black. X clips input
/// to the bounding shape, so the bounding shape is the input mask too: the margins around the
/// Island that take the pointer (hover, safe zone) still show black there.
#[cfg(target_os = "linux")]
fn set_shape(conn: &x11rb::rust_connection::RustConnection, window: u32, mask: &[[i32; 4]], composited: bool) -> Result<(), Box<dyn std::error::Error>> {
    use x11rb::connection::Connection;
    use x11rb::protocol::shape::{ConnectionExt as _, SK, SO};
    use x11rb::protocol::xproto::{ClipOrdering, Rectangle};
    use x11rb::NONE;
    let size = |v: i32| v.clamp(0, i32::from(u16::MAX)) as u16;
    let at = |v: i32| v.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
    let rects: Vec<Rectangle> = mask.iter().map(|&[x, y, w, h]| Rectangle { x: at(x), y: at(y), width: size(w), height: size(h) }).collect();
    conn.shape_rectangles(SO::SET, SK::INPUT, ClipOrdering::YX_BANDED, window, 0, 0, &rects)?.check()?;
    if !composited {
        conn.shape_rectangles(SO::SET, SK::BOUNDING, ClipOrdering::YX_BANDED, window, 0, 0, &rects)?.check()?;
    } else {
        conn.shape_mask(SO::SET, SK::BOUNDING, window, 0, 0, NONE)?.check()?;
    }
    conn.flush()?;
    Ok(())
}

/// A mouse button is down; physical buttons, so swapped buttons count too.
#[cfg(windows)]
fn button_held() -> bool {
    #[link(name = "user32")]
    unsafe extern "system" { fn GetAsyncKeyState(key: i32) -> i16; }
    // SAFETY: plain virtual-key queries (VK_LBUTTON, VK_RBUTTON).
    [1, 2].into_iter().any(|key| (unsafe { GetAsyncKeyState(key) }) < 0)
}

#[cfg(target_os = "macos")]
fn button_held() -> bool { false }

/// The pointer in the OS's global space, top-left origin.
#[cfg(windows)]
fn pointer() -> Option<(f64, f64)> {
    #[repr(C)]
    #[derive(Default)]
    struct Point { x: i32, y: i32 }
    #[link(name = "user32")]
    unsafe extern "system" { fn GetCursorPos(point: *mut Point) -> i32; }
    let mut p = Point::default();
    // SAFETY: `p` is a valid POINT for the call.
    (unsafe { GetCursorPos(&mut p) } != 0).then(|| (f64::from(p.x), f64::from(p.y)))
}

#[cfg(target_os = "macos")]
fn pointer() -> Option<(f64, f64)> {
    use std::ffi::c_void;
    #[repr(C)]
    struct Point { x: f64, y: f64 }
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventCreate(source: *const c_void) -> *mut c_void;
        fn CGEventGetLocation(event: *const c_void) -> Point;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" { fn CFRelease(object: *const c_void); }
    // SAFETY: a null source gives an event carrying the current pointer location; it is
    // released once read.
    unsafe {
        let event = CGEventCreate(std::ptr::null());
        if event.is_null() { return None }
        let p = CGEventGetLocation(event);
        CFRelease(event);
        Some((p.x, p.y))
    }
}

/// A window to give keyboard focus to, as the system that named it knows it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WindowId {
    /// An X11 window, XWayland's too.
    #[cfg(target_os = "linux")]
    X11(u32),
    /// A window as GNOME's Window Calls extension names it, on GNOME Wayland.
    #[cfg(target_os = "linux")]
    Gnome(u64),
    #[cfg(windows)]
    Hwnd(isize),
    /// The app, by pid: apps, not windows, take focus on macOS.
    #[cfg(target_os = "macos")]
    App(i32),
}

/// The window with keyboard focus now. GNOME Wayland's comes from `gnome_focused_window`.
pub fn focused_window() -> Option<WindowId> {
    #[cfg(target_os = "linux")]
    { x11_active().ok().flatten().map(WindowId::X11) }
    #[cfg(windows)]
    {
        #[link(name = "user32")]
        unsafe extern "system" { fn GetForegroundWindow() -> isize; }
        // SAFETY: no arguments; returns 0 when no window has focus.
        let hwnd = unsafe { GetForegroundWindow() };
        (hwnd != 0).then_some(WindowId::Hwnd(hwnd))
    }
    #[cfg(target_os = "macos")]
    { crate::mac::frontmost_pid().map(WindowId::App) }
}

/// The app with keyboard focus.
pub struct Front {
    /// What names its window (`QuickApp::owns`): its program or class names, and its title (not on macOS).
    pub names: Vec<String>,
    /// The program alone, never the title; None for a window that doesn't name one.
    pub program: Option<String>,
}

/// The app with focus now: None when no window has it or Ripple itself does, and why when the
/// system doesn't tell. On Wayland only GNOME does, through the Window Calls extension. Blocks;
/// call it off the UI thread.
pub fn front() -> Result<Option<Front>, &'static str> {
    #[cfg(target_os = "linux")]
    {
        if gnome_wayland() {
            let windows = gnome_windows().ok_or("GNOME doesn't tell Ripple which app is in front. Install the Window Calls extension to let it.")?;
            return Ok(focused_in(&windows).map(|w| Front { names: gnome_names(w), program: gnome_classes(w).pop() }));
        }
        if crate::system::wayland_session() { return Err("This Wayland desktop doesn't tell Ripple which app is in front. It works on X11, and on GNOME with the Window Calls extension.") }
        x11_front().map_err(|_| "Ripple can't ask the X server which app is in front.")?
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetWindowThreadProcessId};
        let Some(WindowId::Hwnd(hwnd)) = focused_window() else { return Ok(None) };
        let mut pid = 0;
        // SAFETY: a valid out pointer; a stale window only makes the call fail.
        unsafe { GetWindowThreadProcessId(hwnd as _, &mut pid) };
        if pid == std::process::id() { return Ok(None) }
        let mut program = window_program(hwnd);
        // Store apps share one frame program; the app's own window is inside it.
        if program.as_deref() == Some("ApplicationFrameHost") {
            let class: Vec<u16> = "Windows.UI.Core.CoreWindow\0".encode_utf16().collect();
            // SAFETY: a NUL-terminated class name; a stale window only makes the call fail.
            let inner = unsafe { FindWindowExW(hwnd as _, std::ptr::null_mut(), class.as_ptr(), std::ptr::null()) };
            if !inner.is_null() { program = window_program(inner as isize) }
        }
        Ok(Some(Front { names: window_names(hwnd), program }))
    }
    #[cfg(target_os = "macos")]
    {
        if crate::mac::frontmost_pid().is_none_or(|pid| pid as u32 == std::process::id()) { return Ok(None) }
        let names = crate::mac::frontmost_names();
        Ok(Some(Front { program: names.first().cloned(), names }))
    }
}

/// The inner error is a window manager that doesn't say which window is active, which would
/// otherwise read as no window having focus.
#[cfg(target_os = "linux")]
fn x11_front() -> Result<Result<Option<Front>, &'static str>, Box<dyn std::error::Error>> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt};
    let (conn, screen) = x11rb::connect(None)?;
    let root = conn.setup().roots[screen].root;
    let atom = |name: &[u8]| -> Result<u32, Box<dyn std::error::Error>> { Ok(conn.intern_atom(false, name)?.reply()?.atom) };
    let (supported, check, active, pid) = (atom(b"_NET_SUPPORTED")?, atom(b"_NET_SUPPORTING_WM_CHECK")?, atom(b"_NET_ACTIVE_WINDOW")?, atom(b"_NET_WM_PID")?);
    let front = conn.get_property(false, root, active, AtomEnum::WINDOW, 0, 1)?.reply()?.value32().and_then(|mut v| v.next());
    let tells = match conn.get_property(false, root, check, AtomEnum::WINDOW, 0, 1)?.reply()?.value32().and_then(|mut v| v.next()) {
        // One that crashed leaves its last active window behind, but not the window that shows it runs.
        Some(window) => conn.get_property(false, window, check, AtomEnum::WINDOW, 0, 1)?.reply().is_ok_and(|r| r.value_len > 0)
            && conn.get_property(false, root, supported, AtomEnum::ATOM, 0, 4096)?.reply()?.value32().is_some_and(|mut v| v.any(|a| a == active)),
        // An older one has no such window, and may still say what is active.
        None => front.is_some(),
    };
    if !tells { return Ok(Err("The window manager doesn't tell Ripple which app is in front.")) }
    let window = front.unwrap_or(x11rb::NONE);
    if window == x11rb::NONE { return Ok(Ok(None)) }
    // A window that just closed answers an error: nothing is in front yet.
    let Ok(owner) = conn.get_property(false, window, pid, AtomEnum::CARDINAL, 0, 1)?.reply() else { return Ok(Ok(None)) };
    if owner.value32().and_then(|mut v| v.next()) == Some(std::process::id()) { return Ok(Ok(None)) }
    // The class, not the instance before it: a browser names a web app's instance after its site.
    Ok(Ok(Some(Front { names: x11_names(&conn, window)?, program: split_names(&x11_class(&conn, window)?, &[]).pop() })))
}

/// Brings forward the topmost window whose program or class names (no title: a document can be
/// called anything) `wanted` accepts. False when there is none, or none can be asked for: on
/// Wayland that takes GNOME or Plasma. True once one is found, even when Windows refuses it focus:
/// the app is running, so starting it again would only open a second copy. Blocks; call it off the UI thread.
pub fn raise_window(wanted: impl Fn(&[String]) -> bool) -> bool {
    #[cfg(target_os = "linux")]
    {
        // Window Calls lists every window, bottom to top; without it, and on Plasma, only
        // XWayland's can be found. Other compositors may only mark an XWayland window urgent.
        if gnome_wayland() && let Some(list) = gnome_windows() {
            let found = list.iter().rev().find(|w| wanted(&gnome_classes(w))).and_then(|w| w["id"].as_u64());
            return found.is_some_and(|id| window_calls(&["Activate", "u", &id.to_string()]).is_some());
        }
        if crate::system::wayland_session() && !gnome_wayland() && !kwin_wayland() { return false }
        x11_raise(wanted).unwrap_or(false)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::IsIconic;
        let Some(hwnd) = app_windows().into_iter().find(|w| window_program(*w).is_some_and(|p| wanted(&[p]))) else { return false };
        // SAFETY: a stale handle only makes the call fail.
        let minimized = unsafe { IsIconic(hwnd as _) } != 0;
        bring_forward(minimized, |step| win_step(hwnd, step));
        true
    }
    // Starting an app on macOS (`open -a`) already brings a running one forward.
    #[cfg(target_os = "macos")]
    { let _ = wanted; false }
}

/// One way to bring a found window forward. The foreground lock lets Windows refuse the plain
/// request when Ripple isn't the app the user last gave input to, so others follow it.
#[cfg(any(windows, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Show a minimized window again; it is on screen even if focus is then refused.
    Restore,
    /// Ask for focus.
    Foreground,
    /// Ask again while sharing input with the window in front, whose thread may hand focus on.
    AttachInput,
    /// Ask again while Alt is held: a key press counts as input to Ripple, which lifts the lock.
    AltKey,
    /// Every way was refused: flash the window's taskbar button until the user picks it.
    Flash,
}

/// Takes the steps in order, each until one brings the window forward. `take` performs one and
/// says whether the window now has focus; Restore's and Flash's answers are ignored.
#[cfg(any(windows, test))]
fn bring_forward(minimized: bool, mut take: impl FnMut(Step) -> bool) {
    if minimized { take(Step::Restore); }
    if ![Step::Foreground, Step::AttachInput, Step::AltKey].into_iter().any(&mut take) { take(Step::Flash); }
}

#[cfg(windows)]
fn win_step(hwnd: isize, step: Step) -> bool {
    use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VK_MENU};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, FLASHW_TIMERNOFG, FLASHW_TRAY, FLASHWINFO, FlashWindowEx, GetForegroundWindow,
        GetWindowThreadProcessId, SW_RESTORE, SetForegroundWindow, ShowWindowAsync,
    };
    let window = hwnd as windows_sys::Win32::Foundation::HWND;
    // SAFETY: a stale handle only makes the calls fail; the INPUTs and FLASHWINFO are sized and live for their call.
    unsafe {
        let focus = || SetForegroundWindow(window) != 0 && GetForegroundWindow() == window;
        match step {
            // Async: a hung app can't block Ripple.
            Step::Restore => ShowWindowAsync(window, SW_RESTORE) != 0,
            Step::Foreground => focus(),
            Step::AttachInput => {
                let (me, front) = (GetCurrentThreadId(), GetWindowThreadProcessId(GetForegroundWindow(), std::ptr::null_mut()));
                let attached = front != 0 && front != me && AttachThreadInput(me, front, 1) != 0;
                BringWindowToTop(window);
                let focused = focus();
                if attached { AttachThreadInput(me, front, 0); }
                focused
            }
            Step::AltKey => {
                let alt = |flags| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VK_MENU, wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 } } };
                let size = size_of::<INPUT>() as i32;
                SendInput(1, &alt(0), size);
                let focused = focus();
                // Released after focus moves, so the menu bar of the app that was in front doesn't open.
                SendInput(1, &alt(KEYEVENTF_KEYUP), size);
                focused
            }
            Step::Flash => {
                let info = FLASHWINFO { cbSize: size_of::<FLASHWINFO>() as u32, hwnd: window, dwFlags: FLASHW_TRAY | FLASHW_TIMERNOFG, uCount: 0, dwTimeout: 0 };
                FlashWindowEx(&info) != 0
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn x11_raise(wanted: impl Fn(&[String]) -> bool) -> Result<bool, Box<dyn std::error::Error>> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt};
    let (conn, screen) = x11rb::connect(None)?;
    let root = conn.setup().roots[screen].root;
    let stacking = conn.intern_atom(false, b"_NET_CLIENT_LIST_STACKING")?.reply()?.atom;
    // Bottom to top.
    let windows: Vec<u32> = conn.get_property(false, root, stacking, AtomEnum::WINDOW, 0, 4096)?.reply()?.value32().into_iter().flatten().collect();
    for window in windows.into_iter().rev() {
        if wanted(&split_names(&x11_class(&conn, window)?, &[])) { x11_activate(window)?; return Ok(true) }
    }
    Ok(false)
}

/// The windows the taskbar would show, topmost first.
#[cfg(windows)]
fn app_windows() -> Vec<isize> {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{EnumWindows, GW_OWNER, GWL_EXSTYLE, GetWindow, GetWindowLongW, GetWindowTextLengthW, IsWindowVisible, WS_EX_TOOLWINDOW};
    unsafe extern "system" fn each(hwnd: HWND, found: LPARAM) -> windows_sys::core::BOOL {
        // SAFETY: `found` is the Vec below, which outlives EnumWindows; a stale window only makes the calls fail.
        unsafe {
            if IsWindowVisible(hwnd) != 0 && GetWindow(hwnd, GW_OWNER).is_null() && GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW == 0 && GetWindowTextLengthW(hwnd) > 0 {
                (*(found as *mut Vec<isize>)).push(hwnd as isize);
            }
        }
        1
    }
    let mut found: Vec<isize> = Vec::new();
    // SAFETY: EnumWindows calls `each` only before it returns.
    unsafe { EnumWindows(Some(each), &raw mut found as LPARAM) };
    found
}

/// A process's exe, where it lets itself be asked.
#[cfg(windows)]
pub fn exe_path(pid: u32) -> Option<String> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
    // SAFETY: a sized buffer with its length; a process we may not open only makes the calls fail.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() { return None }
        let (mut buf, mut len) = ([0u16; 1024], 1024u32);
        let read = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) != 0;
        CloseHandle(process);
        read.then(|| String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/// The window's exe name without `.exe`, and its title.
#[cfg(windows)]
pub fn window_names(hwnd: isize) -> Vec<String> {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowTextW;
    let mut title = [0u16; 512];
    // SAFETY: a sized buffer with its length; a stale window only makes the call fail.
    let n = unsafe { GetWindowTextW(hwnd as HWND, title.as_mut_ptr(), title.len() as i32) };
    window_program(hwnd).into_iter().chain((n > 0).then(|| String::from_utf16_lossy(&title[..n as usize]))).collect()
}

/// The window's exe name without `.exe`.
#[cfg(windows)]
fn window_program(hwnd: isize) -> Option<String> {
    let mut pid = 0;
    // SAFETY: a valid out pointer; a stale window only makes the call fail.
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(hwnd as _, &mut pid) };
    Some(std::path::Path::new(&exe_path(pid)?).file_stem()?.to_string_lossy().into_owned())
}

/// The window's class names and its title. A window that just closed has none.
#[cfg(target_os = "linux")]
pub fn x11_names(conn: &impl x11rb::connection::Connection, window: u32) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    use x11rb::protocol::xproto::ConnectionExt;
    let (name, utf8) = (conn.intern_atom(false, b"_NET_WM_NAME")?.reply()?.atom, conn.intern_atom(false, b"UTF8_STRING")?.reply()?.atom);
    let class = x11_class(conn, window)?;
    let title = conn.get_property(false, window, name, utf8, 0, 256)?.reply().map(|r| r.value).unwrap_or_default();
    Ok(split_names(&class, &title))
}

/// The window's WM_CLASS; empty for one that just closed.
#[cfg(target_os = "linux")]
fn x11_class(conn: &impl x11rb::connection::Connection, window: u32) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt};
    Ok(conn.get_property(false, window, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256)?.reply().map(|r| r.value).unwrap_or_default())
}

/// WM_CLASS is the instance and class names, each NUL-terminated; then the title.
#[cfg(target_os = "linux")]
fn split_names(class: &[u8], title: &[u8]) -> Vec<String> {
    class.split(|b| *b == 0).chain([title]).filter(|s| !s.is_empty()).map(|s| String::from_utf8_lossy(s).into_owned()).collect()
}

/// The focused app is full screen (a game, a video, a presentation). Blocks; call it off the UI thread.
pub fn fullscreen() -> bool {
    #[cfg(target_os = "linux")]
    { x11_fullscreen().unwrap_or(false) }
    #[cfg(windows)]
    {
        #[repr(C)]
        #[derive(Default, PartialEq)]
        struct Rect { left: i32, top: i32, right: i32, bottom: i32 }
        #[repr(C)]
        #[derive(Default)]
        struct MonitorInfo { size: u32, monitor: Rect, work: Rect, flags: u32 }
        #[link(name = "shell32")]
        unsafe extern "system" { fn SHQueryUserNotificationState(state: *mut i32) -> i32; }
        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetForegroundWindow() -> isize;
            fn GetWindowRect(window: isize, rect: *mut Rect) -> i32;
            fn MonitorFromWindow(window: isize, flags: u32) -> isize;
            fn GetMonitorInfoW(monitor: isize, info: *mut MonitorInfo) -> i32;
        }
        let (mut state, mut window, mut info) = (0, Rect::default(), MonitorInfo { size: size_of::<MonitorInfo>() as u32, ..Default::default() });
        // SAFETY: valid out pointers; a 0 window or monitor only makes the calls fail. State 2 is
        // QUNS_BUSY (a full screen app, on any monitor), 3 a full screen Direct3D app, 4 presentation
        // mode; the foreground window covering its monitor narrows it to the focused app, as on Linux and macOS.
        unsafe {
            let hwnd = GetForegroundWindow();
            SHQueryUserNotificationState(&mut state) == 0 && matches!(state, 2..=4) && hwnd != 0
                && GetWindowRect(hwnd, &mut window) != 0
                && GetMonitorInfoW(MonitorFromWindow(hwnd, 2), &mut info) != 0 // MONITOR_DEFAULTTONEAREST
                && window == info.monitor
        }
    }
    #[cfg(target_os = "macos")]
    { crate::mac::frontmost_fullscreen() }
}

/// _NET_WM_STATE_FULLSCREEN on the active window.
// shortcut: native Wayland windows report nothing, so it stays false there; upgrade with a compositor-specific query.
#[cfg(target_os = "linux")]
fn x11_fullscreen() -> Result<bool, Box<dyn std::error::Error>> {
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt};
    let Some(window) = x11_active()? else { return Ok(false) };
    let (conn, _) = x11rb::connect(None)?;
    let state = conn.intern_atom(false, b"_NET_WM_STATE")?.reply()?.atom;
    let full = conn.intern_atom(false, b"_NET_WM_STATE_FULLSCREEN")?.reply()?.atom;
    let reply = conn.get_property(false, window, state, AtomEnum::ATOM, 0, 32)?.reply()?;
    Ok(reply.value32().is_some_and(|mut v| v.any(|a| a == full)))
}

/// Gives keyboard focus to `window`.
pub fn focus_window(window: WindowId) {
    match window {
        #[cfg(target_os = "linux")]
        WindowId::X11(id) => if let Err(e) = x11_activate(id) { eprintln!("Ripple: could not give focus: {e}") },
        #[cfg(target_os = "linux")]
        WindowId::Gnome(id) => { std::thread::spawn(move || if window_calls(&["Activate", "u", &id.to_string()]).is_none() {
            eprintln!("Ripple: could not give focus through the Window Calls extension");
        }); }
        #[cfg(windows)]
        WindowId::Hwnd(hwnd) => {
            #[link(name = "user32")]
            unsafe extern "system" { fn SetForegroundWindow(hwnd: isize) -> i32; }
            // SAFETY: a stale handle only makes the call fail. Ripple is foreground, so Windows allows it.
            unsafe { SetForegroundWindow(hwnd) };
        }
        #[cfg(target_os = "macos")]
        WindowId::App(pid) => crate::mac::activate_pid(pid),
    }
}

#[cfg(target_os = "linux")]
fn desktop_is(name: &str) -> bool {
    std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.split(':').any(|d| d.eq_ignore_ascii_case(name)))
}

#[cfg(target_os = "linux")]
pub fn gnome_wayland() -> bool { crate::system::wayland_session() && desktop_is("GNOME") }

/// Calls the optional Window Calls GNOME extension; None when it isn't installed or failed.
#[cfg(target_os = "linux")]
fn window_calls(method_args: &[&str]) -> Option<String> {
    let mut argv = vec!["--user", "--json=short", "call", "org.gnome.Shell", "/org/gnome/Shell/Extensions/Windows", "org.gnome.Shell.Extensions.Windows"];
    argv.extend_from_slice(method_args);
    crate::system::output("busctl", &argv)
}

/// The focused window on GNOME Wayland, which no Wayland client can ask for, from the
/// Window Calls extension when it is installed. Blocks; call it off the UI thread.
#[cfg(target_os = "linux")]
pub fn gnome_focused_window() -> Option<WindowId> {
    if !gnome_wayland() { return None }
    focused_in(&gnome_windows()?)?["id"].as_u64().map(WindowId::Gnome)
}

/// Window Calls' list of every window.
#[cfg(target_os = "linux")]
fn gnome_windows() -> Option<Vec<serde_json::Value>> {
    // busctl --json prints {"type":"s","data":["<the extension's JSON list>"]}.
    let reply: serde_json::Value = serde_json::from_str(&window_calls(&["List"])?).ok()?;
    serde_json::from_str(reply["data"][0].as_str()?).ok()
}

/// The class names and title of a window in Window Calls' list; older versions list no title.
#[cfg(target_os = "linux")]
fn gnome_names(window: &serde_json::Value) -> Vec<String> {
    gnome_classes(window).into_iter().chain(window["title"].as_str().map(str::to_string)).collect()
}

#[cfg(target_os = "linux")]
fn gnome_classes(window: &serde_json::Value) -> Vec<String> {
    ["wm_class_instance", "wm_class"].iter().filter_map(|k| window[*k].as_str()).map(str::to_string).collect()
}

/// The focused window in Window Calls' list, unless it is Ripple's own.
#[cfg(target_os = "linux")]
fn focused_in(list: &[serde_json::Value]) -> Option<&serde_json::Value> {
    let me = u64::from(std::process::id());
    list.iter().find(|w| w["focus"] == true && w["pid"].as_u64() != Some(me))
}

#[cfg(target_os = "linux")]
fn kwin_wayland() -> bool { desktop_is("KDE") && crate::system::wayland_session() }

/// The KWin script's plugin name, and the global shortcut it registers to hand focus back.
#[cfg(target_os = "linux")]
const KWIN_SCRIPT: &str = "ripple-focus-back";
#[cfg(target_os = "linux")]
const KWIN_SHORTCUT: &str = "Ripple Focus Back";

/// Wayland lets no client see or focus another's window, so on Plasma a KWin script follows
/// which window was focused last. Each open loads it unless KWin already has it, so it comes
/// back after KWin restarts. Call it before the Island takes focus: a script loaded after that
/// knows only the stacking order the first time. Runs off the UI thread.
#[cfg(target_os = "linux")]
pub fn track_focus() {
    use std::sync::atomic::{AtomicBool, Ordering};
    // One check at a time: opens close together would otherwise load the script twice.
    static BUSY: AtomicBool = AtomicBool::new(false);
    // Whether this run loaded it: a copy from an earlier run knows that run's pid, so it is replaced.
    static OURS: AtomicBool = AtomicBool::new(false);
    if !kwin_wayland() || BUSY.swap(true, Ordering::SeqCst) { return }
    std::thread::spawn(|| {
        if !(OURS.load(Ordering::SeqCst) && kwin_tracker_loaded()) {
            match kwin_load_tracker() {
                Ok(()) => OURS.store(true, Ordering::SeqCst),
                Err(e) => eprintln!("Ripple: could not follow focus for handing it back: {e}"),
            }
        }
        BUSY.store(false, Ordering::SeqCst);
    });
}

/// Whether KWin runs the tracker now; busctl prints "b true".
#[cfg(target_os = "linux")]
fn kwin_tracker_loaded() -> bool {
    let argv = ["--user", "call", "org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting", "isScriptLoaded", "s", KWIN_SCRIPT];
    crate::system::output("busctl", &argv).is_some_and(|out| out.trim() == "b true")
}

/// Hands focus back to the window focused last before the Island, through `track_focus`'s
/// script. Runs off the UI thread.
#[cfg(target_os = "linux")]
pub fn focus_previous() {
    if !kwin_wayland() { return }
    std::thread::spawn(|| {
        // KWin restarted, or the load at open failed: load it now. It then knows only the
        // stacking order, so it focuses the topmost window.
        if !kwin_tracker_loaded() && let Err(e) = kwin_load_tracker() { eprintln!("Ripple: could not give focus back: {e}"); return }
        let argv = ["--user", "call", "org.kde.kglobalaccel", "/component/kwin", "org.kde.kglobalaccel.Component", "invokeShortcut", "s", KWIN_SHORTCUT];
        if crate::system::output("busctl", &argv).is_none() { eprintln!("Ripple: could not give focus back: KWin's focus script isn't reachable") }
    });
}

/// KWin 6 names windows and their desktops differently from KWin 5; the script handles both.
/// `RIPPLE_PID` and `SHORTCUT` are prepended. It keeps the last focused window that isn't
/// Ripple's, by id; its shortcut (no key; invoked over D-Bus) focuses that window again, or the
/// topmost normal window on the current desktop once that one is gone, minimized, or elsewhere.
#[cfg(target_os = "linux")]
const KWIN_TRACKER: &str = r#"
const six = "activeWindow" in workspace;
const here = w => six ? (w.desktops.length === 0 || w.desktops.includes(workspace.currentDesktop)) : (w.desktop === -1 || w.desktop === workspace.currentDesktop);
const usable = w => w.normalWindow && !w.minimized && w.pid !== RIPPLE_PID && here(w);
let last = null;
const note = w => { if (w && w.normalWindow && w.pid !== RIPPLE_PID) last = String(w.internalId); };
note(six ? workspace.activeWindow : workspace.activeClient);
(six ? workspace.windowActivated : workspace.clientActivated).connect(note);
registerShortcut(SHORTCUT, "Ripple: give focus back", "", () => {
    const stack = workspace.stackingOrder.filter(usable);
    const w = stack.find(w => String(w.internalId) === last) || stack[stack.length - 1];
    if (!w) return;
    if (six) workspace.activeWindow = w; else workspace.activeClient = w;
});
"#;

#[cfg(target_os = "linux")]
fn kwin_load_tracker() -> Result<(), String> {
    let call = |path: &str, iface_method: (&str, &str), args: &[&str]| {
        let mut argv = vec!["--user", "call", "org.kde.KWin", path, iface_method.0, iface_method.1];
        argv.extend_from_slice(args);
        crate::system::output("busctl", &argv)
    };
    // XDG_RUNTIME_DIR is the user's own (0700): a shared /tmp would let another user swap the script.
    let dir = std::env::var_os("XDG_RUNTIME_DIR").ok_or("XDG_RUNTIME_DIR isn't set")?;
    let path = std::path::Path::new(&dir).join(format!("{KWIN_SCRIPT}.js"));
    let script = format!("const RIPPLE_PID = {}; const SHORTCUT = {KWIN_SHORTCUT:?};{KWIN_TRACKER}", std::process::id());
    std::fs::write(&path, script).map_err(|e| e.to_string())?;
    let path = path.to_str().ok_or("runtime dir path isn't UTF-8")?;
    // A copy left by an earlier run knows another pid, and would make loadScript refuse the name.
    call("/Scripting", ("org.kde.kwin.Scripting", "unloadScript"), &["s", KWIN_SCRIPT]);
    // busctl prints "i <id>"; -1 means KWin refused the script.
    let id = call("/Scripting", ("org.kde.kwin.Scripting", "loadScript"), &["ss", path, KWIN_SCRIPT])
        .and_then(|out| out.strip_prefix("i ")?.parse::<i32>().ok())
        .filter(|id| *id >= 0)
        .ok_or("KWin's scripting D-Bus interface isn't reachable (busctl missing or not KWin)")?;
    // KWin 6 objects sit under /Scripting/Script<id>; KWin 5 under /<id>.
    let ran = call(&format!("/Scripting/Script{id}"), ("org.kde.kwin.Script", "run"), &[]).is_some()
        || call(&format!("/{id}"), ("org.kde.kwin.Script", "run"), &[]).is_some();
    // Stays loaded until KWin restarts or the next Ripple run replaces it.
    if ran { Ok(()) } else { Err("KWin didn't run the script".into()) }
}

#[cfg(target_os = "linux")]
fn x11_active() -> Result<Option<u32>, Box<dyn std::error::Error>> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt};
    // XWayland's active window doesn't follow native Wayland windows.
    if crate::system::wayland_session() { return Ok(None) }
    let (conn, screen) = x11rb::connect(None)?;
    let root = conn.setup().roots[screen].root;
    let active = conn.intern_atom(false, b"_NET_ACTIVE_WINDOW")?.reply()?.atom;
    let reply = conn.get_property(false, root, active, AtomEnum::WINDOW, 0, 1)?.reply()?;
    Ok(reply.value32().and_then(|mut v| v.next()).filter(|w| *w != x11rb::NONE))
}

/// _NET_ACTIVE_WINDOW as a pager asks it (source 2), which window managers honour without
/// focus-stealing checks.
#[cfg(target_os = "linux")]
fn x11_activate(window: u32) -> Result<(), Box<dyn std::error::Error>> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{ClientMessageEvent, ConnectionExt, EventMask};
    let (conn, screen) = x11rb::connect(None)?;
    let root = conn.setup().roots[screen].root;
    let active = conn.intern_atom(false, b"_NET_ACTIVE_WINDOW")?.reply()?.atom;
    let event = ClientMessageEvent::new(32, window, active, [2, x11rb::CURRENT_TIME, 0, 0, 0]);
    // Waits for the server to take it: the connection closes next, and X may drop what a closed
    // client sent but it hadn't read yet, so focus now and then stayed on the Island.
    conn.send_event(false, root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, event)?.check()?;
    Ok(())
}

/// Keeps the Island's window off the taskbar and on every desktop, and, on Windows, clear
/// around the Island.
pub fn adopt(window: &WindowHandle) {
    #[cfg(target_os = "linux")]
    if let Ok(Some(id)) = window.with_raw_handle(x11_window)
        && let Err(e) = x11_sticky(id) { eprintln!("Ripple: could not keep the Island on every desktop: {e}") }
    #[cfg(windows)]
    {
        use rune::raw_window_handle::RawWindowHandle;
        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetWindowLongPtrW(hwnd: isize, index: i32) -> isize;
            fn SetWindowLongPtrW(hwnd: isize, index: i32, value: isize) -> isize;
        }
        #[link(name = "dwmapi")]
        unsafe extern "system" { fn DwmSetWindowAttribute(hwnd: isize, attribute: u32, value: *const i32, size: u32) -> i32; }
        const GWL_EXSTYLE: i32 = -20;
        const WS_EX_TOOLWINDOW: isize = 0x80;
        const WS_EX_APPWINDOW: isize = 0x40000;
        const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;
        const DWMSBT_NONE: i32 = 1;
        let _ = window.with_raw_handle(|h| if let RawWindowHandle::Win32(h) = h.as_raw() {
            let hwnd = h.hwnd.get();
            // SAFETY: a live window handle, on the UI thread that owns it; the backdrop value is
            // a 4-byte DWM_SYSTEMBACKDROP_TYPE.
            unsafe {
                let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, (style | WS_EX_TOOLWINDOW) & !WS_EX_APPWINDOW);
                // winit leaves the backdrop on Auto, and Windows 11 fills a transparent window's
                // clear pixels with the backdrop's solid colour (#202020 in dark mode), so the
                // whole window showed as a grey box. Older Windows refuses the attribute: nothing to do.
                DwmSetWindowAttribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, &DWMSBT_NONE, 4);
            }
        });
    }
    // MacWindowOptions' collection behaviour keeps it on every Space; this keeps AppKit from
    // moving it below the menu bar.
    #[cfg(target_os = "macos")]
    let _ = window.with_raw_handle(|h| if let rune::raw_window_handle::RawWindowHandle::AppKit(h) = h.as_raw() {
        crate::mac::unconstrain(h.ns_view.as_ptr());
    });
}

/// Keeps the window out of screenshots, recordings and screen sharing, or lets it back in.
/// Linux (X11 and Wayland) has no such control; the window stays capturable there.
pub fn hide_from_capture(window: &WindowHandle, hide: bool) {
    #[cfg(windows)]
    {
        #[link(name = "user32")]
        unsafe extern "system" { fn SetWindowDisplayAffinity(hwnd: isize, affinity: u32) -> i32; }
        // WDA_EXCLUDEFROMCAPTURE (Windows 10 2004+) or WDA_NONE.
        let affinity = if hide { 0x11 } else { 0 };
        let _ = window.with_raw_handle(|h| if let rune::raw_window_handle::RawWindowHandle::Win32(h) = h.as_raw() {
            // SAFETY: a live window handle, on the UI thread that owns it.
            if unsafe { SetWindowDisplayAffinity(h.hwnd.get(), affinity) } == 0 { eprintln!("Ripple: could not change the Island's screen capture setting") }
        });
    }
    #[cfg(target_os = "macos")]
    let _ = window.with_raw_handle(|h| if let rune::raw_window_handle::RawWindowHandle::AppKit(h) = h.as_raw() {
        crate::mac::set_sharing(h.ns_view.as_ptr(), !hide);
    });
    #[cfg(target_os = "linux")]
    let _ = (window, hide);
}

/// _NET_WM_STATE: sticky, above, and off the taskbar and pager; set on the window before
/// it maps, and asked of the window manager in case it already has.
#[cfg(target_os = "linux")]
fn x11_sticky(window: u32) -> Result<(), Box<dyn std::error::Error>> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{AtomEnum, ClientMessageEvent, ConnectionExt, EventMask, PropMode};
    use x11rb::wrapper::ConnectionExt as _;
    let (conn, screen) = x11rb::connect(None)?;
    let root = conn.setup().roots[screen].root;
    let atom = |name: &str| -> Result<u32, Box<dyn std::error::Error>> { Ok(conn.intern_atom(false, name.as_bytes())?.reply()?.atom) };
    let state = atom("_NET_WM_STATE")?;
    let wanted = [atom("_NET_WM_STATE_STICKY")?, atom("_NET_WM_STATE_SKIP_TASKBAR")?, atom("_NET_WM_STATE_SKIP_PAGER")?, atom("_NET_WM_STATE_ABOVE")?];
    conn.change_property32(PropMode::REPLACE, window, state, AtomEnum::ATOM, &wanted)?;
    // All desktops.
    conn.change_property32(PropMode::REPLACE, window, atom("_NET_WM_DESKTOP")?, AtomEnum::CARDINAL, &[u32::MAX])?;
    // A user time of 0 asks the window manager not to focus the window when it maps.
    conn.change_property32(PropMode::REPLACE, window, atom("_NET_WM_USER_TIME")?, AtomEnum::CARDINAL, &[0])?;
    for pair in wanted.chunks(2) {
        let event = ClientMessageEvent::new(32, window, state, [1, pair[0], *pair.get(1).unwrap_or(&0), 1, 0]);
        conn.send_event(false, root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, event)?;
    }
    conn.flush()?;
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::{bring_forward, mask, Rounded, Step};

    /// The steps taken for a window that accepts focus at `accepts`, or never.
    fn steps(minimized: bool, accepts: Option<Step>) -> Vec<Step> {
        let mut taken = Vec::new();
        bring_forward(minimized, |step| { taken.push(step); Some(step) == accepts });
        taken
    }

    #[test]
    fn a_refused_window_is_restored_tried_every_way_then_flashed() {
        use Step::*;
        assert_eq!(steps(false, Some(Foreground)), [Foreground]);
        assert_eq!(steps(true, Some(Foreground)), [Restore, Foreground], "a minimized window is shown first");
        assert_eq!(steps(false, Some(AttachInput)), [Foreground, AttachInput]);
        assert_eq!(steps(false, Some(AltKey)), [Foreground, AttachInput, AltKey]);
        assert_eq!(steps(true, None), [Restore, Foreground, AttachInput, AltKey, Flash], "refused every way, it flashes");
    }

    /// Whether pixel (x, y) is in the mask.
    fn covers(mask: &[[i32; 4]], x: i32, y: i32) -> bool {
        mask.iter().any(|&[mx, my, w, h]| x >= mx && x < mx + w && y >= my && y < my + h)
    }

    #[test]
    fn a_square_rect_is_one_band() {
        assert_eq!(mask(&[Rounded::square([2.0, 3.0, 10.0, 4.0])]), [[2, 3, 10, 4]]);
        assert!(mask(&[Rounded::square([2.0, 3.0, 0.0, 4.0])]).is_empty());
    }

    #[test]
    fn rounded_corners_leave_their_corner_pixels_out() {
        // A 40x20 capsule: radius 10 on every corner.
        let m = mask(&[Rounded { rect: [0.0, 0.0, 40.0, 20.0], radii: [10.0; 4] }]);
        for (x, y) in [(0, 0), (39, 0), (39, 19), (0, 19), (1, 2)] { assert!(!covers(&m, x, y), "({x}, {y}) is past the curve") }
        for (x, y) in [(0, 10), (39, 9), (10, 0), (29, 19), (20, 10)] { assert!(covers(&m, x, y), "({x}, {y}) is inside") }
        // Rows are banded and every band is one run: no pixel counted twice, none outside.
        let area: i32 = m.iter().map(|r| r[2] * r[3]).sum();
        let disc = std::f32::consts::PI * 100.0;
        assert!((area as f32 - (20.0 * 20.0 + disc)).abs() < 12.0, "area {area}");
        assert!(m.windows(2).all(|p| p[0][1] + p[0][3] <= p[1][1]));
    }

    #[test]
    fn only_rounded_corners_cut_in() {
        // Notch style: square top, rounded bottom.
        let m = mask(&[Rounded { rect: [0.0, 0.0, 40.0, 20.0], radii: [0.0, 0.0, 10.0, 10.0] }]);
        assert!(covers(&m, 0, 0) && covers(&m, 39, 0));
        assert!(!covers(&m, 0, 19) && !covers(&m, 39, 19));
    }

    #[test]
    fn overlapping_shapes_merge_and_apart_ones_stay_apart() {
        let m = mask(&[Rounded::square([0.0, 0.0, 10.0, 2.0]), Rounded::square([5.0, 0.0, 10.0, 2.0]), Rounded::square([20.0, 0.0, 5.0, 2.0])]);
        assert_eq!(m, [[0, 0, 15, 2], [20, 0, 5, 2]]);
    }

    #[test]
    fn growing_keeps_corners_concentric() {
        let grown = Rounded { rect: [10.0, 10.0, 40.0, 20.0], radii: [0.0, 0.0, 10.0, 10.0] }.grow(3.0, 2.0);
        assert_eq!(grown, Rounded { rect: [7.0, 8.0, 46.0, 24.0], radii: [0.0, 0.0, 12.0, 12.0] });
    }

    #[test]
    fn focused_in_skips_ripple_and_unfocused_windows() {
        let me = std::process::id();
        let list: Vec<serde_json::Value> = serde_json::from_str(&format!(
            r#"[{{"id":1,"pid":10,"focus":false}},{{"id":2,"pid":{me},"focus":true}},{{"id":3,"pid":11,"focus":true,"wm_class":"firefox","wm_class_instance":null}}]"#
        )).unwrap();
        assert_eq!(super::focused_in(&list), Some(&list[2]));
        assert_eq!(super::focused_in(&list[..2]), None);
        assert_eq!(super::gnome_names(&list[2]), ["firefox"]);
    }

    #[test]
    fn x11_windows_go_by_class_and_title() {
        assert_eq!(super::split_names(b"steam_app_730\0steam_app_730\0", b"Counter-Strike 2"), ["steam_app_730", "steam_app_730", "Counter-Strike 2"]);
        assert_eq!(super::split_names(b"", b""), Vec::<String>::new());
    }
}
