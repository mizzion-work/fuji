//! The computer's numbers, as Fuji's status bar, yama's header and the
//! macOS widgets show them: CPU, GPU, memory, temperatures, the system
//! disk and network speed.
//!
//! [`Monitor::sample`] reads them once; [`Sampler`] reads them on its own
//! thread every few seconds and keeps the last minute or so.
//!
//! What each system gives without admin rights:
//!
//! | | macOS (Apple Silicon) | Linux | Windows |
//! |---|---|---|---|
//! | CPU, memory, disk, network | yes | yes | yes |
//! | GPU use | IORegistry | AMD (sysfs), NVIDIA (`nvidia-smi`) | "GPU Engine" counters |
//! | CPU temperature | SoC sensors (IOHID) | hwmon (coretemp, k10temp, …) | only where Windows exposes thermal zones to users (rare) |
//! | GPU temperature | SoC sensors | AMD hwmon, NVIDIA (`nvidia-smi`) | NVIDIA (`nvidia-smi`) |
//!
//! A value the computer doesn't give is `None`, never a guess.

mod gpu;
mod temps;

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sysinfo::{Components, Disks, Networks, System};

/// How many samples a [`Sampler`] keeps.
pub const HISTORY: usize = 60;

/// One reading of everything.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    /// Unix seconds.
    pub at: i64,
    /// All cores together, 0–100.
    pub cpu: f32,
    pub cpu_cores: usize,
    /// 0–100; `None` when the computer doesn't say.
    #[serde(default)]
    pub gpu: Option<f32>,
    pub mem_used: u64,
    pub mem_total: u64,
    pub swap_used: u64,
    pub swap_total: u64,
    /// °C, the hottest CPU sensor.
    #[serde(default)]
    pub cpu_temp: Option<f32>,
    /// °C, the hottest GPU sensor.
    #[serde(default)]
    pub gpu_temp: Option<f32>,
    /// The system disk (`/`, or the Windows system drive).
    pub disk_used: u64,
    pub disk_total: u64,
    pub disk_mount: String,
    /// Bytes per second, all real network interfaces together.
    pub net_rx: u64,
    pub net_tx: u64,
}

impl Snapshot {
    pub fn mem_percent(&self) -> f32 {
        percent(self.mem_used, self.mem_total)
    }

    pub fn disk_percent(&self) -> f32 {
        percent(self.disk_used, self.disk_total)
    }

    /// The hotter of the CPU and GPU temperatures.
    pub fn hottest(&self) -> Option<f32> {
        match (self.cpu_temp, self.gpu_temp) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        }
    }

    /// The values this computer didn't give, in words ("GPU use").
    pub fn missing(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.gpu.is_none() {
            out.push("GPU use");
        }
        if self.cpu_temp.is_none() {
            out.push("CPU temperature");
        }
        if self.gpu_temp.is_none() {
            out.push("GPU temperature");
        }
        out
    }
}

fn percent(used: u64, total: u64) -> f32 {
    if total == 0 {
        0.0
    } else {
        (used as f64 / total as f64 * 100.0) as f32
    }
}

