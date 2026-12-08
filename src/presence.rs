//! Whether someone is at the computer: how long since the last key or mouse input, and whether
//! the screen is locked.
//!
//! - Linux: the X server's idle time, or Mutter's on GNOME Wayland; the lock from logind. A
//!   locker that doesn't tell logind (i3lock, swaylock) reads as unlocked: only idle time shows it.
//! - Windows and macOS: both from the system.

use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Presence {
    /// Since the last key or mouse input.
    pub idle: Duration,
    pub locked: bool,
}

/// Reads it again and again, keeping what it reads through open.
#[derive(Default)]
pub struct Watch {
    #[cfg(target_os = "linux")]
    session: Option<zbus::blocking::Connection>,
    #[cfg(target_os = "linux")]
    system: Option<zbus::blocking::Connection>,
}

impl Watch {
    /// Now, or why the system can't tell. Blocks; call it off the UI thread.
    #[cfg(target_os = "linux")]
    pub fn read(&mut self) -> Result<Presence, &'static str> {
        use zbus::blocking::connection::Builder;
        // Only GNOME gets here on Wayland (`platform::front`).
        let idle = if crate::system::wayland_session() {
            ask(&mut self.session, Builder::session, "org.gnome.Mutter.IdleMonitor", "/org/gnome/Mutter/IdleMonitor/Core", "org.gnome.Mutter.IdleMonitor", "GetIdletime", &())
                .and_then(|m| m.body().deserialize::<u64>()).map_err(|_| "GNOME doesn't tell Ripple when the computer is idle.")?
        } else {
            x11_idle().map_err(|_| "The X server doesn't tell Ripple when the computer is idle.")?
        };
        // No logind, or no session there: nothing says the screen is locked, and idle time still shows nobody is here.
        let locked = ask(&mut self.system, Builder::system, "org.freedesktop.login1", "/org/freedesktop/login1/session/auto", "org.freedesktop.DBus.Properties", "Get", &("org.freedesktop.login1.Session", "LockedHint"))
            .and_then(|m| Ok(bool::try_from(m.body().deserialize::<zbus::zvariant::OwnedValue>()?)?)).unwrap_or(false);
        Ok(Presence { idle: Duration::from_millis(idle), locked })
    }

    /// Now, or why the system can't tell.
    #[cfg(windows)]
    pub fn read(&mut self) -> Result<Presence, &'static str> {
        use windows_sys::Win32::System::RemoteDesktop::{WTS_CURRENT_SESSION, WTSFreeMemory, WTSINFOEXW, WTSQuerySessionInformationW, WTSSessionInfoEx};
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
        #[link(name = "kernel32")]
        unsafe extern "system" { fn GetTickCount() -> u32; }
        let mut last = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
        // SAFETY: a sized struct; GetTickCount takes nothing. Both count milliseconds on one clock that wraps.
        let idle = unsafe { if GetLastInputInfo(&mut last) == 0 { return Err("Windows doesn't tell Ripple when the computer is idle.") } GetTickCount().wrapping_sub(last.dwTime) };
        let (mut info, mut len) = (std::ptr::null_mut(), 0);
        // SAFETY: valid out pointers; the buffer is read only when it holds a whole level 1 WTSINFOEXW, then freed as the call asks.
        let locked = unsafe {
            if WTSQuerySessionInformationW(std::ptr::null_mut(), WTS_CURRENT_SESSION, WTSSessionInfoEx, &mut info, &mut len) == 0 || info.is_null() { return Err("Windows doesn't tell Ripple when the computer is locked.") }
            let ex = (len as usize >= size_of::<WTSINFOEXW>()).then(|| info.cast::<WTSINFOEXW>().read_unaligned());
            WTSFreeMemory(info.cast());
            // WTS_SESSIONSTATE_LOCK is 0, WTS_SESSIONSTATE_UNLOCK 1.
            match ex { Some(ex) if ex.Level == 1 => ex.Data.WTSInfoExLevel1.SessionFlags == 0, _ => return Err("Windows doesn't tell Ripple when the computer is locked.") }
        };
        Ok(Presence { idle: Duration::from_millis(idle.into()), locked })
    }

    /// Now, or why the system can't tell.
    #[cfg(target_os = "macos")]
    pub fn read(&mut self) -> Result<Presence, &'static str> {
        #[link(name = "CoreGraphics", kind = "framework")]
        unsafe extern "C" { fn CGEventSourceSecondsSinceLastEventType(state: i32, event: u32) -> f64; }
        // SAFETY: plain values: the combined session state (0) and any input event (kCGAnyInputEventType).
        let idle = unsafe { CGEventSourceSecondsSinceLastEventType(0, u32::MAX) };
        let idle = Duration::try_from_secs_f64(idle).map_err(|_| "macOS doesn't tell Ripple when the computer is idle.")?;
        Ok(Presence { idle, locked: crate::mac::screen_locked().ok_or("macOS doesn't tell Ripple when the computer is locked.")? })
    }
}

/// One D-Bus call on a connection kept in `slot`: opened when there is none, dropped when a call fails.
#[cfg(target_os = "linux")]
fn ask<A: serde::Serialize + zbus::zvariant::DynamicType>(
    slot: &mut Option<zbus::blocking::Connection>, open: fn() -> zbus::Result<zbus::blocking::connection::Builder<'static>>,
    to: &str, path: &str, interface: &str, method: &str, args: &A,
) -> zbus::Result<zbus::Message> {
    let conn = match slot.take() { Some(conn) => conn, None => open()?.method_timeout(Duration::from_secs(2)).build()? };
    let reply = conn.call_method(Some(to), path, Some(interface), method, args)?;
    *slot = Some(conn);
    Ok(reply)
}

/// Milliseconds since the X server last had input.
#[cfg(target_os = "linux")]
fn x11_idle() -> Result<u64, Box<dyn std::error::Error>> {
    use x11rb::connection::Connection;
    use x11rb::protocol::screensaver::ConnectionExt;
    let (conn, screen) = x11rb::connect(None)?;
    Ok(conn.screensaver_query_info(conn.setup().roots[screen].root)?.reply()?.ms_since_user_input.into())
}
