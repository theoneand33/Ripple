//! The volume of each app playing sound, and the output device. Everything here blocks, so callers run it
//! off the UI thread. macOS has only the outputs: no public API sets another app's volume.

/// An app with sound streams, all of them together.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct App {
    pub id: String,
    pub name: String,
    /// Percent; a stream above 100 reads 100.
    pub volume: u8,
    pub muted: bool,
    /// False while every stream is paused.
    pub playing: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Output {
    pub id: String,
    pub name: String,
    /// What apps play to unless sent elsewhere.
    pub current: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Audio {
    pub apps: Vec<App>,
    pub outputs: Vec<Output>,
}

/// Streams as one entry per app, by name: as loud as its loudest, and muted only when all are. While
/// one plays, the paused ones don't count.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn by_app(streams: impl IntoIterator<Item = App>) -> Vec<App> {
    let mut apps: Vec<App> = Vec::new();
    for s in streams {
        match apps.iter_mut().find(|a| a.id == s.id) {
            Some(a) if a.playing == s.playing => { a.volume = a.volume.max(s.volume); a.muted &= s.muted }
            Some(a) => if s.playing { *a = s },
            None => apps.push(s),
        }
    }
    apps.sort_by_cached_key(|a| (a.name.to_lowercase(), a.id.clone()));
    apps
}

/// Numbers outputs that share a name, so each can be told apart and picked.
fn unique_names(mut outputs: Vec<Output>) -> Vec<Output> {
    for i in 1..outputs.len() {
        let base = outputs[i].name.clone();
        let mut n = 2;
        while outputs[..i].iter().any(|o| o.name == outputs[i].name) { outputs[i].name = format!("{base} ({n})"); n += 1 }
    }
    outputs
}

/// What plays now and where it can. Empty where the OS (or a missing tool) can't say.
pub fn read() -> Audio {
    let (apps, outputs) = os::read();
    Audio { apps, outputs: unique_names(outputs) }
}

/// Sets every stream of an app to `percent`.
#[cfg_attr(target_os = "macos", allow(unused_variables))]
pub fn set_volume(app: &str, percent: u8) {
    #[cfg(not(target_os = "macos"))]
    os::set_volume(app, percent);
}

#[cfg_attr(target_os = "macos", allow(unused_variables))]
pub fn set_muted(app: &str, muted: bool) {
    #[cfg(not(target_os = "macos"))]
    os::set_muted(app, muted);
}

/// Makes an output the default. An app the user sent to another output stays there.
pub fn set_output(id: &str) { os::set_output(id) }

/// The recording device's OS mute, shared by all apps using it. Always read back after a change.
pub fn mic_muted(id: &str, set: Option<bool>) -> Option<bool> { os::mic_muted(id, set) }

// PulseAudio, and PipeWire through pipewire-pulse: both answer `pactl`.

#[cfg(any(target_os = "linux", test))]
pub(crate) use pulse::identity as pulse_identity;

#[cfg(any(target_os = "linux", test))]
mod pulse {
    use super::{App, Output};
    use serde_json::Value;

    /// Text from pactl's JSON, which writes "(null)" for any text that isn't ASCII.
    fn text(v: &Value) -> Option<&str> { v.as_str().filter(|t| !t.is_empty() && *t != "(null)") }

    /// Programs that run other apps: the app's own name tells them apart, not the binary.
    const HOSTS: [&str; 6] = ["wine", "python", "java", "electron", "gjs", "node"];

