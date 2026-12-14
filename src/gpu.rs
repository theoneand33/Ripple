//! Graphics cards: each one's name, how busy it is, and its own memory, per OS. Read on the System
//! panel's sampling thread, only while the panel shows. A card that can't be read is left out.
//!
//! - Windows: the `GPU Engine` and `GPU Adapter Memory` performance counters (what Task Manager
//!   shows), named by DXGI. Every maker.
//! - Linux: AMD and Intel through sysfs; NVIDIA's own driver through `nvidia-smi`, run once per reading.
//! - macOS: each IOAccelerator's performance statistics (IOKit).
//!
//! No helper keeps running between readings.

/// One graphics card.
#[derive(Clone, Debug, PartialEq)]
pub struct Gpu {
    pub name: String,
    /// Percent measured by `activity`.
    pub busy: f32,
    pub activity: Activity,
    /// Used and total bytes of the driver's dedicated allocation; None when no total is reported.
    pub memory: Option<(u64, u64)>,
}

/// What the percentage measures: power-state residency is not engine utilisation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activity {
    Utilization,
    AwakeEstimate,
}

/// Keep the driver's dedicated allocation, including integrated GPUs' reserved memory.
/// Capacity alone cannot distinguish an integrated GPU from a small discrete card.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn own_memory(used: u64, total: u64) -> Option<(u64, u64)> {
    (total > 0).then_some((used.min(total), total))
}

pub use imp::Reader;

#[cfg(target_os = "linux")]
mod imp {
    use super::{Activity, Gpu, own_memory};
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::time::Instant;

    const AMD: &str = "0x1002";
    const INTEL: &str = "0x8086";

    /// Reads cards under a filesystem root: `/` for this computer.
    pub struct Reader {
        root: PathBuf,
        /// Each Intel card's last idle (RC6) time in ms and when it was read: busy is the rest of the time between two.
        idle: HashMap<String, (u64, Instant)>,
        /// Names from pci.ids by PCI address, looked up once.
        names: HashMap<String, String>,
    }

    impl Reader {
        pub fn new() -> Reader { Reader::at("/") }

        pub fn at(root: impl Into<PathBuf>) -> Reader {
            let mut reader = Reader { root: root.into(), idle: HashMap::new(), names: HashMap::new() };
            // Prime Intel's rate counter alongside the CPU baseline, without querying NVIDIA
            // or waking suspended cards. The first sample can then include GPU usage too.
            for (address, device, vendor) in reader.drm_cards() {
                if vendor == INTEL && !suspended(&device) { reader.intel_busy(&address, &device); }
            }
            reader
        }

        /// The cards that could be read, in PCI order. Blocks for `nvidia-smi` while an NVIDIA card is awake.
        pub fn read(&mut self) -> Vec<Gpu> {
            let mut gpus: Vec<(String, Gpu)> = Vec::new();
            for (address, device, vendor) in self.drm_cards() {
                // A card asleep (runtime-suspended) is idle; reading its counters would wake it.
                let asleep = suspended(&device);
                let (busy, memory) = match vendor.as_str() {
                    AMD if asleep => (Some(0.0), None),
                    AMD => (number(&device.join("gpu_busy_percent")).map(|b| b as f32),
                        number(&device.join("mem_info_vram_used")).zip(number(&device.join("mem_info_vram_total"))).and_then(|(u, t)| own_memory(u, t))),
                    INTEL if asleep => { self.idle.remove(&address); (Some(0.0), None) },
                    INTEL => (self.intel_busy(&address, &device), None),
                    _ => continue,
                };
                let Some(busy) = busy else { continue };
                let name = self.name(&address, &device, &vendor);
                let activity = if vendor == INTEL { Activity::AwakeEstimate } else { Activity::Utilization };
                gpus.push((address, Gpu { name, busy: busy.clamp(0.0, 100.0), activity, memory }));
            }
            gpus.extend(self.nvidia());
            gpus.sort_by(|a, b| a.0.cmp(&b.0));
            gpus.into_iter().map(|(_, g)| g).collect()
        }

