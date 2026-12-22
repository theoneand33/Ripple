//! Space kept free at a display's top, so maximized windows stay below the Island.
//!
//! - Linux (X11, and XWayland on GNOME): a strut on an empty dock window of its own. Window
//!   managers read struts only from windows they manage as docks. It dies with the connection, so
//!   a crash releases it too.
//! - Windows: an app bar (what the taskbar is) on a hidden window. A crash leaves the space taken
//!   until Explorer notices the window is gone.
//! - Wayland layer-shell: the Island's own surface reserves it (`Island::layer`), not this module.
//! - macOS has no public way.

use crate::island::Host;
use crate::platform::Screen;

/// Whether this session lets Ripple reserve space. None is a headless run.
pub fn possible(island: Option<&Host>) -> bool {
    if island.is_some_and(Host::is_overlay) { return true }
    #[cfg(target_os = "linux")]
    // Of the Wayland desktops without layer-shell, Mutter is the one known to honour XWayland's struts.
    { !crate::system::wayland_session() || crate::platform::gnome_wayland() }
    #[cfg(not(target_os = "linux"))]
    { cfg!(windows) }
}

/// The strip to keep free: its display's top-left and width in pixels, its height in points.
#[derive(Clone, Copy, PartialEq, Debug)]
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub struct Band {
    x: i32,
    y: i32,
    width: i32,
    points: f32,
    scale: f32,
}

impl Band {
    /// None where it can't be had: an X11 strut reaches in from the edge of the whole desktop, so
    /// on a display under another it would take that one's space.
    pub fn on(screen: &Screen, all: &[Screen], points: f32) -> Option<Band> {
        let width = |s: &Screen| (s.size.0 * s.scale).round() as i32;
        let (x, y) = screen.position;
        let band = Band { x, y, width: width(screen), points, scale: screen.scale };
        let above = |s: &Screen| s.position.1 < y && s.position.0 < x + band.width && x < s.position.0 + width(s);
        (!cfg!(target_os = "linux") || !all.iter().any(above)).then_some(band)
    }

    /// _NET_WM_STRUT_PARTIAL: left, right, top, bottom, then each one's start and end along its edge.
    #[cfg(target_os = "linux")]
    fn strut(&self) -> [u32; 12] {
        let px = |v: i32| v.max(0) as u32;
        let mut strut = [0; 12];
        strut[2] = px(self.y + (self.points * self.scale).ceil() as i32);
        (strut[8], strut[9]) = (px(self.x), px(self.x + self.width - 1));
        strut
    }
}

/// The band reserved now; dropping it releases the space.
#[derive(Default)]
pub struct Reserved {
    band: Option<Band>,
    #[cfg(not(target_os = "macos"))]
    native: Option<native::Bar>,
}

impl Reserved {
    /// Call it as often as you like: it does nothing until the band changes.
    pub fn set(&mut self, band: Option<Band>) {
        if self.band == band { return }
        self.band = band;
        #[cfg(not(target_os = "macos"))]
        {
            // Windows would put the new one below the old. Elsewhere the new one comes first, so windows move once.
            if cfg!(windows) { self.native = None }
            let next = band.and_then(|b| native::Bar::new(b).map_err(|e| eprintln!("Ripple: could not keep windows below the Island: {e}")).ok());
            self.native = next;
        }
    }
}

#[cfg(target_os = "linux")]
mod native {
    use x11rb::connection::Connection;
    use x11rb::properties::{WmHints, WmSizeHints, WmSizeHintsSpecification};
    use x11rb::protocol::shape::{ConnectionExt as _, SK, SO};
    use x11rb::protocol::xproto::{AtomEnum, ClipOrdering, ConnectionExt as _, CreateWindowAux, PropMode, WindowClass};
    use x11rb::wrapper::ConnectionExt as _;