    /// An app's id and the name to show. The binary is the same for all its streams, while some name
    /// theirs after a library (Discord has "WEBRTC VoiceEngine" and "Chromium"): a name that doesn't
    /// mention the binary isn't the app's.
    pub(crate) fn identity(p: &Value) -> Option<(String, String)> {
        let binary = text(&p["application.process.binary"]).filter(|b| !HOSTS.iter().any(|h| b.starts_with(h)));
        let name = text(&p["application.name"]).or_else(|| text(&p["node.name"]));
        let Some(binary) = binary else { return name.or_else(|| text(&p["media.name"])).map(|n| (n.into(), n.into())) };
        let own = name.filter(|n| {
            let (n, b) = (n.to_lowercase(), binary.to_lowercase());
            // "ALSA plug-in [mpg123]" mentions it too.
            !n.contains('[') && (n.contains(&b) || n.split_whitespace().next().is_some_and(|first| b.contains(first)))
        });
        let shown = own.map_or_else(|| { let mut c = binary.chars(); c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect()) }, str::to_string);
        Some((binary.into(), shown))
    }

    /// Each app's stream with its index, from `pactl -f json list sink-inputs`. Skips Ripple's own, event
    /// sounds, and the loopbacks and filters that only carry other apps' sound.
    pub fn streams(json: &str, own_pid: u32) -> Vec<(u64, App)> {
        let own = own_pid.to_string();
        serde_json::from_str::<Vec<Value>>(json).unwrap_or_default().iter().filter_map(|s| {
            let p = &s["properties"];
            let carries = p.get("node.link-group").is_some() || s["driver"].as_str().is_some_and(|d| d.starts_with("module-"));
            if carries || p["media.role"] == "event" || p["application.process.id"] == own.as_str() { return None }
            let (id, name) = identity(p)?;
            let volume = s["volume"].as_object()?.values().filter_map(|c| c["value_percent"].as_str()?.trim_end_matches('%').trim().parse::<u32>().ok()).max()?;
            Some((s["index"].as_u64()?, App { id, name, volume: volume.min(100) as u8, muted: s["mute"] == true, playing: s["corked"] != true }))
        }).collect()
    }

    /// The outputs in `pactl -f json list sinks`, less those with nothing plugged in. `listing` gives
    /// `pactl list sinks`, for the names the JSON lost.
    pub fn outputs(json: &str, default: &str, listing: impl Fn() -> String) -> Vec<Output> {
        let sinks: Vec<Value> = serde_json::from_str(json).unwrap_or_default();
        let lost = if sinks.iter().any(|s| text(&s["description"]).is_none()) { listing() } else { String::new() };
        sinks.iter().filter_map(|s| {
            let id = s["name"].as_str()?;
            let current = id == default;
            let unplugged = s["ports"].as_array().is_some_and(|p| !p.is_empty() && p.iter().all(|p| p["availability"] == "not available"));
            if unplugged && !current { return None }
            let name = text(&s["description"]).map(str::to_string).or_else(|| description(&lost, id)).unwrap_or_else(|| id.into());
            Some(Output { id: id.into(), name, current })
        }).collect()
    }

    /// The description after a sink's name in `pactl list sinks`.
    fn description(listing: &str, sink: &str) -> Option<String> {
        let mut lines = listing.lines().map(str::trim).skip_while(|l| l.strip_prefix("Name: ") != Some(sink));
        lines.find_map(|l| l.strip_prefix("Description: ")).map(str::to_string)
    }
}

#[cfg(target_os = "linux")]
mod os {
    use super::{App, Output, by_app, pulse};

    /// pactl in the C locale: others translate its labels and put decimal commas in its JSON.
    fn pactl(args: &[&str]) -> Option<String> { crate::system::output("env", &[&["LC_ALL=C.UTF-8", "pactl"], args].concat()) }

    fn streams() -> Vec<(u64, App)> { pulse::streams(&pactl(&["-f", "json", "list", "sink-inputs"]).unwrap_or_default(), std::process::id()) }

    pub fn read() -> (Vec<App>, Vec<Output>) {
        let outputs = pactl(&["get-default-sink"]).zip(pactl(&["-f", "json", "list", "sinks"]))
            .map(|(default, sinks)| pulse::outputs(&sinks, &default, || pactl(&["list", "sinks"]).unwrap_or_default()));
        (by_app(streams().into_iter().map(|s| s.1)), outputs.unwrap_or_default())
    }