        /// Each `cardN`'s PCI address, device folder and vendor id, once per device.
        fn drm_cards(&self) -> Vec<(String, PathBuf, String)> {
            let Ok(entries) = std::fs::read_dir(self.root.join("sys/class/drm")) else { return Vec::new() };
            let mut cards: Vec<(String, PathBuf, String)> = Vec::new();
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                // card0-HDMI-A-1 and the like are its connectors.
                if !name.strip_prefix("card").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) { continue }
                let link = entry.path().join("device");
                let Ok(device) = std::fs::canonicalize(&link) else { continue };
                let Some(address) = device.file_name().map(|a| a.to_string_lossy().into_owned()) else { continue };
                let Some(vendor) = text(&device.join("vendor")) else { continue };
                if !cards.iter().any(|c| c.0 == address) { cards.push((address, device, vendor)) }
            }
            cards
        }

        /// i915 and Xe count the milliseconds the GPU spends idle (in RC6); the rest of the time it
        /// is awake, which this takes as busy. None on the first reading, which has nothing to compare.
        fn intel_busy(&mut self, address: &str, device: &Path) -> Option<f32> {
            let drm = std::fs::read_dir(device.join("drm")).ok()?.flatten()
                .find(|e| e.file_name().to_string_lossy().starts_with("card"))?.path();
            let idle = [drm.join("gt/gt0/rc6_residency_ms"), drm.join("power/rc6_residency_ms"), device.join("tile0/gt0/gtidle/idle_residency_ms")]
                .iter().find_map(|p| number(p))?;
            let now = Instant::now();
            let (before, then) = self.idle.insert(address.to_string(), (idle, now))?;
            let wall = now.duration_since(then).as_secs_f32() * 1000.0;
            let elapsed = idle.checked_sub(before)?;
            (wall > 0.0).then(|| 100.0 * (1.0 - elapsed as f32 / wall))
        }

        /// The card's name in pci.ids ("Intel UHD Graphics 630"), or its maker's.
        fn name(&mut self, address: &str, device: &Path, vendor: &str) -> String {
            if let Some(name) = self.names.get(address) { return name.clone() }
            let maker = if vendor == AMD { "AMD" } else { "Intel" };
            let model = text(&device.join("device")).and_then(|id| {
                ["usr/share/hwdata/pci.ids", "usr/share/misc/pci.ids", "usr/share/pci.ids"].iter()
                    .find_map(|p| std::fs::read_to_string(self.root.join(p)).ok())
                    .and_then(|ids| pci_name(&ids, vendor, &id))
            });
            let name = match model { Some(m) => format!("{maker} {m}"), None => format!("{maker} GPU") };
            self.names.insert(address.to_string(), name.clone());
            name
        }

        /// Cards on NVIDIA's own driver: listed in /proc/driver/nvidia, read with `nvidia-smi` only
        /// while one is awake (asking wakes a sleeping one, which costs a laptop its battery).
        fn nvidia(&self) -> Vec<(String, Gpu)> {
            let Ok(entries) = std::fs::read_dir(self.root.join("proc/driver/nvidia/gpus")) else { return Vec::new() };
            let mut cards: Vec<(String, String, bool)> = entries.flatten().map(|e| {
                let address = e.file_name().to_string_lossy().to_lowercase();
                let model = std::fs::read_to_string(e.path().join("information")).ok()
                    .and_then(|info| info.lines().find_map(|l| l.strip_prefix("Model:").map(|m| m.trim().to_string())))
                    .unwrap_or_else(|| "NVIDIA GPU".into());
                let asleep = suspended(&self.root.join("sys/bus/pci/devices").join(&address));
                (address, model, asleep)
            }).collect();
            cards.sort();
            let active = cards.iter().filter(|c| !c.2).map(|c| c.0.as_str()).collect::<Vec<_>>().join(",");
            let readings = if !active.is_empty() {
                let mut cmd = crate::system::command("nvidia-smi");
                // Even a wedged driver must not leave a helper behind when Ripple exits.
                use std::os::unix::process::CommandExt;
                let parent = std::process::id();
                // SAFETY: only system calls between fork and exec. Check for exit before prctl too.
                unsafe {
                    cmd.pre_exec(move || {
                        if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 || libc::getppid() as u32 != parent {
                            return Err(std::io::Error::from_raw_os_error(libc::ECHILD))
                        }
                        Ok(())
                    });
                }
                // Bound the query to the shortest hardware refresh interval, so a slow driver
                // cannot hold up CPU, memory and network readings for the usual tool timeout.
                crate::system::command_output(cmd.args(["-i", &active, "--query-gpu=pci.bus_id,utilization.gpu,memory.used,memory.total", "--format=csv,noheader,nounits"]), std::time::Duration::from_millis(500))
                    .map(|out| nvidia_smi(&out)).unwrap_or_default()
            } else { HashMap::new() };
            cards.into_iter().filter_map(|(address, name, asleep)| {
                let (busy, memory) = if asleep { (0.0, None) } else { *readings.get(&address)? };
                Some((address, Gpu { name, busy, activity: Activity::Utilization, memory }))
            }).collect()
        }
    }

    /// The device is runtime-suspended: powered down until something uses it.
    fn suspended(device: &Path) -> bool { text(&device.join("power/runtime_status")).as_deref() == Some("suspended") }

    fn text(path: &Path) -> Option<String> { std::fs::read_to_string(path).ok().map(|t| t.trim().to_string()) }

    fn number(path: &Path) -> Option<u64> { text(path)?.parse().ok() }

    /// A device's name in pci.ids: the marketing name in brackets when it has one
    /// ("Navi 21 [Radeon RX 6800/6800 XT / 6900 XT]" is "Radeon RX 6800/6800 XT / 6900 XT").
    pub(super) fn pci_name(ids: &str, vendor: &str, device: &str) -> Option<String> {
        let (vendor, device) = (vendor.trim_start_matches("0x").to_lowercase(), device.trim_start_matches("0x").to_lowercase());
        let mut lines = ids.lines().skip_while(|l| !l.starts_with(&format!("{vendor}  ")));
        lines.next()?;
        let line = lines.take_while(|l| l.starts_with('\t') || l.starts_with('#') || l.is_empty())
            .find_map(|l| l.strip_prefix('\t').and_then(|l| l.strip_prefix(device.as_str())).and_then(|l| l.strip_prefix("  ")))?;
        let name = match (line.find('['), line.rfind(']')) {
            (Some(a), Some(b)) if a < b => &line[a + 1..b],
            _ => line,
        };
        Some(name.trim().to_string())
    }

    /// `nvidia-smi --query-gpu=pci.bus_id,utilization.gpu,memory.used,memory.total --format=csv,noheader,nounits`
    /// by PCI address as sysfs writes it ("0000:01:00.0"). Memory is in MiB; "[N/A]" for what a card can't tell.
    pub(super) fn nvidia_smi(out: &str) -> HashMap<String, (f32, Option<(u64, u64)>)> {
        out.lines().filter_map(|line| {
            let f: Vec<&str> = line.split(',').map(str::trim).collect();
            let [bus, busy, used, total] = f[..] else { return None };
            // nvidia-smi writes an eight-digit PCI domain; sysfs writes four.
            let (domain, rest) = bus.split_once(':')?;
            let domain = u16::from_str_radix(domain, 16).ok()?;
            let address = format!("{domain:04x}:{rest}").to_lowercase();
            let busy = busy.parse::<f32>().ok().filter(|v| (0.0..=100.0).contains(v))?;
            let memory = used.parse::<u64>().ok().zip(total.parse::<u64>().ok()).and_then(|(u, t)| own_memory(u << 20, t << 20));
            Some((address, (busy, memory)))
        }).collect()
    }
}

