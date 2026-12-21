//! GPU use (and, where only the driver tells, GPU temperature).
//!
//! - macOS: the IORegistry's `IOAccelerator` services carry
//!   `PerformanceStatistics` ▸ `Device Utilization %` (no admin rights).
//! - Linux: AMD cards write `gpu_busy_percent` in sysfs; NVIDIA cards
//!   answer through `nvidia-smi`. Intel GPUs give neither without root.
//! - Windows: the "GPU Engine" performance counters (what Task Manager
//!   shows), and `nvidia-smi` for an NVIDIA card's temperature.

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Reading {
    pub busy: Option<f32>,
    pub temp: Option<f32>,
}

pub struct Probe {
    #[cfg(windows)]
    pdh: Option<windows::Pdh>,
    #[cfg(not(target_os = "macos"))]
    nvidia: Option<std::path::PathBuf>,
    #[cfg(not(target_os = "macos"))]
    samples: u64,
    #[cfg(not(target_os = "macos"))]
    last_nvidia: Reading,
}

impl Probe {
    pub fn new() -> Probe {
        Probe {
            #[cfg(windows)]
            pdh: windows::Pdh::open(),
            #[cfg(not(target_os = "macos"))]
            nvidia: find_on_path(if cfg!(windows) {
                "nvidia-smi.exe"
            } else {
                "nvidia-smi"
            }),
            #[cfg(not(target_os = "macos"))]
            samples: 0,
            #[cfg(not(target_os = "macos"))]
            last_nvidia: Reading::default(),
        }
    }

    #[cfg(target_os = "macos")]
    pub fn sample(&mut self) -> Reading {
        Reading {
            busy: macos::utilization(),
            temp: None,
        }
    }

    #[cfg(not(target_os = "macos"))]
    pub fn sample(&mut self) -> Reading {
        self.samples += 1;
        // nvidia-smi takes a moment: ask every third sample.
        if self.nvidia.is_some() && (self.samples % 3 == 1) {
            let r = self.nvidia.as_deref().and_then(nvidia_smi);
            match r {
                Some(r) => self.last_nvidia = r,
                None => {
                    // Gone or broken: stop asking.
                    self.nvidia = None;
                    self.last_nvidia = Reading::default();
                }
            }
        }
        #[cfg(windows)]
        let own = self.pdh.as_mut().and_then(windows::Pdh::sample);
        #[cfg(target_os = "linux")]
        let own = linux::sysfs_busy();
        #[cfg(not(any(windows, target_os = "linux")))]
        let own: Option<f32> = None;
        Reading {
            busy: match (own, self.last_nvidia.busy) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            },
            temp: self.last_nvidia.temp,
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn find_on_path(name: &str) -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

#[cfg(not(target_os = "macos"))]
fn nvidia_smi(program: &std::path::Path) -> Option<Reading> {
    let mut cmd = std::process::Command::new(program);
    cmd.args([
        "--query-gpu=utilization.gpu,temperature.gpu",
        "--format=csv,noheader,nounits",
    ])
    .stdin(std::process::Stdio::null())
    .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    parse_nvidia(&String::from_utf8_lossy(&out.stdout))
}

/// `nvidia-smi` lines: `34, 56` per card; the busiest and hottest.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn parse_nvidia(out: &str) -> Option<Reading> {
    let mut r = Reading::default();
    let mut any = false;
    for line in out.lines() {
        let mut parts = line.split(',').map(|p| p.trim().parse::<f32>().ok());
        let busy = parts.next().flatten();
        let temp = parts.next().flatten();
        if let Some(b) = busy {
            r.busy = Some(r.busy.map_or(b, |m: f32| m.max(b)));
            any = true;
        }
        if let Some(t) = temp {
            r.temp = Some(r.temp.map_or(t, |m: f32| m.max(t)));
            any = true;
        }
    }
    any.then_some(r)
}

#[cfg(target_os = "linux")]
mod linux {
    /// The busiest AMD card (`/sys/class/drm/card*/device/gpu_busy_percent`).
    pub fn sysfs_busy() -> Option<f32> {
        let mut best: Option<f32> = None;
        for e in std::fs::read_dir("/sys/class/drm").ok()?.flatten() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            if !name.starts_with("card") || name.contains('-') {
                continue;
            }
            let Ok(s) = std::fs::read_to_string(e.path().join("device/gpu_busy_percent")) else {
                continue;
            };
            if let Ok(v) = s.trim().parse::<f32>() {
                best = Some(best.map_or(v, |b| b.max(v)));
            }
        }
        best
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::{CStr, c_char, c_void};

    use core_foundation_sys::base::{CFGetTypeID, CFRelease, CFTypeRef, kCFAllocatorDefault};
    use core_foundation_sys::dictionary::{
        CFDictionaryGetTypeID, CFDictionaryGetValue, CFDictionaryRef,
    };
    use core_foundation_sys::number::{
        CFNumberGetTypeID, CFNumberGetValue, CFNumberRef, kCFNumberSInt64Type,
    };
    use core_foundation_sys::string::{
        CFStringCreateWithCString, CFStringRef, kCFStringEncodingUTF8,
    };

    type IoObject = u32;

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOServiceMatching(name: *const c_char) -> CFDictionaryRef;
        fn IOServiceGetMatchingServices(
            main_port: u32,
            matching: CFDictionaryRef,
            existing: *mut IoObject,
        ) -> i32;
        fn IOIteratorNext(iterator: IoObject) -> IoObject;
        fn IOObjectRelease(object: IoObject) -> i32;
        fn IORegistryEntryCreateCFProperty(
            entry: IoObject,
            key: CFStringRef,
            allocator: *const c_void,
            options: u32,
        ) -> CFTypeRef;
    }

