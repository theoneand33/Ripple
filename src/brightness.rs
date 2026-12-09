//! The brightness of each display that can be set. Everything here blocks, so callers run it off the UI
//! thread. Built-in panels answer at once; external monitors take DDC/CI, which is slow to find and to
//! write. macOS has no public API for DDC, so there only the displays it dims itself count.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Display {
    pub id: String,
    pub name: String,
    pub percent: u8,
    /// The display's own range, which `percent` is a share of.
    range: (u32, u32),
}

impl Display {
    fn new(id: impl Into<String>, name: impl Into<String>, level: u32, range: (u32, u32)) -> Option<Display> {
        let (min, max) = range;
        if max <= min { return None }
        let percent = (f64::from(level.clamp(min, max) - min) / f64::from(max - min) * 100.0).round() as u8;
        Some(Display { id: id.into(), name: name.into(), percent, range })
    }

    /// `percent` in the display's own range; never below its lowest step, as 0 turns some panels off.
    fn level(&self, percent: u8) -> u32 {
        let (min, max) = self.range;
        (min + (f64::from(max - min) * f64::from(percent.min(100)) / 100.0).round() as u32).max(1)
    }

    /// For scenes and tests.
    pub fn sample(name: &str, percent: u8) -> Display { Display { id: name.into(), name: name.into(), percent, range: (0, 100) } }
}

/// Numbers displays that share a name.
fn unique_names(mut displays: Vec<Display>) -> Vec<Display> {
    for i in 1..displays.len() {
        let base = displays[i].name.clone();
        let mut n = 2;
        while displays[..i].iter().any(|d| d.name == displays[i].name) { displays[i].name = format!("{base} ({n})"); n += 1 }
    }
    displays
}

/// The displays the OS dims itself: the built-in panel, and on macOS Apple's own monitors.
pub fn built_in() -> Vec<Display> { unique_names(os::built_in()) }

pub fn set_built_in(display: &Display, percent: u8) { os::set_built_in(display, percent) }

/// The monitors that take DDC/CI. Can take seconds.
pub fn external() -> Vec<Display> {
    #[cfg(not(target_os = "macos"))]
    { unique_names(os::external()) }
    #[cfg(target_os = "macos")]
    { Vec::new() }
}

#[cfg_attr(target_os = "macos", allow(unused_variables))]
pub fn set_external(display: &Display, percent: u8) {
    #[cfg(not(target_os = "macos"))]
    os::set_external(display, percent)
}

/// What a panel is called: the OS gives no better name.
const BUILT_IN: &str = "Built-in display";

#[cfg(any(target_os = "linux", test))]
mod linux {
    use std::path::{Path, PathBuf};

    /// The backlight that dims the panel. A laptop can list several for one panel: the firmware's own
    /// comes first, then the platform's, then the graphics card's, as the kernel advises; of those, not
    /// one on a card whose panel is off.
    pub fn backlight(root: &Path) -> Option<PathBuf> {
        let read = |dir: &Path, name: &str| std::fs::read_to_string(dir.join(name)).map(|t| t.trim().to_string()).unwrap_or_default();
        let dirs = std::fs::read_dir(root).ok()?.flatten().map(|e| e.path()).filter(|d| read(d, "device/enabled") != "disabled");
        dirs.min_by_key(|d| (match read(d, "type").as_str() { "firmware" => 0, "platform" => 1, _ => 2 }, d.clone()))
    }

    /// Each monitor's I2C bus and model in `ddcutil detect --brief`. A laptop's panel and a monitor that
    /// doesn't answer come under "Invalid display".
    pub fn monitors(detected: &str) -> Vec<(String, String)> {
        let mut found: Vec<(String, String)> = Vec::new();
        let mut valid = false;
        for line in detected.lines() {
            if !line.starts_with(char::is_whitespace) { valid = line.starts_with("Display "); continue }
            if !valid { continue }
            let line = line.trim();
            if let Some(bus) = line.strip_prefix("I2C bus:").and_then(|b| b.trim().strip_prefix("/dev/i2c-")) { found.push((bus.into(), "Monitor".into())) }
            // Maker, model, serial number.
            if let (Some(id), Some(last)) = (line.strip_prefix("Monitor:"), found.last_mut())
                && let Some(model) = id.split(':').nth(1).map(str::trim).filter(|m| !m.is_empty()) { last.1 = model.into() }
        }
        found
    }