/// `12.3 GB`, `512 MB`, `0 B` (powers of 1024, as Activity Monitor and
/// Task Manager count memory).
pub fn fmt_bytes(b: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut v = b as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{b} B")
    } else if v >= 100.0 {
        format!("{v:.0} {}", UNITS[u])
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

/// `1.2 MB/s`.
pub fn fmt_rate(bytes_per_sec: u64) -> String {
    format!("{}/s", fmt_bytes(bytes_per_sec))
}

/// `23%`.
pub fn fmt_percent(p: f32) -> String {
    format!("{:.0}%", p.clamp(0.0, 100.0))
}

/// `54°C`, or `—` when there is none.
pub fn fmt_temp(t: Option<f32>) -> String {
    match t {
        Some(t) => format!("{t:.0}°C"),
        None => "—".into(),
    }
}

/// Reads the numbers; keep one and call [`Monitor::sample`] every few
/// seconds (CPU use and network speed are measured between two calls).
pub struct Monitor {
    sys: System,
    nets: Networks,
    disks: Disks,
    comps: Components,
    gpu: gpu::Probe,
    last: Instant,
    samples: u64,
}

impl Default for Monitor {
    fn default() -> Self {
        Self::new()
    }
}

impl Monitor {
    pub fn new() -> Monitor {
        let mut sys = System::new();
        sys.refresh_cpu_usage();
        sys.refresh_memory();
        Monitor {
            sys,
            nets: Networks::new_with_refreshed_list(),
            disks: Disks::new_with_refreshed_list(),
            comps: Components::new_with_refreshed_list(),
            gpu: gpu::Probe::new(),
            last: Instant::now(),
            samples: 0,
        }
    }

    pub fn sample(&mut self) -> Snapshot {
        let now = Instant::now();
        let secs = now.duration_since(self.last).as_secs_f64().max(0.001);
        self.last = now;
        self.samples += 1;

        self.sys.refresh_cpu_usage();
        self.sys.refresh_memory();

        self.nets.refresh();
        let (mut rx, mut tx) = (0u64, 0u64);
        for (name, data) in self.nets.iter() {
            if counts_interface(name) {
                rx = rx.saturating_add(data.received());
                tx = tx.saturating_add(data.transmitted());
            }
        }

        // Interfaces and disks come and go: list them again now and then.
        if self.samples % 30 == 0 {
            self.nets.refresh_list();
            self.disks.refresh_list();
            self.comps.refresh_list();
        } else {
            self.disks.refresh();
            self.comps.refresh();
        }

        let (disk_used, disk_total, disk_mount) = system_disk(&self.disks);
        let mut t = temps::pick(
            self.comps
                .iter()
                .map(|c| (c.label().to_string(), c.temperature())),
        );
        let g = self.gpu.sample();
        if t.gpu.is_none() {
            t.gpu = g.temp;
        }

        Snapshot {
            at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or_default(),
            cpu: self.sys.global_cpu_usage().clamp(0.0, 100.0),
            cpu_cores: self.sys.cpus().len(),
            gpu: g.busy.map(|b| b.clamp(0.0, 100.0)),
            mem_used: self.sys.used_memory(),
            mem_total: self.sys.total_memory(),
            swap_used: self.sys.used_swap(),
            swap_total: self.sys.total_swap(),
            cpu_temp: t.cpu,
            gpu_temp: t.gpu,
            disk_used,
            disk_total,
            disk_mount,
            net_rx: (rx as f64 / secs) as u64,
            net_tx: (tx as f64 / secs) as u64,
        }
    }
}

/// Real network interfaces: not loopback, VPN tunnels (their traffic also
/// passes a real interface) or container bridges.
fn counts_interface(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    const SKIP: [&str; 11] = [
        "lo", "utun", "awdl", "llw", "gif", "stf", "veth", "docker", "br-", "virbr", "anpi",
    ];
    !(SKIP.iter().any(|p| n.starts_with(p)) || n.contains("loopback"))
}

/// The disk the system runs from: `/` on macOS and Linux, the system drive
/// on Windows; else the largest.
fn system_disk(disks: &Disks) -> (u64, u64, String) {
    let root = system_root();
    let pick = disks
        .iter()
        .find(|d| same_mount(d.mount_point(), &root))
        .or_else(|| disks.iter().max_by_key(|d| d.total_space()));
    match pick {
        Some(d) => (
            d.total_space().saturating_sub(d.available_space()),
            d.total_space(),
            d.mount_point().display().to_string(),
        ),
        None => (0, 0, String::new()),
    }
}

fn system_root() -> String {
    if cfg!(windows) {
        let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        format!("{}\\", drive.trim_end_matches('\\'))
    } else {
        "/".into()
    }
}

fn same_mount(mount: &Path, root: &str) -> bool {
    mount.to_string_lossy().eq_ignore_ascii_case(root)
}

/// Samples on its own thread every `every`; stops when dropped.
pub struct Sampler {
    shared: Arc<Shared>,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

#[derive(Default)]
struct State {
    history: VecDeque<Snapshot>,
    /// Counts samples, to notice a new one.
    generation: u64,
    stop: bool,
}

impl Sampler {
    pub fn start(every: Duration) -> Sampler {
        let shared = Arc::new(Shared {
            state: Mutex::new(State::default()),
            wake: Condvar::new(),
        });
        let s2 = shared.clone();
        let spawned = std::thread::Builder::new()
            .name("sysmon".into())
            .spawn(move || {
                let mut monitor = Monitor::new();
                // CPU use needs two readings some time apart.
                std::thread::sleep(
                    sysinfo::MINIMUM_CPU_UPDATE_INTERVAL.max(Duration::from_millis(500)),
                );
                loop {
                    let snap = monitor.sample();
                    let mut st = s2.state.lock().unwrap();
                    if st.stop {
                        return;
                    }
                    st.history.push_back(snap);
                    while st.history.len() > HISTORY {
                        st.history.pop_front();
                    }
                    st.generation += 1;
                    let (st, _) = s2.wake.wait_timeout_while(st, every, |s| !s.stop).unwrap();
                    if st.stop {
                        return;
                    }
                }
            });
        if let Err(e) = spawned {
            eprintln!("sysmon: couldn't start its thread: {e}");
        }
        Sampler { shared }
    }

    /// The newest sample, once the first is in.
    pub fn latest(&self) -> Option<Snapshot> {
        self.shared.state.lock().unwrap().history.back().cloned()
    }

    /// Up to [`HISTORY`] samples, oldest first.
    pub fn history(&self) -> Vec<Snapshot> {
        self.shared
            .state
            .lock()
            .unwrap()
            .history
            .iter()
            .cloned()
            .collect()
    }

    /// Goes up with every sample.
    pub fn generation(&self) -> u64 {
        self.shared.state.lock().unwrap().generation
    }
}

impl Drop for Sampler {
    fn drop(&mut self) {
        self.shared.state.lock().unwrap().stop = true;
        self.shared.wake.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(fmt_bytes(0), "0 B");
        assert_eq!(fmt_bytes(1023), "1023 B");
        assert_eq!(fmt_bytes(1536), "1.5 KB");
        assert_eq!(fmt_bytes(16 * 1024 * 1024 * 1024), "16.0 GB");
        assert_eq!(fmt_bytes(500 * 1024 * 1024 * 1024), "500 GB");
        assert_eq!(fmt_rate(2 * 1024 * 1024), "2.0 MB/s");
        assert_eq!(fmt_percent(23.4), "23%");
        assert_eq!(fmt_percent(140.0), "100%");
        assert_eq!(fmt_temp(Some(54.6)), "55°C");
        assert_eq!(fmt_temp(None), "—");
    }

    #[test]
    fn interfaces() {
        assert!(counts_interface("en0"));
        assert!(counts_interface("eth0"));
        assert!(counts_interface("wlp3s0"));
        assert!(counts_interface("Ethernet"));
        assert!(!counts_interface("lo0"));
        assert!(!counts_interface("lo"));
        assert!(!counts_interface("utun3"));
        assert!(!counts_interface("awdl0"));
        assert!(!counts_interface("docker0"));
        assert!(!counts_interface("Loopback Pseudo-Interface 1"));
    }

    #[test]
    fn snapshot_words() {
        let s = Snapshot {
            mem_used: 4,
            mem_total: 16,
            disk_used: 1,
            disk_total: 4,
            cpu_temp: Some(50.0),
            ..Default::default()
        };
        assert_eq!(s.mem_percent(), 25.0);
        assert_eq!(s.disk_percent(), 25.0);
        assert_eq!(s.hottest(), Some(50.0));
        assert_eq!(s.missing(), vec!["GPU use", "GPU temperature"]);
        let back: Snapshot = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);
    }

    #[test]
    fn reads_this_computer() {
        let mut m = Monitor::new();
        std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
        let s = m.sample();
        // CI's log shows what each system gives (`-- --nocapture`).
        eprintln!("{s:#?}\nmissing: {:?}", s.missing());
        assert!(s.mem_total > 0, "{s:?}");
        assert!(s.cpu_cores > 0, "{s:?}");
        assert!((0.0..=100.0).contains(&s.cpu), "{s:?}");
        assert!(s.at > 0);
    }

    /// Lists the sensors sysinfo sees (for CI logs: which names to match).
    #[test]
    fn lists_sensors() {
        for c in Components::new_with_refreshed_list().iter() {
            eprintln!("sensor {:?}: {}", c.label(), c.temperature());
        }
        eprintln!("gpu {:?}", gpu::Probe::new().sample());
    }

    #[test]
    fn sampler_samples_and_stops() {
        let s = Sampler::start(Duration::from_millis(50));
        let deadline = Instant::now() + Duration::from_secs(10);
        while s.generation() < 2 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(s.generation() >= 2);
        assert!(s.latest().is_some());
        assert!(!s.history().is_empty());
        drop(s);
    }
}