    /// Runs a pactl command on each of an app's streams: looked up now, as apps open a new one per song.
    fn each(app: &str, command: &str, value: &str) {
        for (index, _) in streams().iter().filter(|s| s.1.id == app) { pactl(&[command, &index.to_string(), value]); }
    }

    pub fn set_volume(app: &str, percent: u8) { each(app, "set-sink-input-volume", &format!("{percent}%")) }

    pub fn set_muted(app: &str, muted: bool) { each(app, "set-sink-input-mute", if muted { "1" } else { "0" }) }

    /// The server moves every stream along but those the user moved to a sink themselves.
    pub fn set_output(id: &str) { pactl(&["set-default-sink", id]); }

    pub fn mic_muted(id: &str, set: Option<bool>) -> Option<bool> {
        if let Some(muted) = set { pactl(&["set-source-mute", id, if muted { "1" } else { "0" }])?; }
        match pactl(&["get-source-mute", id])?.trim() { "Mute: yes" => Some(true), "Mute: no" => Some(false), _ => None }
    }
}

#[cfg(windows)]
pub(crate) use os::id_of as endpoint_id;

#[cfg(windows)]
mod os {
    use windows::Win32::Foundation::{PROPERTYKEY, S_OK};
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{AudioSessionStateActive, AudioSessionStateExpired, DEVICE_STATE_ACTIVE, ERole, IAudioSessionControl2, IAudioSessionManager2, IMMDevice, IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator, eCommunications, eConsole, eMultimedia, eRender};
    use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, STGM_READ};
    use windows::core::{GUID, HRESULT, HSTRING, IUnknown, IUnknown_Vtbl, Interface, PCWSTR, Result};

    use super::{App, Output, by_app};

    /// What the Sound settings call to change the default device. Windows documents no way to: this has
    /// been the same since Windows 7, and if it ever goes, picking an output does nothing. The methods
    /// before the one used only hold their places.
    #[windows_core::interface("f8679f50-850a-41cf-9c72-430f290290c8")]
    unsafe trait IPolicyConfig: IUnknown {
        fn m0(&self) -> HRESULT; fn m1(&self) -> HRESULT; fn m2(&self) -> HRESULT; fn m3(&self) -> HRESULT; fn m4(&self) -> HRESULT;
        fn m5(&self) -> HRESULT; fn m6(&self) -> HRESULT; fn m7(&self) -> HRESULT; fn m8(&self) -> HRESULT; fn m9(&self) -> HRESULT;
        fn set_default_endpoint(&self, device: PCWSTR, role: ERole) -> HRESULT;
    }
    const POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

    /// PKEY_Device_FriendlyName: "Speakers (Realtek Audio)".
    const FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0), pid: 14 };

    /// Runs `f` with COM on this thread; everything it opened is released before COM goes.
    fn with_com<T>(f: impl FnOnce(&IMMDeviceEnumerator) -> Result<T>) -> Result<T> {
        // SAFETY: a successful init is paired with an uninit. A thread already in another apartment
        // (RPC_E_CHANGED_MODE) can still make these calls.
        unsafe {
            let init = CoInitializeEx(None, COINIT_MULTITHREADED);
            let out = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL).and_then(|devices| f(&devices));
            if init.is_ok() { CoUninitialize() }
            out
        }
    }

    fn outputs(devices: &IMMDeviceEnumerator) -> Result<Vec<IMMDevice>> {
        // SAFETY: COM calls on interfaces COM handed back.
        unsafe { let all = devices.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?; (0..all.GetCount()?).map(|i| all.Item(i)).collect() }
    }

    pub(crate) fn id_of(device: &IMMDevice) -> Result<String> {
        // SAFETY: the id is a string COM allocated, read once and freed.
        unsafe { let id = device.GetId()?; let text = id.to_string(); CoTaskMemFree(Some(id.0 as *const _)); Ok(text?) }
    }

    /// An output's sessions that are some app's, with their volumes.
    fn sessions(device: &IMMDevice) -> Result<Vec<(App, ISimpleAudioVolume)>> {
        let mut found = Vec::new();
        // SAFETY: COM calls on interfaces COM handed back.
        unsafe {
            let sessions = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None)?.GetSessionEnumerator()?;
            for i in 0..sessions.GetCount()? {
                // One that ends meanwhile takes only itself out.
                let session = || -> Result<Option<(App, ISimpleAudioVolume)>> {
                    let session: IAudioSessionControl2 = sessions.GetSession(i)?.cast()?;
                    let (state, pid) = (session.GetState()?, session.GetProcessId()?);
                    if state == AudioSessionStateExpired || session.IsSystemSoundsSession() == S_OK || pid == std::process::id() { return Ok(None) }
                    let Some(exe) = crate::platform::exe_path(pid) else { return Ok(None) };
                    let volume: ISimpleAudioVolume = session.cast()?;
                    let app = App { name: name_of(&exe), id: exe, volume: (volume.GetMasterVolume()? * 100.0).round().clamp(0.0, 100.0) as u8, muted: volume.GetMute()?.as_bool(), playing: state == AudioSessionStateActive };
                    Ok(Some((app, volume)))
                };
                found.extend(session().ok().flatten());
            }
        }
        Ok(found)
    }

    /// The exe's description ("Google Chrome"), else its file name.
    fn name_of(exe: &str) -> String {
        use windows_sys::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let path = wide(exe);
        let described = || {
            // SAFETY: `info` is as long as Windows asked for. A value it finds is inside `info`, `len` units
            // long: u16s for the text, bytes for the languages (two u16s each).
            unsafe {
                let size = GetFileVersionInfoSizeW(path.as_ptr(), std::ptr::null_mut());
                let mut info = vec![0u8; size as usize];
                if size == 0 || GetFileVersionInfoW(path.as_ptr(), 0, size, info.as_mut_ptr().cast()) == 0 { return None }
                let value = |key: &str| {
                    let (mut at, mut len) = (std::ptr::null_mut(), 0u32);
                    (VerQueryValueW(info.as_ptr().cast(), wide(key).as_ptr(), &mut at, &mut len) != 0 && len > 0).then_some((at as *const u16, len as usize))
                };
                let (languages, bytes) = value("\\VarFileInfo\\Translation")?;
                if bytes < 4 { return None }
                let (text, len) = value(&format!("\\StringFileInfo\\{:04x}{:04x}\\FileDescription", languages.read_unaligned(), languages.add(1).read_unaligned()))?;
                let text: Vec<u16> = (0..len).map(|i| text.add(i).read_unaligned()).take_while(|c| *c != 0).collect();
                Some(String::from_utf16_lossy(&text).trim().to_string()).filter(|t| !t.is_empty())
            }
        };
        described().or_else(|| Some(std::path::Path::new(exe).file_stem()?.to_string_lossy().into_owned())).unwrap_or_else(|| exe.into())
    }

    /// Every output's sessions: an app can be sent to one that isn't the default.
    pub fn read() -> (Vec<App>, Vec<Output>) {
        with_com(|devices| {
            let all = outputs(devices)?;
            // SAFETY: COM calls on interfaces COM handed back.
            let current = unsafe { devices.GetDefaultAudioEndpoint(eRender, eConsole) }.and_then(|d| id_of(&d)).unwrap_or_default();
            let listed = all.iter().filter_map(|d| {
                let id = id_of(d).ok()?;
                // SAFETY: as above.
                let name = unsafe { d.OpenPropertyStore(STGM_READ).ok()?.GetValue(&FRIENDLY_NAME).ok()? }.to_string();
                Some(Output { current: id == current, id, name })
            }).collect();
            Ok((by_app(all.iter().flat_map(|d| sessions(d).unwrap_or_default()).map(|s| s.0)), listed))
        }).unwrap_or_default()
    }

    fn each(app: &str, set: impl Fn(&ISimpleAudioVolume) -> Result<()>) {
        let _ = with_com(|devices| {
            for (_, volume) in outputs(devices)?.iter().flat_map(|d| sessions(d).unwrap_or_default()).filter(|s| s.0.id == app) { let _ = set(&volume); }
            Ok(())
        });
    }

    // SAFETY (both): COM calls on interfaces COM handed back; no event context.
    pub fn set_volume(app: &str, percent: u8) { each(app, |v| unsafe { v.SetMasterVolume(f32::from(percent) / 100.0, std::ptr::null()) }) }

    pub fn set_muted(app: &str, muted: bool) { each(app, |v| unsafe { v.SetMute(muted, std::ptr::null()) }) }

    pub fn mic_muted(id: &str, set: Option<bool>) -> Option<bool> {
        // SAFETY: COM interfaces stay on this thread; the ID came from the capture session's device.
        with_com(|devices| unsafe {
            let mic = devices.GetDevice(&HSTRING::from(id))?.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)?;
            if let Some(muted) = set { mic.SetMute(muted, std::ptr::null())? }
            mic.GetMute()
        }).ok().map(|m| m.as_bool())
    }

    pub fn set_output(id: &str) {
        let _ = with_com(|devices| {
            // SAFETY: COM calls on interfaces COM handed back, with a string that outlives them.
            unsafe {
                let default = |role| devices.GetDefaultAudioEndpoint(eRender, role).and_then(|d| id_of(&d)).ok();
                // A headset chosen for calls alone stays.
                let calls = default(eCommunications) == default(eConsole);
                let policy: IPolicyConfig = CoCreateInstance(&POLICY_CONFIG_CLIENT, None, CLSCTX_ALL)?;
                let id = HSTRING::from(id);
                for role in [Some(eConsole), Some(eMultimedia), calls.then_some(eCommunications)].into_iter().flatten() { policy.set_default_endpoint(PCWSTR(id.as_ptr()), role).ok()? }
            }
            Ok(())
        });
    }
}

