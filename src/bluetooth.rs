//! Bluetooth devices connected now, with the battery level of each that reports one.

/// A connected device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    /// Its Bluetooth address, which tells two devices of one name apart.
    pub address: String,
    pub name: String,
    /// Percent; None when the device or the OS doesn't say. Earbuds give the lower of the two.
    pub battery: Option<u8>,
}

/// The percents a low battery alerts at, each once per discharge.
const LOW: [u8; 3] = [5, 10, 20];
/// Above this the device was charged, so its alerts may show again. Past the first alert's level,
/// as a reading can waver by a few percent.
const CHARGED: u8 = 25;

/// The low battery alerts already shown: the level each device last alerted at, by address. Kept
/// while a device is away, so one that sleeps and reconnects doesn't repeat its alert.
#[derive(Default)]
pub struct LowAlerts(std::collections::HashMap<String, u8>);

impl LowAlerts {
    /// The first device that fell to a level it hasn't alerted at, now counted as alerted. Another
    /// one due waits for the next call. Levels are crossed, not met: headsets report in steps of 10 or more.
    pub fn next<'a>(&mut self, devices: &'a [Device]) -> Option<&'a Device> {
        devices.iter().find(|d| {
            let Some(battery) = d.battery else { return false };
            if battery > CHARGED { self.0.remove(&d.address); }
            let Some(level) = LOW.into_iter().find(|l| battery <= *l) else { return false };
            if self.0.get(&d.address).is_some_and(|alerted| *alerted <= level) { return false }
            self.0.insert(d.address.clone(), level);
            true
        })
    }
}

/// The devices connected now; none when the query fails. Blocks.
#[cfg(target_os = "linux")]
pub fn connected() -> Vec<Device> {
    use crate::system::output;
    let mut devices = parse_bluetoothctl(&output("bluetoothctl", &["devices", "Connected"]).unwrap_or_default());
    for d in &mut devices {
        d.battery = output("bluetoothctl", &["info", &d.address]).and_then(|info| info_battery(&info)).or_else(|| kernel_battery(&d.address));
    }
    devices
}

/// `bluetoothctl devices`: "Device AA:BB:CC:DD:EE:FF Name" lines.
#[cfg(any(target_os = "linux", test))]
fn parse_bluetoothctl(out: &str) -> Vec<Device> {
    out.lines().filter_map(|l| l.trim().strip_prefix("Device ")?.split_once(' '))
        .map(|(address, name)| Device { address: address.into(), name: name.into(), battery: None })
        .collect()
}

/// `bluetoothctl info`: "Battery Percentage: 0x55 (85)".
#[cfg(any(target_os = "linux", test))]
fn info_battery(info: &str) -> Option<u8> {
    let value = info.lines().find_map(|l| l.trim().strip_prefix("Battery Percentage:"))?;
    percent(value.split_once('(')?.1.split_once(')')?.0)
}

/// Classic keyboards, mice and gamepads report to the kernel, not to BlueZ: a power supply with the
/// address in its name ("hid-aa:bb:cc:dd:ee:ff-battery").
#[cfg(target_os = "linux")]
fn kernel_battery(address: &str) -> Option<u8> {
    let address = address.to_lowercase();
    let supply = std::fs::read_dir("/sys/class/power_supply").ok()?.flatten()
        .find(|e| e.file_name().to_string_lossy().to_lowercase().contains(&address))?;
    percent(&std::fs::read_to_string(supply.path().join("capacity")).ok()?)
}

/// The devices connected now; none when the query fails. Blocks.
#[cfg(target_os = "macos")]
pub fn connected() -> Vec<Device> {
    use crate::system::output;
    let mut devices = parse_profiler(&output("system_profiler", &["SPBluetoothDataType", "-json"]).unwrap_or_default());
    // Apple's own keyboards, mice and trackpads may report only to the I/O Registry.
    if devices.iter().any(|d| d.battery.is_none()) {
        let levels = parse_ioreg(&output("ioreg", &["-r", "-l", "-k", "BatteryPercent"]).unwrap_or_default());
        for d in devices.iter_mut().filter(|d| d.battery.is_none()) {
            d.battery = levels.iter().find(|l| l.0 == d.address).map(|l| l.1);
        }
    }
    devices
}