    /// The level and its maximum in `ddcutil getvcp 10 --brief`: "VCP 10 C 50 100".
    pub fn vcp(out: &str) -> Option<(u32, u32)> {
        let mut parts = out.lines().find_map(|l| l.trim().strip_prefix("VCP 10 C "))?.split_whitespace().map(|n| n.parse().ok());
        Some((parts.next()??, parts.next()??))
    }
}

#[cfg(target_os = "linux")]
mod os {
    use super::{BUILT_IN, Display, linux};
    use crate::system::output;

    const LOGIND: &str = "org.freedesktop.login1";
    /// The caller's own session, or the one on its user's screen.
    const SESSION: &str = "/org/freedesktop/login1/session/auto";
    const INTERFACE: &str = "org.freedesktop.login1.Session";

    pub fn built_in() -> Vec<Display> {
        let read = || {
            let dir = linux::backlight(std::path::Path::new("/sys/class/backlight"))?;
            let number = |name: &str| std::fs::read_to_string(dir.join(name)).ok()?.trim().parse::<u32>().ok();
            let display = Display::new(dir.file_name()?.to_string_lossy(), BUILT_IN, number("brightness")?, (0, number("max_brightness")?))?;
            // Without logind's session it could be read but not set.
            let bus = zbus::blocking::Connection::system().ok()?;
            bus.call_method(Some(LOGIND), SESSION, Some("org.freedesktop.DBus.Properties"), "Get", &(INTERFACE, "Id")).ok()?;
            Some(display)
        };
        read().into_iter().collect()
    }

    /// logind lets the user on the screen set it without root.
    pub fn set_built_in(display: &Display, percent: u8) {
        let set = || zbus::blocking::Connection::system()?.call_method(Some(LOGIND), SESSION, Some(INTERFACE), "SetBrightness", &("backlight", display.id.as_str(), display.level(percent)));
        if let Err(e) = set() { eprintln!("Ripple: could not set the brightness: {e}") }
    }

    /// Through `ddcutil`, where it is installed and the user may use I2C.
    pub fn external() -> Vec<Display> {
        linux::monitors(&output("ddcutil", &["detect", "--brief"]).unwrap_or_default()).into_iter().filter_map(|(bus, name)| {
            let (now, max) = linux::vcp(&output("ddcutil", &["getvcp", "10", "--brief", "--bus", &bus])?)?;
            Display::new(bus, name, now, (0, max))
        }).collect()
    }

    /// Not read back: that doubles the time a drag's next step waits.
    pub fn set_external(display: &Display, percent: u8) { output("ddcutil", &["setvcp", "10", &display.level(percent).to_string(), "--bus", &display.id, "--noverify"]); }
}

#[cfg(windows)]
mod os {
    use std::collections::HashMap;