#[cfg(target_os = "macos")]
mod os {
    use std::ffi::c_void;

    use super::{App, Output};

    #[repr(C)]
    struct Address { selector: u32, scope: u32, element: u32 }
    #[link(name = "CoreAudio", kind = "framework")]
    unsafe extern "C" {
        fn AudioObjectGetPropertyDataSize(object: u32, address: *const Address, qualifier_size: u32, qualifier: *const c_void, size: *mut u32) -> i32;
        fn AudioObjectGetPropertyData(object: u32, address: *const Address, qualifier_size: u32, qualifier: *const c_void, size: *mut u32, data: *mut c_void) -> i32;
        fn AudioObjectSetPropertyData(object: u32, address: *const Address, qualifier_size: u32, qualifier: *const c_void, size: u32, data: *const c_void) -> i32;
        fn AudioObjectIsPropertySettable(object: u32, address: *const Address, settable: *mut u8) -> i32;
    }

    /// kAudioObjectSystemObject.
    const SYSTEM: u32 = 1;
    /// kAudioHardwarePropertyDefaultOutputDevice.
    const DEFAULT: Address = at(b"dOut", b"glob");

    const fn at(selector: &[u8; 4], scope: &[u8; 4]) -> Address { Address { selector: u32::from_be_bytes(*selector), scope: u32::from_be_bytes(*scope), element: 0 } }