/// `system_profiler SPBluetoothDataType -json`: each connected device is an object keyed by its name.
#[cfg(any(target_os = "macos", test))]
fn parse_profiler(json: &str) -> Vec<Device> {
    let data: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    data["SPBluetoothDataType"][0]["device_connected"].as_array().into_iter().flatten()
        .filter_map(|d| d.as_object()).flatten()
        .map(|(name, d)| Device {
            address: d["device_address"].as_str().unwrap_or(name).to_uppercase(),
            name: name.clone(),
            // Not the case's: it charges the earbuds, and is often away.
            battery: ["Main", "Left", "Right"].iter().filter_map(|part| percent(d[format!("device_batteryLevel{part}")].as_str()?)).min(),
        })
        .collect()
}

/// (address, percent) of each `ioreg -l` entry that has both.
#[cfg(any(target_os = "macos", test))]
fn parse_ioreg(out: &str) -> Vec<(String, u8)> {
    out.split("+-o ").filter_map(|entry| {
        let value = |key: &str| entry.lines().find_map(|l| l.split_once(&format!("\"{key}\" = "))).map(|(_, v)| v.trim().trim_matches('"'));
        Some((value("DeviceAddress")?.replace('-', ":").to_uppercase(), percent(value("BatteryPercent")?)?))
    }).collect()
}

/// The devices connected now; none when the query fails. Blocks.
#[cfg(windows)]
pub fn connected() -> Vec<Device> { parse_pnp(&crate::system::powershell(PNP)) }

