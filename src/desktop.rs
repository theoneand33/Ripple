//! The desktop's own switches: dark theme, Night Light and Do Not Disturb. Each reads None where the
//! desktop has no supported way to both read and set it. Everything here blocks, so callers run it off the
//! UI thread.
//!
//! Windows keeps Night Light and Do Not Disturb in undocumented registry blobs, and macOS has no public API
//! for Night Shift and Focus: there only the theme switches.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Switch { Dark, NightLight, Quiet }

pub fn read(s: Switch) -> Option<bool> { os::read(s) }

/// Switches and waits until the desktop says so, or a moment when it doesn't. One at a time, so two
/// quick presses end on the second.
pub fn set(s: Switch, on: bool) {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    if os::read(s).is_none_or(|now| now == on) { return }
    os::set(s, on);
    for _ in 0..20 {
        if os::read(s) == Some(on) { return }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

#[cfg(any(target_os = "linux", test))]
mod linux {
    use super::Switch;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Desktop { Gnome, Plasma }

    /// From `XDG_CURRENT_DESKTOP`. Budgie calls itself "Budgie:GNOME" but has its own panel and notifications.
    pub fn desktop(current: &str) -> Option<Desktop> {
        let is = |name: &str| current.split(':').any(|d| d.eq_ignore_ascii_case(name));
        if is("KDE") { Some(Desktop::Plasma) } else if is("GNOME") && !is("Budgie") { Some(Desktop::Gnome) } else { None }
    }

    /// A switch's GNOME setting: schema, key, and its values on and off. Off is what GNOME's own switch
    /// writes: its 'default' theme is the light one.
    pub fn gnome(s: Switch) -> [&'static str; 4] {
        match s {
            Switch::Dark => ["org.gnome.desktop.interface", "color-scheme", "'prefer-dark'", "'default'"],
            Switch::NightLight => ["org.gnome.settings-daemon.plugins.color", "night-light-enabled", "true", "false"],
            Switch::Quiet => ["org.gnome.desktop.notifications", "show-banners", "false", "true"],
        }
    }

    /// The colour schemes in `plasma-apply-colorscheme --list-schemes`, and which is in use: " * Name",
    /// with "(current color scheme)" after that one.
    pub fn schemes(list: &str) -> (Vec<&str>, Option<&str>) {
        let lines = || list.lines().filter_map(|l| l.trim_start().strip_prefix("* "));
        let name = |l: &'_ str| l.split(" (").next().map_or(0, |n| n.trim_end().len());
        (lines().map(|l| &l[..name(l)]).collect(), lines().find(|l| l.contains(" (")).map(|l| &l[..name(l)]))
    }

    /// The scheme to switch to: the one the user last had on that side, else Breeze's.
    pub fn scheme<'a>(all: &[&'a str], last: &str, dark: bool) -> Option<&'a str> {
        let has = |name: &str| all.iter().find(|s| **s == name).copied();
        has(last).or_else(|| has(if dark { "BreezeDark" } else { "BreezeLight" }))
    }
}

#[cfg(target_os = "linux")]
mod os {
    use super::Switch;
    use super::linux::{self, Desktop};
    use crate::system::output;
    use zbus::zvariant::{OwnedValue, Value};

    fn desktop() -> Option<Desktop> { linux::desktop(&std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default()) }

    pub fn read(s: Switch) -> Option<bool> {
        match desktop()? {
            Desktop::Gnome => { let [schema, key, on, _] = linux::gnome(s); output("gsettings", &["get", schema, key]).map(|v| v == on) }
            Desktop::Plasma => match s {
                // What Plasma tells apps: 1 is dark, 2 light. It can be set only with Plasma's own tool.
                Switch::Dark => {
                    schemes()?;
                    let reply = bus()?.call_method(Some("org.freedesktop.portal.Desktop"), "/org/freedesktop/portal/desktop", Some("org.freedesktop.portal.Settings"), "Read", &("org.freedesktop.appearance", "color-scheme")).ok()?;
                    // A variant in a variant.
                    let body = reply.body();
                    let mut value = &Value::from(body.deserialize::<OwnedValue>().ok()?);
                    while let Value::Value(inner) = value { value = inner }
                    match value { Value::U32(1) => Some(true), Value::U32(2) => Some(false), _ => None }
                }
                Switch::NightLight => { let night = |p| property("org.kde.KWin", "/org/kde/KWin/NightLight", "org.kde.KWin.NightLight", p); if night("available")? { night("enabled") } else { None } }
                Switch::Quiet => property("org.freedesktop.Notifications", "/org/freedesktop/Notifications", "org.freedesktop.Notifications", "Inhibited"),
            },
        }
    }

    pub fn set(s: Switch, on: bool) {
        match desktop() {
            Some(Desktop::Gnome) => { let [schema, key, yes, no] = linux::gnome(s); output("gsettings", &["set", schema, key, if on { yes } else { no }]); }
            Some(Desktop::Plasma) => match s {
                Switch::Dark => set_scheme(on),
                // KWin watches its file, and `--notify` tells it to look.
                Switch::NightLight => { output("kwriteconfig6", &["--notify", "--file", "kwinrc", "--group", "NightColor", "--key", "Active", "--type", "bool", if on { "true" } else { "false" }]); }
                // The shell's own shortcut: it alone can also end what an app or a full screen window asked
                // for. It flips, and `set` calls only when the state differs.
                Switch::Quiet => { let _ = bus().map(|b| b.call_method(Some("org.kde.kglobalaccel"), "/component/plasmashell", Some("org.kde.kglobalaccel.Component"), "invokeShortcut", &"toggle do not disturb")); }
            },
            None => {}
        }
    }