    /// A property that is one 32-bit number.
    fn number(object: u32, address: &Address) -> Option<u32> {
        let (mut v, mut n) = (0u32, 4u32);
        // SAFETY: a read into 4 bytes, the size the call is given.
        (unsafe { AudioObjectGetPropertyData(object, address, 0, std::ptr::null(), &mut n, (&raw mut v).cast()) } == 0).then_some(v)
    }

    /// The devices that can be the default output, as the Sound settings list them.
    pub fn read() -> (Vec<App>, Vec<Output>) {
        // kAudioHardwarePropertyDevices
        let devices = at(b"dev#", b"glob");
        let mut n = 0u32;
        // SAFETY: a size query, then a read into a buffer of that size.
        let ids = unsafe {
            if AudioObjectGetPropertyDataSize(SYSTEM, &devices, 0, std::ptr::null(), &mut n) != 0 { return Default::default() }
            let mut ids = vec![0u32; n as usize / 4];
            if AudioObjectGetPropertyData(SYSTEM, &devices, 0, std::ptr::null(), &mut n, ids.as_mut_ptr().cast()) != 0 { return Default::default() }
            ids.truncate(n as usize / 4);
            ids
        };
        let current = number(SYSTEM, &DEFAULT);
        // kAudioDevicePropertyDeviceCanBeDefaultDevice
        let outputs = ids.into_iter().filter(|&d| number(d, &at(b"dflt", b"outp")) == Some(1))
            .filter_map(|d| Some(Output { id: d.to_string(), name: name(d)?, current: current == Some(d) })).collect();
        (Vec::new(), outputs)
    }