#[cfg(windows)]
mod imp {
    use super::shared::{adapter, busiest_engines};
    use super::{Activity, Gpu, own_memory};
    use windows_sys::Win32::System::Performance::{
        PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA, PdhAddEnglishCounterW,
        PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW,
    };

    /// One query for the engines' and memory counters: a rate needs the previous collection.
    pub struct Reader {
        query: PDH_HQUERY,
        engines: PDH_HCOUNTER,
        memory: PDH_HCOUNTER,
    }

    impl Reader {
        /// A Reader that reads nothing where the counters are missing (Windows before 10 1709).
        pub fn new() -> Reader {
            let mut r = Reader { query: std::ptr::null_mut(), engines: std::ptr::null_mut(), memory: std::ptr::null_mut() };
            let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
            // SAFETY: the paths end in a nul and outlive the calls; the handles are written only by them.
            unsafe {
                if PdhOpenQueryW(std::ptr::null(), 0, &mut r.query) != 0 { r.query = std::ptr::null_mut(); return r }
                if PdhAddEnglishCounterW(r.query, wide(r"\GPU Engine(*)\Utilization Percentage").as_ptr(), 0, &mut r.engines) != 0 { r.engines = std::ptr::null_mut() }
                if PdhAddEnglishCounterW(r.query, wide(r"\GPU Adapter Memory(*)\Dedicated Usage").as_ptr(), 0, &mut r.memory) != 0 { r.memory = std::ptr::null_mut() }
                // The first collection only sets the baseline the next one's rates start from.
                PdhCollectQueryData(r.query);
            }
            r
        }