    /// The connection that owns the dock window: the window goes when it closes.
    pub struct Bar(#[allow(dead_code)] x11rb::rust_connection::RustConnection);

    impl Bar {
        pub fn new(band: super::Band) -> Result<Bar, Box<dyn std::error::Error>> {
            let (conn, screen) = x11rb::connect(None)?;
            let root = conn.setup().roots[screen].root;
            let window = conn.generate_id()?;
            let atom = |name: &str| -> Result<u32, Box<dyn std::error::Error>> { Ok(conn.intern_atom(false, name.as_bytes())?.reply()?.atom) };
            let atoms = |names: &[&str]| names.iter().map(|n| atom(n)).collect::<Result<Vec<u32>, _>>();
            let at = |v: i32| v.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
            conn.create_window(x11rb::COPY_DEPTH_FROM_PARENT, window, root, at(band.x), at(band.y), 1, 1, 0, WindowClass::INPUT_OUTPUT, x11rb::COPY_FROM_PARENT, &CreateWindowAux::new())?.check()?;
            // No pixel of it shows or takes the pointer.
            for kind in [SK::BOUNDING, SK::INPUT] { conn.shape_rectangles(SO::SET, kind, ClipOrdering::UNSORTED, window, 0, 0, &[])?; }
            let strut = band.strut();
            for (name, kind, value) in [
                ("_NET_WM_WINDOW_TYPE", AtomEnum::ATOM, atoms(&["_NET_WM_WINDOW_TYPE_DOCK"])?),
                ("_NET_WM_STATE", AtomEnum::ATOM, atoms(&["_NET_WM_STATE_STICKY", "_NET_WM_STATE_SKIP_TASKBAR", "_NET_WM_STATE_SKIP_PAGER", "_NET_WM_STATE_BELOW"])?),
                ("_NET_WM_DESKTOP", AtomEnum::CARDINAL, vec![u32::MAX]),
                ("_NET_WM_STRUT", AtomEnum::CARDINAL, strut[..4].to_vec()),
                ("_NET_WM_STRUT_PARTIAL", AtomEnum::CARDINAL, strut.to_vec()),
            ] { conn.change_property32(PropMode::REPLACE, window, atom(name)?, kind, &value)?; }
            conn.change_property8(PropMode::REPLACE, window, AtomEnum::WM_CLASS, AtomEnum::STRING, b"ripple-space\0Ripple\0")?;
            conn.change_property8(PropMode::REPLACE, window, AtomEnum::WM_NAME, AtomEnum::STRING, b"Ripple")?;
            WmHints { input: Some(false), ..Default::default() }.set(&conn, window)?;
            WmSizeHints { position: Some((WmSizeHintsSpecification::UserSpecified, band.x, band.y)), ..Default::default() }.set_normal_hints(&conn, window)?;
            conn.map_window(window)?.check()?;
            Ok(Bar(conn))
        }
    }
}

#[cfg(windows)]
mod native {
    use std::cell::Cell;
    use std::sync::atomic::{AtomicU32, Ordering};

    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows_sys::Win32::UI::Shell::{ABE_TOP, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, ABN_POSCHANGED, APPBARDATA, SHAppBarMessage};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    use super::Band;

    /// What Explorer tells the app bar with.
    const NOTIFY: u32 = WM_USER + 1;
    /// "TaskbarCreated": Explorer started again and knows no app bars.
    static TASKBAR: AtomicU32 = AtomicU32::new(0);

    thread_local! {
        /// The thread's band, and the rect it last had reserved.
        static BAND: Cell<Option<Band>> = const { Cell::new(None) };
        static PLACED: Cell<[i32; 4]> = const { Cell::new([0; 4]) };
    }

    /// The hidden app bar window, on a thread of its own: Explorer's calls never wait for the UI.
    pub struct Bar(isize);