    /// kAudioObjectPropertyName, a CFString the caller releases.
    fn name(device: u32) -> Option<String> {
        use objc2::{msg_send, rc::Retained, runtime::AnyObject};
        let (mut name, mut n) = (std::ptr::null_mut::<AnyObject>(), size_of::<*mut AnyObject>() as u32);
        // SAFETY: a read into a pointer, the size the call is given. The string is ours to release, and a
        // CFString is an NSString; its bytes are copied inside the pool.
        objc2::rc::autoreleasepool(|_| unsafe {
            if AudioObjectGetPropertyData(device, &at(b"lnam", b"glob"), 0, std::ptr::null(), &mut n, (&raw mut name).cast()) != 0 { return None }
            let name = Retained::from_raw(name)?;
            let utf8: *const std::ffi::c_char = msg_send![&*name, UTF8String];
            (!utf8.is_null()).then(|| std::ffi::CStr::from_ptr(utf8).to_string_lossy().into_owned())
        })
    }

    /// kAudioDevicePropertyMute on the input side, when the device has one Ripple may set.
    pub fn mic_muted(id: &str, set: Option<bool>) -> Option<bool> {
        let device = id.parse().ok()?;
        let mute = at(b"mute", b"inpt");
        let mut settable = 0u8;
        // SAFETY: a read into one byte, the size of a Boolean.
        if unsafe { AudioObjectIsPropertySettable(device, &mute, &mut settable) } != 0 || settable == 0 { return None }
        if let Some(muted) = set {
            let value = u32::from(muted);
            // SAFETY: a write of 4 bytes, the size the call is given.
            unsafe { AudioObjectSetPropertyData(device, &mute, 0, std::ptr::null(), 4, (&raw const value).cast()); }
        }
        number(device, &mute).map(|m| m != 0)
    }