        /// Each adapter DXGI lists, busy since the last reading. Blocks briefly.
        pub fn read(&mut self) -> Vec<Gpu> {
            if self.engines.is_null() { return Vec::new() }
            // SAFETY: the query is open until drop.
            if unsafe { PdhCollectQueryData(self.query) } != 0 { return Vec::new() }
            let busy = busiest_engines(&values(self.engines));
            let used = values(self.memory);
            adapters().into_iter().filter_map(|(luid, name, total)| {
                let busy = busy.iter().find(|b| b.0 == luid)?.1;
                let memory = used.iter().find(|(n, _)| adapter(n).is_some_and(|a| a == luid)).and_then(|u| own_memory(u.1 as u64, total));
                Some(Gpu { name, busy, activity: Activity::Utilization, memory })
            }).collect()
        }
    }

    impl Drop for Reader {
        fn drop(&mut self) {
            // SAFETY: opened in `new`, closed once.
            if !self.query.is_null() { unsafe { PdhCloseQuery(self.query); } }
        }
    }

    /// Each instance's name and value, from a wildcard counter; instances without valid data
    /// yet (a process that started since the last collection) are left out.
    fn values(counter: PDH_HCOUNTER) -> Vec<(String, f64)> {
        if counter.is_null() { return Vec::new() }
        let (mut size, mut count) = (0u32, 0u32);
        // SAFETY: the first call only sizes the buffer; the second fills one at least that large,
        // aligned for the items, whose names point into it and are read before it is dropped.
        unsafe {
            if PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, std::ptr::null_mut()) != PDH_MORE_DATA { return Vec::new() }
            let item = std::mem::size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            let mut buf: Vec<PDH_FMT_COUNTERVALUE_ITEM_W> = Vec::with_capacity((size as usize).div_ceil(item));
            if PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, buf.as_mut_ptr()) != 0 { return Vec::new() }
            buf.set_len(count as usize);
            buf.iter().filter(|i| i.FmtValue.CStatus <= 1).map(|i| { // VALID_DATA or NEW_DATA
                let mut len = 0;
                while *i.szName.add(len) != 0 { len += 1 }
                (String::from_utf16_lossy(std::slice::from_raw_parts(i.szName, len)), i.FmtValue.Anonymous.doubleValue)
            }).collect()
        }
    }

    /// Hardware adapters: LUID (as the counters write it), name, and bytes of their own memory.
    fn adapters() -> Vec<(String, String, u64)> {
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1};
        let mut list = Vec::new();
        // SAFETY: plain DXGI calls; the factory and adapters are released when dropped.
        unsafe {
            let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else { return list };
            let mut i = 0;
            while let Ok(adapter) = factory.EnumAdapters1(i) {
                i += 1;
                let Ok(d) = adapter.GetDesc1() else { continue };
                // The Microsoft Basic Render Driver draws on the CPU.
                if d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 { continue }
                let luid = format!("luid_0x{:08x}_0x{:08x}", d.AdapterLuid.HighPart as u32, d.AdapterLuid.LowPart);
                // An adapter with several outputs can be listed more than once.
                if list.iter().any(|(l, _, _)| *l == luid) { continue }
                let len = d.Description.iter().position(|&c| c == 0).unwrap_or(d.Description.len());
                list.push((luid, String::from_utf16_lossy(&d.Description[..len]).trim().to_string(), d.DedicatedVideoMemory as u64));
            }
        }
        list
    }

}

