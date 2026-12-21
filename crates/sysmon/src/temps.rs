//! Which temperature sensors are the CPU's and which the GPU's, by name.
//!
//! sysinfo reads them: IOHID sensors on Apple Silicon ("pACC MTR Temp
//! Sensor3", "GPU MTR Temp Sensor1", "PMU tdie2"), SMC keys on Intel Macs,
//! hwmon on Linux ("coretemp Package id 0", "k10temp Tctl", "amdgpu edge"),
//! WMI thermal zones on Windows (usually only for administrators).

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Temps {
    pub cpu: Option<f32>,
    pub gpu: Option<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Cpu,
    Gpu,
    /// A board or ACPI zone: stands in for the CPU when nothing better.
    Zone,
    Other,
}

fn kind(label: &str) -> Kind {
    let l = label.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| l.contains(w));
    if has(&["gpu", "amdgpu", "radeon", "nouveau"]) {
        Kind::Gpu
    } else if has(&[
        "acc mtr",
        "tdie",
        "cpu",
        "package id",
        "tctl",
        "coretemp",
        "k10temp",
        "zenpower",
        "x86_pkg",
        "core ",
    ]) {
        Kind::Cpu
    } else if has(&["acpitz", "thermal zone", "thermal_zone", "soc_thermal"]) {
        Kind::Zone
    } else {
        Kind::Other
    }
}

fn plausible(t: f32) -> bool {
    t.is_finite() && (1.0..=150.0).contains(&t)
}

/// The hottest CPU sensor and the hottest GPU sensor.
pub fn pick(readings: impl Iterator<Item = (String, f32)>) -> Temps {
    let (mut cpu, mut gpu, mut zone) = (None::<f32>, None::<f32>, None::<f32>);
    let max = |slot: &mut Option<f32>, t: f32| *slot = Some(slot.map_or(t, |m| m.max(t)));
    for (label, t) in readings {
        if !plausible(t) {
            continue;
        }
        match kind(&label) {
            Kind::Cpu => max(&mut cpu, t),
            Kind::Gpu => max(&mut gpu, t),
            Kind::Zone => max(&mut zone, t),
            Kind::Other => {}
        }
    }
    Temps {
        cpu: cpu.or(zone),
        gpu,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(v: &[(&str, f32)]) -> Temps {
        pick(v.iter().map(|(l, t)| (l.to_string(), *t)))
    }

    #[test]
    fn apple_silicon() {
        let t = p(&[
            ("pACC MTR Temp Sensor3", 48.0),
            ("eACC MTR Temp Sensor0", 41.0),
            ("GPU MTR Temp Sensor1", 39.5),
            ("NAND CH0 temp", 33.0),
            ("gas gauge battery", 30.0),
            ("PMU tcal", 51.0),
        ]);
        assert_eq!(t.cpu, Some(48.0));
        assert_eq!(t.gpu, Some(39.5));
    }

    #[test]
    fn linux() {
        let t = p(&[
            ("coretemp Package id 0", 61.0),
            ("coretemp Core 0", 58.0),
            ("nvme Composite", 40.0),
            ("amdgpu edge", 52.0),
            ("acpitz temp1", 70.0),
        ]);
        assert_eq!(t.cpu, Some(61.0));
        assert_eq!(t.gpu, Some(52.0));
        assert_eq!(p(&[("k10temp Tctl", 66.5)]).cpu, Some(66.5));
    }

    #[test]
    fn zones_stand_in_and_junk_is_dropped() {
        assert_eq!(p(&[("acpitz temp1", 45.0)]).cpu, Some(45.0));
        assert_eq!(p(&[("coretemp Core 0", f32::NAN)]).cpu, None);
        assert_eq!(p(&[("coretemp Core 0", 0.0)]).cpu, None);
        assert_eq!(p(&[("coretemp Core 0", 3000.0)]).cpu, None);
        assert_eq!(p(&[("nvme Composite", 40.0)]), Temps::default());
    }
}