/// Prints "address|percent|name" per connected device, the percent empty when unknown.
/// A paired device keeps status OK while away; DEVPKEY_Device_IsConnected ({83DA6326…} 15) says
/// whether it is linked now. The level ({104EA319…} 2) is on the device itself for Bluetooth LE
/// (BTHLE), and on its hands-free service, a System device, for a classic headset (BTHENUM).
#[cfg(windows)]
const PNP: &str = r#"
$nodes = @(Get-PnpDevice -Class Bluetooth,System -PresentOnly -ErrorAction SilentlyContinue | Where-Object { $_.InstanceId -match '^BTH(ENUM|LE)\\' })
$ids = @($nodes | Where-Object { $_.InstanceId -match '\\DEV_' } | ForEach-Object { $_.InstanceId })
if ($ids.Count -eq 0) { return }
$linked = @(Get-PnpDeviceProperty -InstanceId $ids -KeyName '{83DA6326-97A6-4088-9453-A1923F573B29} 15' -ErrorAction SilentlyContinue |
  Where-Object { $_.Data -eq $true } | ForEach-Object { $_.InstanceId.Split('\')[1].Substring(4).ToUpper() } | Select-Object -Unique)
foreach ($address in $linked) {
  $own = @($nodes | Where-Object { $_.InstanceId -like "*$address*" })
  $name = @($own | Where-Object { $_.InstanceId -match '\\DEV_' })[0].FriendlyName
  $level = @(Get-PnpDeviceProperty -InstanceId @($own | ForEach-Object { $_.InstanceId }) -KeyName '{104EA319-6EE2-4701-BD47-8DDBF425BBE5} 2' -ErrorAction SilentlyContinue |
    Where-Object { $null -ne $_.Data } | ForEach-Object { $_.Data })[0]
  "$address|$level|$name"
}
"#;

#[cfg(any(windows, test))]
fn parse_pnp(out: &str) -> Vec<Device> {
    out.lines().filter_map(|l| {
        let mut parts = l.trim().splitn(3, '|');
        let (address, level, name) = (parts.next()?, parts.next()?, parts.next()?);
        Some(Device { address: address.into(), name: name.into(), battery: percent(level) })
    }).collect()
}

/// "85", "85%" or "85 %"; None for anything else, or past 100.
fn percent(text: &str) -> Option<u8> { text.trim().trim_end_matches('%').trim_end().parse().ok().filter(|p| *p <= 100) }

#[cfg(test)]
mod tests {
    use super::*;

    fn device(address: &str, name: &str, battery: Option<u8>) -> Device { Device { address: address.into(), name: name.into(), battery } }

    #[test]
    fn bluetoothctl_gives_names_and_levels() {
        let out = "Device AA:BB:CC:DD:EE:FF WH-1000XM4\nDevice 11:22:33:44:55:66 MX Master 3";
        assert_eq!(parse_bluetoothctl(out), [device("AA:BB:CC:DD:EE:FF", "WH-1000XM4", None), device("11:22:33:44:55:66", "MX Master 3", None)]);
        assert!(parse_bluetoothctl("No default controller available").is_empty());
        assert_eq!(info_battery("Device AA:BB:CC:DD:EE:FF (public)\n\tConnected: yes\n\tBattery Percentage: 0x55 (85)"), Some(85));
        assert_eq!(info_battery("\tConnected: yes"), None);
    }

    #[test]
    fn system_profiler_gives_the_lower_earbud_and_not_the_case() {
        let json = r#"{"SPBluetoothDataType":[{"device_connected":[
            {"AirPods Pro":{"device_address":"aa:bb:cc:dd:ee:ff","device_batteryLevelCase":"4%","device_batteryLevelLeft":"80%","device_batteryLevelRight":"76 %"}},
            {"MX Master 3":{"device_address":"F5:A0:1B:CA:1E:33","device_batteryLevelMain":"100 %"}},
            {"Magic Keyboard":{"device_address":"C4:14:11:03:70:9A"}}],
            "device_not_connected":[{"Old Mouse":{"device_address":"94:B0:1F:76:D7:C8"}}]}]}"#;
        let mut devices = parse_profiler(json);
        devices.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(devices, [device("AA:BB:CC:DD:EE:FF", "AirPods Pro", Some(76)), device("F5:A0:1B:CA:1E:33", "MX Master 3", Some(100)), device("C4:14:11:03:70:9A", "Magic Keyboard", None)]);
        assert!(parse_profiler("").is_empty());
    }

    #[test]
    fn ioreg_gives_a_level_by_address() {
        let out = "+-o AppleDeviceManagementHIDEventService  <class AppleDeviceManagementHIDEventService>\n  | {\n  |   \"DeviceAddress\" = \"c4-14-11-03-70-9a\"\n  |   \"BatteryPercent\" = 64\n  | }\n  +-o IOHIDInterface  <class IOHIDInterface>\n";
        assert_eq!(parse_ioreg(out), [("C4:14:11:03:70:9A".to_string(), 64)]);
    }

    #[test]
    fn pnp_lines_keep_a_name_with_a_bar_in_it() {
        assert_eq!(parse_pnp("00A41C94297E|50|WH-CH720N\r\nF5A01BCA1E33||Desk | Mouse"), [device("00A41C94297E", "WH-CH720N", Some(50)), device("F5A01BCA1E33", "Desk | Mouse", None)]);
        assert!(parse_pnp("").is_empty());
    }

    #[test]
    fn a_level_alerts_once_until_the_device_is_charged() {
        let mut alerts = LowAlerts::default();
        let mut due = |battery| alerts.next(&[device("A", "Headset", battery)]).is_some();
        assert!(!due(Some(30)));
        assert!(due(Some(18)), "crossed 20 without meeting it");
        assert!(!due(Some(21)) && !due(Some(19)), "a wavering reading");
        assert!(!due(None) && !due(Some(15)), "a missed reading");
        assert!(due(Some(10)));
        assert!(due(Some(3)));
        assert!(!due(Some(8)) && !due(Some(4)));
        assert!(!due(Some(90)));
        assert!(due(Some(20)), "charged since");
    }

    #[test]
    fn two_low_devices_take_turns() {
        let both = [device("A", "Mouse", Some(9)), device("B", "Mouse", Some(15))];
        let mut alerts = LowAlerts::default();
        assert_eq!(alerts.next(&both), Some(&both[0]));
        assert_eq!(alerts.next(&both), Some(&both[1]));
        assert_eq!(alerts.next(&both), None);
        assert_eq!(alerts.next(&[]), None);
        assert_eq!(alerts.next(&both), None, "away and back");
    }
}