    impl Bar {
        pub fn new(band: Band) -> Result<Bar, String> {
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                BAND.set(Some(band));
                let class: Vec<u16> = "RippleSpace\0".encode_utf16().collect();
                let created: Vec<u16> = "TaskbarCreated\0".encode_utf16().collect();
                // SAFETY: NUL-terminated names that outlive the calls; the window is this thread's own.
                unsafe {
                    TASKBAR.store(RegisterWindowMessageW(created.as_ptr()), Ordering::Relaxed);
                    let module = GetModuleHandleW(std::ptr::null());
                    let mut wc: WNDCLASSW = std::mem::zeroed();
                    wc.lpfnWndProc = Some(proc);
                    (wc.hInstance, wc.lpszClassName) = (module, class.as_ptr());
                    RegisterClassW(&wc);
                    let hwnd = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, class.as_ptr(), class.as_ptr(), WS_POPUP, band.x, band.y, 1, 1, std::ptr::null_mut(), std::ptr::null_mut(), module, std::ptr::null());
                    let _ = tx.send(hwnd as isize);
                    if hwnd.is_null() { return }
                    register(hwnd);
                    let mut msg: MSG = std::mem::zeroed();
                    while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 { DispatchMessageW(&msg); }
                }
            });
            match rx.recv() { Ok(hwnd) if hwnd != 0 => Ok(Bar(hwnd)), _ => Err("no window for the app bar".into()) }
        }
    }

    impl Drop for Bar {
        fn drop(&mut self) {
            // Sent, not posted: the space is free before Ripple exits. Explorer may hang, so not for ever.
            // SAFETY: a window of this process; a stale handle only makes the call fail.
            unsafe { SendMessageTimeoutW(self.0 as HWND, WM_CLOSE, 0, 0, SMTO_NORMAL, 2000, std::ptr::null_mut()) };
        }
    }

    fn data(hwnd: HWND) -> APPBARDATA {
        // SAFETY: all zeros is a valid APPBARDATA.
        let mut data: APPBARDATA = unsafe { std::mem::zeroed() };
        (data.cbSize, data.hWnd, data.uCallbackMessage, data.uEdge) = (size_of::<APPBARDATA>() as u32, hwnd, NOTIFY, ABE_TOP);
        data
    }

    /// SAFETY: `hwnd` is this thread's window, here and below.
    unsafe fn register(hwnd: HWND) {
        PLACED.set([0; 4]);
        // SAFETY: a filled APPBARDATA that outlives the call.
        unsafe {
            if SHAppBarMessage(ABM_NEW, &mut data(hwnd)) == 0 { eprintln!("Ripple: Explorer took no app bar; windows can cover the Island"); return }
            place(hwnd);
        }
    }

    /// Reserves the band on the display as it is now. Below a taskbar at the top, only what the
    /// Island needs past it.
    unsafe fn place(hwnd: HWND) {
        let Some(band) = BAND.get() else { return };
        // SAFETY: sized structs that outlive the calls.
        unsafe {
            let monitor = MonitorFromPoint(POINT { x: band.x, y: band.y }, MONITOR_DEFAULTTOPRIMARY);
            let mut info: MONITORINFO = std::mem::zeroed();
            info.cbSize = size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(monitor, &mut info) == 0 { return }
            let (mut dpi, mut dpi_y) = (0, 0);
            let scale = if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y) == 0 { dpi as f32 / 96.0 } else { band.scale };
            let bottom = info.rcMonitor.top + (band.points * scale).ceil() as i32;
            let mut bar = data(hwnd);
            bar.rc = RECT { bottom, ..info.rcMonitor };
            SHAppBarMessage(ABM_QUERYPOS, &mut bar);
            bar.rc.bottom = bottom.max(bar.rc.top);
            let rect = [bar.rc.left, bar.rc.top, bar.rc.right, bar.rc.bottom];
            // Explorer answers each change with ABN_POSCHANGED: asking again for the same would never end.
            if PLACED.replace(rect) == rect { return }
            SHAppBarMessage(ABM_SETPOS, &mut bar);
            SetWindowPos(hwnd, std::ptr::null_mut(), bar.rc.left, bar.rc.top, bar.rc.right - bar.rc.left, bar.rc.bottom - bar.rc.top, SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }

    unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        // SAFETY: this thread's window, and the arguments Windows passed in.
        unsafe {
            match msg {
                NOTIFY => { if w as u32 == ABN_POSCHANGED { place(hwnd) } 0 }
                WM_DISPLAYCHANGE | WM_DPICHANGED => { place(hwnd); 0 }
                WM_CLOSE => { SHAppBarMessage(ABM_REMOVE, &mut data(hwnd)); DestroyWindow(hwnd); 0 }
                WM_DESTROY => { PostQuitMessage(0); 0 }
                _ if msg != 0 && msg == TASKBAR.load(Ordering::Relaxed) => { register(hwnd); 0 }
                _ => DefWindowProcW(hwnd, msg, w, l),
            }
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    fn screen(position: (i32, i32), size: (f32, f32), scale: f32) -> Screen {
        Screen { name: String::new(), target: rune::DisplayTarget::Primary, size, scale, origin: (0.0, 0.0), extent: (0.0, 0.0), position, primary: false }
    }

    #[test]
    fn a_strut_spans_its_display_in_desktop_pixels() {
        let strut = |s: &Screen, all: &[Screen]| Band::on(s, all, 60.0).map(|b| b.strut());
        let (left, right) = (screen((0, 0), (1920.0, 1080.0), 1.0), screen((1920, 0), (1280.0, 720.0), 2.0));
        let all = [left.clone(), right.clone()];
        assert_eq!(strut(&left, &all), Some([0, 0, 60, 0, 0, 0, 0, 0, 0, 1919, 0, 0]));
        assert_eq!(strut(&right, &all), Some([0, 0, 120, 0, 0, 0, 0, 0, 1920, 4479, 0, 0]), "at its own scale");

        let lower = screen((1920, 200), (1280.0, 720.0), 1.0);
        assert_eq!(strut(&lower, &[left.clone(), lower.clone()]).map(|s| s[2]), Some(260), "from the desktop's top");
        let under = screen((100, 1080), (1280.0, 720.0), 1.0);
        assert_eq!(strut(&under, &[left, under.clone()]), None, "it would take the display above");
    }
}