    /// A CFString that releases itself.
    struct Key(CFStringRef);

    impl Key {
        fn new(s: &CStr) -> Option<Key> {
            let k = unsafe {
                CFStringCreateWithCString(kCFAllocatorDefault, s.as_ptr(), kCFStringEncodingUTF8)
            };
            (!k.is_null()).then_some(Key(k))
        }
    }

    impl Drop for Key {
        fn drop(&mut self) {
            unsafe { CFRelease(self.0 as CFTypeRef) }
        }
    }

    /// The busiest GPU's "Device Utilization %".
    pub fn utilization() -> Option<f32> {
        let stats_key = Key::new(c"PerformanceStatistics")?;
        let util_key = Key::new(c"Device Utilization %")?;
        let mut best: Option<f32> = None;
        unsafe {
            // IOServiceGetMatchingServices takes over the matching dictionary.
            let matching = IOServiceMatching(c"IOAccelerator".as_ptr());
            if matching.is_null() {
                return None;
            }
            let mut iter: IoObject = 0;
            if IOServiceGetMatchingServices(0, matching, &mut iter) != 0 {
                return None;
            }
            loop {
                let svc = IOIteratorNext(iter);
                if svc == 0 {
                    break;
                }
                let stats =
                    IORegistryEntryCreateCFProperty(svc, stats_key.0, kCFAllocatorDefault as _, 0);
                if !stats.is_null() {
                    if CFGetTypeID(stats) == CFDictionaryGetTypeID() {
                        let v = CFDictionaryGetValue(
                            stats as CFDictionaryRef,
                            util_key.0 as *const c_void,
                        );
                        if !v.is_null() && CFGetTypeID(v as CFTypeRef) == CFNumberGetTypeID() {
                            let mut n: i64 = 0;
                            if CFNumberGetValue(
                                v as CFNumberRef,
                                kCFNumberSInt64Type,
                                &mut n as *mut i64 as *mut c_void,
                            ) {
                                let p = n as f32;
                                best = Some(best.map_or(p, |b| b.max(p)));
                            }
                        }
                    }
                    CFRelease(stats);
                }
                IOObjectRelease(svc);
            }
            IOObjectRelease(iter);
        }
        best
    }
}

#[cfg(windows)]
mod windows {
    use windows_sys::Win32::System::Performance::{
        PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA,
        PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
        PdhOpenQueryW,
    };

    /// The 3D engines of every process, added up (Task Manager's "3D").
    pub struct Pdh {
        query: PDH_HQUERY,
        counter: PDH_HCOUNTER,
    }

    impl Pdh {
        pub fn open() -> Option<Pdh> {
            let path: Vec<u16> = "\\GPU Engine(*engtype_3D)\\Utilization Percentage"
                .encode_utf16()
                .chain(Some(0))
                .collect();
            unsafe {
                let mut query: PDH_HQUERY = std::ptr::null_mut();
                if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 {
                    return None;
                }
                let mut counter: PDH_HCOUNTER = std::ptr::null_mut();
                if PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) != 0 {
                    PdhCloseQuery(query);
                    return None;
                }
                // Rates need a first collection to compare with.
                PdhCollectQueryData(query);
                Some(Pdh { query, counter })
            }
        }

        pub fn sample(&mut self) -> Option<f32> {
            unsafe {
                if PdhCollectQueryData(self.query) != 0 {
                    return None;
                }
                let (mut size, mut count) = (0u32, 0u32);
                let r = PdhGetFormattedCounterArrayW(
                    self.counter,
                    PDH_FMT_DOUBLE,
                    &mut size,
                    &mut count,
                    std::ptr::null_mut(),
                );
                if r != PDH_MORE_DATA || size == 0 {
                    // No 3D engine instances right now: nothing runs on it.
                    return (r == 0).then_some(0.0);
                }
                // u64 elements keep the buffer aligned for the items' f64s.
                let mut buf = vec![0u64; (size as usize).div_ceil(8)];
                let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
                if PdhGetFormattedCounterArrayW(
                    self.counter,
                    PDH_FMT_DOUBLE,
                    &mut size,
                    &mut count,
                    items,
                ) != 0
                {
                    return None;
                }
                let items = std::slice::from_raw_parts(items, count as usize);
                let total: f64 = items
                    .iter()
                    .filter(|i| i.FmtValue.CStatus == 0)
                    .map(|i| i.FmtValue.Anonymous.doubleValue)
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .sum();
                Some(total.min(100.0) as f32)
            }
        }
    }

    impl Drop for Pdh {
        fn drop(&mut self) {
            unsafe {
                PdhCloseQuery(self.query);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvidia_lines() {
        assert_eq!(
            parse_nvidia("34, 56\n80, 61\n"),
            Some(Reading {
                busy: Some(80.0),
                temp: Some(61.0)
            })
        );
        assert_eq!(
            parse_nvidia("[N/A], 40\n"),
            Some(Reading {
                busy: None,
                temp: Some(40.0)
            })
        );
        assert_eq!(parse_nvidia(""), None);
    }

    #[test]
    fn probe_runs() {
        let mut p = Probe::new();
        let r = p.sample();
        if let Some(b) = r.busy {
            assert!(b >= 0.0);
        }
    }
}