/// Task Manager's sums over the `GPU Engine` counter's instances; plain text, so tested on every OS.
#[cfg(any(windows, test))]
mod shared {
    /// The adapter in an instance name, lowercased as DXGI's LUID is formatted:
    /// "pid_1234_luid_0x00000000_0x0000D1B8_phys_0_eng_3_engtype_3D" is "luid_0x00000000_0x0000d1b8".
    pub fn adapter(instance: &str) -> Option<String> {
        let at = instance.find("luid_")?;
        let luid: String = instance[at..].split('_').take(3).collect::<Vec<_>>().join("_");
        (luid.len() == "luid_0x00000000_0x00000000".len()).then(|| luid.to_lowercase())
    }

    /// Each adapter's busiest engine: an engine's use summed over the processes using it, capped at 100.
    pub fn busiest_engines(samples: &[(String, f64)]) -> Vec<(String, f32)> {
        let mut engines: Vec<((String, String), f64)> = Vec::new();
        for (instance, value) in samples {
            let Some(luid) = adapter(instance) else { continue };
            // phys_N_eng_M names one engine of one physical adapter behind the LUID.
            let engine = instance.find("phys_").map(|at| instance[at..].split('_').take(4).collect::<Vec<_>>().join("_")).unwrap_or_default();
            match engines.iter_mut().find(|e| e.0.0 == luid && e.0.1 == engine) {
                Some(e) => e.1 += value,
                None => engines.push(((luid, engine), *value)),
            }
        }
        let mut busiest: Vec<(String, f32)> = Vec::new();
        for ((luid, _), sum) in engines {
            let sum = sum.clamp(0.0, 100.0) as f32;
            match busiest.iter_mut().find(|b| b.0 == luid) {
                Some(b) => b.1 = b.1.max(sum),
                None => busiest.push((luid, sum)),
            }
        }
        busiest
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::{Activity, Gpu};
    use std::ffi::{c_char, c_void};

    type CFTypeRef = *const c_void;
    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOServiceMatching(name: *const c_char) -> *mut c_void;
        fn IOServiceGetMatchingServices(main_port: u32, matching: *mut c_void, iterator: *mut u32) -> i32;
        fn IOIteratorNext(iterator: u32) -> u32;
        fn IOObjectRelease(object: u32) -> i32;
        fn IORegistryEntryCreateCFProperty(entry: u32, key: CFTypeRef, allocator: CFTypeRef, options: u32) -> CFTypeRef;
        fn IORegistryEntrySearchCFProperty(entry: u32, plane: *const c_char, key: CFTypeRef, allocator: CFTypeRef, options: u32) -> CFTypeRef;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(object: CFTypeRef);
        fn CFGetTypeID(object: CFTypeRef) -> usize;
        fn CFStringGetTypeID() -> usize;
        fn CFNumberGetTypeID() -> usize;
        fn CFDataGetTypeID() -> usize;
        fn CFDictionaryGetTypeID() -> usize;
        fn CFStringCreateWithCString(allocator: CFTypeRef, text: *const c_char, encoding: u32) -> CFTypeRef;
        fn CFStringGetCString(string: CFTypeRef, buffer: *mut c_char, size: isize, encoding: u32) -> u8;
        fn CFNumberGetValue(number: CFTypeRef, kind: isize, value: *mut c_void) -> u8;
        fn CFDataGetBytePtr(data: CFTypeRef) -> *const u8;
        fn CFDataGetLength(data: CFTypeRef) -> isize;
        fn CFDictionaryGetValue(dict: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
    }
    const UTF8: u32 = 0x0800_0100;
    const SINT64: isize = 4;
    /// kIORegistryIterateRecursively | kIORegistryIterateParents: up to the PCI device that names a discrete card.
    const UP: u32 = 1 | 2;

    /// A CF object this code created, released once.
    struct Owned(CFTypeRef);
    impl Drop for Owned {
        // SAFETY: created by a Create call, released only here.
        fn drop(&mut self) { if !self.0.is_null() { unsafe { CFRelease(self.0) } } }
    }

    fn key(name: &str) -> Owned {
        let name = std::ffi::CString::new(name).unwrap_or_default();
        // SAFETY: a nul-terminated string, copied by the call.
        Owned(unsafe { CFStringCreateWithCString(std::ptr::null(), name.as_ptr(), UTF8) })
    }

    /// A CFString's text, or a CFData's (Intel Macs name their GPU in bytes ending in a nul).
    fn string(value: CFTypeRef) -> Option<String> {
        if value.is_null() { return None }
        // SAFETY: the type is checked before each typed call; the buffer outlives the call.
        unsafe {
            let id = CFGetTypeID(value);
            if id == CFStringGetTypeID() {
                let mut buf = [0 as c_char; 256];
                (CFStringGetCString(value, buf.as_mut_ptr(), buf.len() as isize, UTF8) != 0)
                    .then(|| std::ffi::CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned())
            } else if id == CFDataGetTypeID() {
                let (ptr, len) = (CFDataGetBytePtr(value), CFDataGetLength(value));
                if ptr.is_null() || len <= 0 { return None }
                let bytes = std::slice::from_raw_parts(ptr, len as usize);
                Some(String::from_utf8_lossy(bytes.split(|&b| b == 0).next().unwrap_or_default()).into_owned())
            } else { None }
        }
    }

    fn integer(dict: CFTypeRef, name: &str) -> Option<i64> {
        let k = key(name);
        // SAFETY: `dict` is a CFDictionary; the value it returns is borrowed, its type checked.
        unsafe {
            let v = CFDictionaryGetValue(dict, k.0);
            let mut n = 0i64;
            (!v.is_null() && CFGetTypeID(v) == CFNumberGetTypeID() && CFNumberGetValue(v, SINT64, (&mut n as *mut i64).cast()) != 0).then_some(n)
        }
    }

    pub struct Reader;

    impl Reader {
        pub fn new() -> Reader { Reader }

        /// Every IOAccelerator that reports its use. Quick: registry reads, no process.
        pub fn read(&mut self) -> Vec<Gpu> {
            let mut gpus = Vec::new();
            let mut iter = 0u32;
            // SAFETY: the matching dictionary is consumed by the call; each entry and the iterator are released once.
            unsafe {
                if IOServiceGetMatchingServices(0, IOServiceMatching(c"IOAccelerator".as_ptr()), &mut iter) != 0 { return gpus }
                loop {
                    let entry = IOIteratorNext(iter);
                    if entry == 0 { break }
                    let stats = Owned(IORegistryEntryCreateCFProperty(entry, key("PerformanceStatistics").0, std::ptr::null(), 0));
                    let busy = (!stats.0.is_null() && CFGetTypeID(stats.0) == CFDictionaryGetTypeID())
                        .then(|| integer(stats.0, "Device Utilization %")).flatten();
                    if let Some(busy) = busy {
                        let name = ["model", "IOClass"].into_iter().find_map(|property| {
                            let model = Owned(IORegistryEntrySearchCFProperty(entry, c"IOService".as_ptr(), key(property).0, std::ptr::null(), UP));
                            string(model.0).map(|n| n.trim().to_string()).filter(|n| !n.is_empty())
                        }).unwrap_or_else(|| "GPU".into());
                        // AMD cards in Intel Macs report their VRAM; Apple silicon shares system memory.
                        let memory = integer(stats.0, "vramUsedBytes").zip(integer(stats.0, "vramFreeBytes"))
                            .map(|(u, f)| (u.max(0) as u64, (u + f).max(0) as u64)).filter(|m| m.1 > 0);
                        gpus.push(Gpu { name, busy: (busy as f32).clamp(0.0, 100.0), activity: Activity::Utilization, memory });
                    }
                    IOObjectRelease(entry);
                }
                IOObjectRelease(iter);
            }
            gpus
        }
    }
}

#[cfg(test)]
mod tests {
    use super::shared::{adapter, busiest_engines};