    use windows_sys::Win32::Devices::Display::*;
    use windows_sys::Win32::Foundation::{LPARAM, RECT};
    use windows_sys::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW};

    use super::{BUILT_IN, Display};
    use crate::system::{powershell_brightness, ps_quote};

    /// Panels, through WMI: one line each, "level instance".
    pub fn built_in() -> Vec<Display> {
        powershell_brightness("Get-CimInstance -Namespace root/wmi -ClassName WmiMonitorBrightness -ErrorAction Stop | ForEach-Object { \"$($_.CurrentBrightness) $($_.InstanceName)\" }")
            .lines().filter_map(|l| { let (level, id) = l.trim().split_once(' ')?; Display::new(id, BUILT_IN, level.parse().ok()?, (0, 100)) }).collect()
    }

    pub fn set_built_in(display: &Display, percent: u8) {
        powershell_brightness(&format!("Get-CimInstance -Namespace root/wmi -ClassName WmiMonitorBrightnessMethods -ErrorAction Stop | Where-Object {{ $_.InstanceName -eq '{}' }} | Invoke-CimMethod -MethodName WmiSetBrightness -Arguments @{{ Timeout = [uint32]0; Brightness = [byte]{} }} | Out-Null", ps_quote(&display.id), display.level(percent)));
    }

    /// Calls `f` with each DDC monitor: its id (the Windows display, and which monitor on it), its name
    /// and a handle good only inside the call.
    fn each_monitor(mut f: impl FnMut(String, String, windows_sys::Win32::Foundation::HANDLE)) {
        unsafe extern "system" fn add(monitor: HMONITOR, _: HDC, _: *mut RECT, list: LPARAM) -> i32 {
            // SAFETY: `list` is the Vec below, alive for the whole enumeration.
            unsafe { (*(list as *mut Vec<HMONITOR>)).push(monitor) };
            1
        }
        let mut monitors: Vec<HMONITOR> = Vec::new();
        // SAFETY: `add` runs only during this call, with a pointer to `monitors`.
        unsafe { EnumDisplayMonitors(std::ptr::null_mut(), std::ptr::null(), Some(add), (&raw mut monitors) as LPARAM) };
        let names = names();
        for monitor in monitors {
            // SAFETY: structs of the sizes the calls are told; the handles are destroyed once used.
            unsafe {
                let mut info: MONITORINFOEXW = std::mem::zeroed();
                info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
                if GetMonitorInfoW(monitor, (&raw mut info).cast()) == 0 { continue }
                let device = wide(&info.szDevice);
                // A panel has its slider through WMI.
                let Some(named) = names.get(&device) else { continue };
                let mut count = 0;
                if GetNumberOfPhysicalMonitorsFromHMONITOR(monitor, &mut count) == 0 || count == 0 { continue }
                let mut physical: Vec<PHYSICAL_MONITOR> = vec![std::mem::zeroed(); count as usize];
                if GetPhysicalMonitorsFromHMONITOR(monitor, count, physical.as_mut_ptr()) == 0 { continue }
                for (i, p) in physical.iter().enumerate() {
                    f(format!("{device} {i}"), named.get(i).filter(|n| !n.is_empty()).cloned().unwrap_or_else(|| "Monitor".into()), p.hPhysicalMonitor);
                }
                DestroyPhysicalMonitors(count, physical.as_ptr());
            }
        }
    }

    fn wide(text: &[u16]) -> String { String::from_utf16_lossy(&text[..text.iter().position(|c| *c == 0).unwrap_or(text.len())]) }

    /// The model of each external monitor, by Windows display ("\\.\DISPLAY1", several when mirrored).
    /// The monitor handles themselves are all called "Generic PnP Monitor".
    fn names() -> HashMap<String, Vec<String>> {
        let mut names: HashMap<String, Vec<String>> = HashMap::new();
        // SAFETY: buffers of the counts Windows asked for, and structs whose header says their size.
        unsafe {
            let (mut paths, mut modes) = (0, 0);
            if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths, &mut modes) != 0 { return names }
            let mut path: Vec<DISPLAYCONFIG_PATH_INFO> = vec![std::mem::zeroed(); paths as usize];
            let mut mode: Vec<DISPLAYCONFIG_MODE_INFO> = vec![std::mem::zeroed(); modes as usize];
            if QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut paths, path.as_mut_ptr(), &mut modes, mode.as_mut_ptr(), std::ptr::null_mut()) != 0 { return names }
            for p in &path[..paths as usize] {
                let mut source: DISPLAYCONFIG_SOURCE_DEVICE_NAME = std::mem::zeroed();
                source.header = DISPLAYCONFIG_DEVICE_INFO_HEADER { r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32, adapterId: p.sourceInfo.adapterId, id: p.sourceInfo.id };
                let mut target: DISPLAYCONFIG_TARGET_DEVICE_NAME = std::mem::zeroed();
                target.header = DISPLAYCONFIG_DEVICE_INFO_HEADER { r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, size: size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32, adapterId: p.targetInfo.adapterId, id: p.targetInfo.id };
                if DisplayConfigGetDeviceInfo(&mut source.header) != 0 || DisplayConfigGetDeviceInfo(&mut target.header) != 0 { continue }
                if matches!(target.outputTechnology, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS) { continue }
                names.entry(wide(&source.viewGdiDeviceName)).or_default().push(wide(&target.monitorFriendlyDeviceName));
            }
        }
        names
    }

    pub fn external() -> Vec<Display> {
        let mut found = Vec::new();
        each_monitor(|id, name, handle| {
            let (mut min, mut now, mut max) = (0, 0, 0);
            // SAFETY: an open monitor handle; one without DDC only makes the call fail.
            if unsafe { GetMonitorBrightness(handle, &mut min, &mut now, &mut max) } != 0 { found.extend(Display::new(id, name, now, (min, max))) }
        });
        found
    }

    pub fn set_external(display: &Display, percent: u8) {
        // SAFETY: an open monitor handle.
        each_monitor(|id, _, handle| if id == display.id { unsafe { SetMonitorBrightness(handle, display.level(percent)); } });
    }
}