    pub fn set_output(id: &str) {
        let Ok(id) = id.parse::<u32>() else { return };
        // SAFETY: a write of 4 bytes, the size the call is given. A device gone since only makes it fail.
        unsafe { AudioObjectSetPropertyData(SYSTEM, &DEFAULT, 0, std::ptr::null(), 4, (&raw const id).cast()); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn stream(index: u32, percent: &str, corked: bool, properties: serde_json::Value) -> serde_json::Value {
        json!({ "index": index, "driver": "PipeWire", "mute": false, "corked": corked, "volume": { "front-left": { "value_percent": "10%" }, "front-right": { "value_percent": percent } }, "properties": properties })
    }

    #[test]
    fn an_apps_streams_are_one_entry_under_its_own_name() {
        let discord = |name: &str| json!({ "application.name": name, "application.process.binary": "Discord" });
        let list = json!([
            stream(1, "40%", false, discord("WEBRTC VoiceEngine")),
            stream(2, "70%", false, discord("Chromium")),
            stream(3, "150%", false, json!({ "application.name": "Google Chrome", "application.process.binary": "chrome" })),
            stream(4, "30%", true, json!({ "application.name": "ALSA plug-in [mpg123]", "application.process.binary": "mpg123" })),
            // Two games under one Wine, and a name pactl couldn't print.
            stream(5, "20%", false, json!({ "application.name": "Hades.exe", "application.process.binary": "wine64-preloader" })),
            stream(6, "20%", false, json!({ "application.name": "(null)", "application.process.binary": "zenmusik" })),
        ]);
        let streams = pulse::streams(&list.to_string(), 99);
        assert_eq!(streams.iter().map(|s| s.0).collect::<Vec<_>>(), [1, 2, 3, 4, 5, 6]);
        let apps = by_app(streams.into_iter().map(|s| s.1));
        assert_eq!(apps.iter().map(|a| (a.name.as_str(), a.volume, a.playing)).collect::<Vec<_>>(),
            [("Discord", 70, true), ("Google Chrome", 100, true), ("Hades.exe", 20, true), ("Mpg123", 30, false), ("Zenmusik", 20, true)]);
    }

    #[test]
    fn only_apps_count_as_streams() {
        let mut loopback = stream(3, "50%", false, json!({ "media.name": "Loopback" }));
        loopback["driver"] = "module-loopback.c".into();
        let list = json!([
            stream(1, "50%", false, json!({ "application.name": "ripple", "application.process.id": "99" })),
            stream(2, "50%", false, json!({ "application.name": "bell", "media.role": "event" })),
            loopback,
            stream(4, "50%", false, json!({ "node.name": "output.loopback", "node.link-group": "loopback-1" })),
        ]);
        assert!(pulse::streams(&list.to_string(), 99).is_empty());
        assert!(pulse::streams("pactl: invalid option", 99).is_empty());
    }

    #[test]
    fn a_paused_stream_leaves_a_playing_ones_level_alone() {
        let app = |volume, muted, playing| App { id: "a".into(), name: "A".into(), volume, muted, playing };
        assert_eq!(by_app([app(90, false, false), app(30, true, true)]), [app(30, true, true)]);
        assert_eq!(by_app([app(30, true, true), app(90, false, false)]), [app(30, true, true)]);
        assert_eq!(by_app([app(30, true, true), app(60, false, true)]), [app(60, false, true)], "muted only when all are");
    }

    #[test]
    fn outputs_keep_names_the_json_loses_and_drop_unplugged_ones() {
        let hdmi = |availability: &str| json!([{ "name": "hdmi", "availability": availability }]);
        let sinks = json!([
            { "name": "a", "description": "(null)", "ports": [] },
            { "name": "b", "description": "HDMI", "ports": hdmi("not available") },
            { "name": "c", "description": "HDMI", "ports": hdmi("available") },
            { "name": "d", "description": "HDMI", "ports": hdmi("availability unknown") },
        ]).to_string();
        let listing = || "Sink #1\n\tName: a2\n\tDescription: Other\nSink #2\n\tName: a\n\tDescription: Audio interne Stéréo\n".to_string();
        let named = |default: &str| unique_names(pulse::outputs(&sinks, default, listing)).into_iter().map(|o| (o.id, o.name, o.current)).collect::<Vec<_>>();
        let row = |id: &str, name: &str, current| (id.to_string(), name.to_string(), current);
        assert_eq!(named("c"), [row("a", "Audio interne Stéréo", false), row("c", "HDMI", true), row("d", "HDMI (2)", false)]);
        assert_eq!(named("b").len(), 4, "the one in use shows even unplugged");
    }
}