    #[test]
    fn dedicated_allocations_are_not_classified_by_capacity() {
        assert_eq!(super::own_memory(128 << 20, 512 << 20), Some((128 << 20, 512 << 20)));
        assert_eq!(super::own_memory(3 << 30, 2 << 30), Some((2 << 30, 2 << 30)));
        assert_eq!(super::own_memory(0, 0), None);
    }

    #[test]
    fn an_adapter_is_its_busiest_engine_summed_over_processes() {
        let s = |n: &str, v: f64| (n.to_string(), v);
        let samples = [
            s("pid_10_luid_0x00000000_0x0000D1B8_phys_0_eng_0_engtype_3D", 30.0),
            s("pid_11_luid_0x00000000_0x0000D1B8_phys_0_eng_0_engtype_3D", 25.0),
            s("pid_10_luid_0x00000000_0x0000D1B8_phys_0_eng_3_engtype_VideoDecode", 40.0),
            s("pid_12_luid_0x00000000_0x0000E2C9_phys_0_eng_0_engtype_3D", 80.0),
            s("pid_13_luid_0x00000000_0x0000E2C9_phys_0_eng_0_engtype_3D", 70.0),
        ];
        let busy = busiest_engines(&samples);
        assert_eq!(busy, vec![("luid_0x00000000_0x0000d1b8".to_string(), 55.0), ("luid_0x00000000_0x0000e2c9".to_string(), 100.0)]);
        assert_eq!(adapter("luid_0x00000000_0x0000D1B8_phys_0").as_deref(), Some("luid_0x00000000_0x0000d1b8"));
        assert_eq!(adapter("_Total"), None);
    }