    /// The session bus. A service that hangs must not hold the switches up for good.
    fn bus() -> Option<zbus::blocking::Connection> { zbus::blocking::connection::Builder::session().ok()?.method_timeout(std::time::Duration::from_secs(5)).build().ok() }

    fn property(service: &str, path: &str, interface: &str, name: &str) -> Option<bool> {
        let reply = bus()?.call_method(Some(service), path, Some("org.freedesktop.DBus.Properties"), "Get", &(interface, name)).ok()?;
        bool::try_from(reply.body().deserialize::<OwnedValue>().ok()?).ok()
    }

    /// Untranslated, for `linux::schemes`.
    fn schemes() -> Option<String> { output("env", &["LC_ALL=C.UTF-8", "LANGUAGE=C", "plasma-apply-colorscheme", "--list-schemes"]) }

    /// Keeps the scheme being left in the app folder, so switching back returns to the user's own.
    fn set_scheme(dark: bool) {
        let Some(list) = schemes() else { return };
        let (all, current) = linux::schemes(&list);
        let kept = |dark: bool| crate::paths::app_dir().map(|d| d.join(if dark { "dark-scheme" } else { "light-scheme" }));
        let last = kept(dark).and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default();
        let Some(next) = linux::scheme(&all, last.trim(), dark).filter(|n| current != Some(*n)) else { return };
        if let (Some(file), Some(current)) = (kept(!dark), current) { let _ = crate::paths::write_atomic(&file, current); }
        output("plasma-apply-colorscheme", &[next]);
    }
}

#[cfg(windows)]
mod os {
    use super::Switch;
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, REG_DWORD, RRF_RT_REG_DWORD, RegGetValueW, RegSetKeyValueW};
    use windows_sys::Win32::UI::WindowsAndMessaging::{HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE};
    use windows_sys::w;

    const THEME: windows_sys::core::PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");

    /// The theme apps get; light until it is first changed.
    pub fn read(s: Switch) -> Option<bool> {
        if s != Switch::Dark { return None }
        let (mut light, mut size) = (1u32, 4u32);
        // SAFETY: a read into 4 bytes, the size the call is given.
        let code = unsafe { RegGetValueW(HKEY_CURRENT_USER, THEME, w!("AppsUseLightTheme"), RRF_RT_REG_DWORD, std::ptr::null_mut(), (&raw mut light).cast(), &mut size) };
        Some(code == 0 && light == 0)
    }

    /// Apps and the taskbar together, as "Choose your mode" in Settings does, then tells open windows.
    pub fn set(s: Switch, on: bool) {
        if s != Switch::Dark { return }
        let light = u32::from(!on);
        // SAFETY: writes of 4 bytes, the size the calls are given, and a string that outlives the broadcast.
        unsafe {
            for name in [w!("AppsUseLightTheme"), w!("SystemUsesLightTheme")] { RegSetKeyValueW(HKEY_CURRENT_USER, THEME, name, REG_DWORD, (&raw const light).cast(), 4); }
            SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, 0, w!("ImmersiveColorSet") as isize, SMTO_ABORTIFHUNG, 200, std::ptr::null_mut());
        }
    }
}

#[cfg(target_os = "macos")]
mod os {
    use super::Switch;
    use crate::system::output;

    /// From the defaults, as asking System Events would ask the user for leave whenever Controls opens. The
    /// key is there only while dark.
    pub fn read(s: Switch) -> Option<bool> { (s == Switch::Dark).then(|| output("defaults", &["read", "-g", "AppleInterfaceStyle"]).is_some_and(|v| v == "Dark")) }

    /// macOS asks the user once to let Ripple control System Events.
    pub fn set(s: Switch, on: bool) { if s == Switch::Dark { output("osascript", &["-e", &format!("tell application \"System Events\" to tell appearance preferences to set dark mode to {on}")]); } }
}

#[cfg(test)]
mod tests {
    use super::Switch;
    use super::linux::{Desktop, desktop, gnome, scheme, schemes};

    #[test]
    fn only_desktops_that_can_be_asked_have_switches() {
        assert_eq!(["GNOME", "ubuntu:GNOME", "KDE", "Budgie:GNOME", "sway", ""].map(desktop), [Some(Desktop::Gnome), Some(Desktop::Gnome), Some(Desktop::Plasma), None, None, None]);
        let [_, key, on, off] = gnome(Switch::Quiet);
        assert_eq!((key, on, off), ("show-banners", "false", "true"), "Do Not Disturb is banners off");
    }

    #[test]
    fn plasma_returns_to_the_users_own_scheme() {
        let (all, current) = schemes("You have the following color schemes on your system:\n * BreezeClassic\n * BreezeDark (current color scheme)\n * BreezeLight\n * Nord Light\n");
        assert_eq!((all.as_slice(), current), (["BreezeClassic", "BreezeDark", "BreezeLight", "Nord Light"].as_slice(), Some("BreezeDark")));
        assert_eq!(scheme(&all, "Nord Light", false), Some("Nord Light"));
        assert_eq!(scheme(&all, "", false), Some("BreezeLight"));
        assert_eq!(scheme(&all, "Uninstalled", true), Some("BreezeDark"));
        assert_eq!(scheme(&["Custom"], "", true), None);
    }
}