#[cfg(target_os = "macos")]
mod os {
    use super::{BUILT_IN, Display};
    use crate::mac;

    pub fn built_in() -> Vec<Display> {
        mac::display_levels().into_iter().filter_map(|(id, built_in, level)| Display::new(id.to_string(), if built_in { BUILT_IN } else { "Apple display" }, (level * 100.0).round() as u32, (0, 100))).collect()
    }

    pub fn set_built_in(display: &Display, percent: u8) { if let Ok(id) = display.id.parse() { mac::set_display_level(id, display.level(percent) as f32 / 100.0) } }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percents_map_to_a_displays_own_range_and_back() {
        let d = Display::new("a", "A", 96_000, (0, 120_000)).unwrap();
        assert_eq!((d.percent, d.level(50), d.level(100)), (80, 60_000, 120_000));
        assert_eq!(d.level(0), 1, "0 turns some panels off");
        let d = Display::new("b", "B", 60, (20, 100)).unwrap();
        assert_eq!((d.percent, d.level(0), d.level(50)), (50, 20, 60));
        assert!(Display::new("c", "C", 0, (0, 0)).is_none(), "nothing to set");
    }

    #[test]
    fn same_monitors_are_numbered() {
        let names = unique_names(vec![Display::sample("U2720Q", 1), Display::sample("U2720Q", 2), Display::sample("U2720Q", 3)]).into_iter().map(|d| d.name).collect::<Vec<_>>();
        assert_eq!(names, ["U2720Q", "U2720Q (2)", "U2720Q (3)"]);
    }

    #[test]
    fn one_backlight_stands_for_the_panel() {
        let root = std::env::temp_dir().join(format!("ripple-backlight-{}", std::process::id()));
        let add = |name: &str, kind: &str, enabled: &str| {
            std::fs::create_dir_all(root.join(name).join("device")).unwrap();
            std::fs::write(root.join(name).join("type"), format!("{kind}\n")).unwrap();
            std::fs::write(root.join(name).join("device/enabled"), format!("{enabled}\n")).unwrap();
        };
        let chosen = || linux::backlight(&root).and_then(|d| Some(d.file_name()?.to_string_lossy().into_owned()));
        assert_eq!(chosen(), None);
        add("a_nvidia", "raw", "disabled");
        assert_eq!(chosen(), None);
        add("intel_backlight", "raw", "enabled");
        assert_eq!(chosen().as_deref(), Some("intel_backlight"));
        add("z_firmware", "firmware", "enabled");
        assert_eq!(chosen().as_deref(), Some("z_firmware"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn ddcutil_lists_monitors_and_levels() {
        let detected = "Invalid display\n   I2C bus:  /dev/i2c-3\n   DRM connector:  card1-eDP-1\n   Monitor:  AUO::\n\nDisplay 1\n   I2C bus:  /dev/i2c-5\n   DRM connector:  card1-DP-1\n   Monitor:  DEL:DELL U2720Q:ABC123\n\nDisplay 2\n   I2C bus:  /dev/i2c-12\n   Monitor:  XXX::\n";
        assert_eq!(linux::monitors(detected), [("5".to_string(), "DELL U2720Q".to_string()), ("12".into(), "Monitor".into())]);
        assert_eq!(linux::vcp("VCP 10 C 45 100"), Some((45, 100)));
        assert_eq!(linux::vcp("VCP 10 ERR"), None);
    }
}