    #[cfg(target_os = "linux")]
    mod linux {
        use crate::gpu::{Activity, Gpu, Reader};
        use std::path::Path;

        /// A sysfs with one card at `address` under DRM's `card` name.
        fn card(root: &Path, card: &str, address: &str, files: &[(&str, &str)]) {
            let device = root.join("sys/devices/pci0000:00").join(address);
            for (file, text) in files {
                let path = device.join(file);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, text).unwrap();
            }
            let drm = root.join("sys/class/drm").join(card);
            std::fs::create_dir_all(&drm).unwrap();
            std::os::unix::fs::symlink(&device, drm.join("device")).unwrap();
            // A connector of the same card isn't a second one.
            let connector = root.join("sys/class/drm").join(format!("{card}-HDMI-A-1"));
            std::fs::create_dir_all(&connector).unwrap();
            let _ = std::os::unix::fs::symlink(&device, connector.join("device"));
        }

        fn root(name: &str) -> std::path::PathBuf {
            let dir = std::env::temp_dir().join(format!("ripple-gpu-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("usr/share/hwdata")).unwrap();
            std::fs::write(dir.join("usr/share/hwdata/pci.ids"), "\
1002  Advanced Micro Devices, Inc. [AMD/ATI]
\t73bf  Navi 21 [Radeon RX 6800/6800 XT / 6900 XT]
\t\t1002 0e3a  Radeon RX 6900 XT
8086  Intel Corporation
\t3e92  CoffeeLake-S GT2 [UHD Graphics 630]
\t4680  Alder Lake-S GT1
").unwrap();
            dir
        }

        #[test]
        fn amd_reads_its_busy_percent_and_memory_and_sleeping_cards_stay_asleep() {
            let dir = root("amd");
            card(&dir, "card0", "0000:03:00.0", &[("vendor", "0x1002\n"), ("device", "0x73bf\n"), ("power/runtime_status", "active\n"),
                ("gpu_busy_percent", "37\n"), ("mem_info_vram_used", "2147483648\n"), ("mem_info_vram_total", "17163091968\n")]);
            // A suspended card is idle and its memory is not read.
            card(&dir, "card1", "0000:07:00.0", &[("vendor", "0x1002\n"), ("device", "0x1638\n"), ("power/runtime_status", "suspended\n"),
                ("gpu_busy_percent", "99\n"), ("mem_info_vram_used", "1\n"), ("mem_info_vram_total", "536870912\n")]);
            // A virtual GPU has nothing to read.
            card(&dir, "card2", "0000:00:01.0", &[("vendor", "0x1af4\n"), ("device", "0x1050\n")]);
            let gpus = Reader::at(&dir).read();
            assert_eq!(gpus, vec![
                Gpu { name: "AMD Radeon RX 6800/6800 XT / 6900 XT".into(), busy: 37.0, activity: Activity::Utilization, memory: Some((2 << 30, 17163091968)) },
                Gpu { name: "AMD GPU".into(), busy: 0.0, activity: Activity::Utilization, memory: None },
            ]);
            std::fs::remove_dir_all(dir).unwrap();
        }

        #[test]
        fn intel_is_busy_for_the_time_it_spends_out_of_rc6() {
            let dir = root("intel");
            card(&dir, "card1", "0000:00:02.0", &[("vendor", "0x8086\n"), ("device", "0x3e92\n"), ("drm/card1/gt/gt0/rc6_residency_ms", "1000\n")]);
            let mut reader = Reader::at(&dir);
            // Construction primes the counter: even the first sample has a baseline.
            // No RC6 residency accrued: fully awake, without implying engine usage.
            let gpus = reader.read();
            assert_eq!(gpus.len(), 1);
            assert_eq!(gpus[0].activity, Activity::AwakeEstimate);
            assert_eq!((gpus[0].name.as_str(), gpus[0].busy, gpus[0].memory), ("Intel UHD Graphics 630", 100.0, None));
            std::fs::write(dir.join("sys/devices/pci0000:00/0000:00:02.0/drm/card1/gt/gt0/rc6_residency_ms"), "1000000\n").unwrap();
            assert_eq!(reader.read()[0].busy, 0.0, "idle for longer than the wall time reads as idle, not below it");
            std::fs::remove_dir_all(dir).unwrap();
        }

        #[test]
        fn a_sleeping_nvidia_card_shows_idle_without_waking_it() {
            let dir = root("nvidia");
            let info = dir.join("proc/driver/nvidia/gpus/0000:01:00.0");
            std::fs::create_dir_all(&info).unwrap();
            std::fs::write(info.join("information"), "Model: \t\t NVIDIA GeForce RTX 3060 Laptop GPU\nIRQ:   \t\t 142\n").unwrap();
            let power = dir.join("sys/bus/pci/devices/0000:01:00.0/power");
            std::fs::create_dir_all(&power).unwrap();
            std::fs::write(power.join("runtime_status"), "suspended\n").unwrap();
            // Asleep, nvidia-smi isn't run (it isn't installed here either), and the card reads idle.
            assert_eq!(Reader::at(&dir).read(), vec![Gpu { name: "NVIDIA GeForce RTX 3060 Laptop GPU".into(), busy: 0.0, activity: Activity::Utilization, memory: None }]);
            std::fs::remove_dir_all(dir).unwrap();
        }

        #[test]
        fn nvidia_smi_readings_go_by_sysfs_address() {
            let out = "00000000:01:00.0, 23, 2048, 6144\n00000000:02:00.0, [N/A], 1, 2\n";
            let readings = super::super::imp::nvidia_smi(out);
            assert_eq!(readings.get("0000:01:00.0"), Some(&(23.0, Some((2048 << 20, 6144 << 20)))));
            assert_eq!(readings.len(), 1, "a card that can't tell its use is left out");
            assert_eq!(super::super::imp::pci_name("8086  Intel\n\t4680  Alder Lake-S GT1\n", "0x8086", "0x4680").as_deref(), Some("Alder Lake-S GT1"));
        }

        #[test]
        fn no_cards_reads_nothing() {
            assert_eq!(Reader::at(std::env::temp_dir().join("ripple-gpu-none-at-all")).read(), vec![]);
        }
    }
}
