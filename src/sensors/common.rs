//! Sensor ids that work on every PC. Each maps to a real sensor of the
//! running system, so a layout keeps working when it moves between PCs.

use super::{Hardware, Kind, Reading, Sensor, Unit};

/// Every common metric with its label.
pub const METRICS: &[(&str, &str)] = &[
    ("cpu.temperature", "CPU temperature"),
    ("cpu.load", "CPU load"),
    ("cpu.clock", "CPU clock"),
    ("cpu.power", "CPU power"),
    ("cpu.fan", "CPU fan"),
    ("gpu.temperature", "GPU temperature"),
    ("gpu.load", "GPU load"),
    ("gpu.clock", "GPU clock"),
    ("gpu.memory_used", "GPU memory used"),
    ("gpu.power", "GPU power"),
    ("gpu.fan", "GPU fan"),
    ("memory.used", "Memory used"),
    ("memory.load", "Memory load"),
    ("network.download", "Network download"),
    ("network.upload", "Network upload"),
    ("disk.read", "Disk read"),
    ("disk.write", "Disk write"),
];

#[derive(Clone, Copy)]
enum Combine {
    /// The first preferred sensor with a value, else any with a value.
    First,
    /// The first preferred sensor with a value, else the mean of all.
    MeanFallback,
    /// The sum of every preferred sensor with a value.
    Sum,
}

struct Rule {
    hardware: Hardware,
    kind: Kind,
    names: &'static [&'static str],
    combine: Combine,
    unit: Unit,
}

fn rule(metric: &str) -> Option<Rule> {
    use Combine::*;
    use Hardware::*;
    use Kind::*;
    let (hardware, kind, names, combine, unit): (_, _, &'static [&'static str], _, _) = match metric
    {
        "cpu.temperature" => (
            Cpu,
            Temperature,
            &[
                "Core (Tctl/Tdie)",
                "CPU Package",
                "Tctl",
                "Package id 0",
                "Tdie",
                "cpu_thermal",
                "x86_pkg_temp",
            ],
            First,
            Unit::Celsius,
        ),
        "cpu.load" => (Cpu, Load, &["CPU Total", "total"], First, Unit::Percent),
        "cpu.clock" => (
            Cpu,
            Clock,
            &["Cores (Average)", "average"],
            MeanFallback,
            Unit::Megahertz,
        ),
        "cpu.power" => (Cpu, Power, &["CPU Package", "Package"], First, Unit::Watts),
        "cpu.fan" => (
            Motherboard,
            Fan,
            &["CPU Fan", "CPU", "fan1"],
            First,
            Unit::Rpm,
        ),
        "gpu.temperature" => (
            Gpu,
            Temperature,
            &["GPU Core", "edge"],
            First,
            Unit::Celsius,
        ),
        "gpu.load" => (Gpu, Load, &["GPU Core", "busy"], First, Unit::Percent),
        "gpu.clock" => (Gpu, Clock, &["GPU Core", "sclk"], First, Unit::Megahertz),
        "gpu.memory_used" => (
            Gpu,
            Data,
            &["GPU Memory Used", "D3D Dedicated Memory Used", "vram used"],
            First,
            Unit::Megabytes,
        ),
        "gpu.power" => (
            Gpu,
            Power,
            &["GPU Package", "GPU Power", "power1"],
            First,
            Unit::Watts,
        ),
        "gpu.fan" => (Gpu, Fan, &[], First, Unit::Rpm),
        "memory.used" => (
            Memory,
            Data,
            &["Memory Used", "used"],
            First,
            Unit::Megabytes,
        ),
        "memory.load" => (Memory, Load, &["Memory", "load"], First, Unit::Percent),
        "network.download" => (
            Network,
            Throughput,
            &["Download Speed", "download"],
            Sum,
            Unit::MegabytesPerSecond,
        ),
        "network.upload" => (
            Network,
            Throughput,
            &["Upload Speed", "upload"],
            Sum,
            Unit::MegabytesPerSecond,
        ),
        "disk.read" => (
            Storage,
            Throughput,
            &["Read Rate", "read"],
            Sum,
            Unit::MegabytesPerSecond,
        ),
        "disk.write" => (
            Storage,
            Throughput,
            &["Write Rate", "write"],
            Sum,
            Unit::MegabytesPerSecond,
        ),
        _ => return None,
    };
    Some(Rule {
        hardware,
        kind,
        names,
        combine,
        unit,
    })
}

pub fn is_common(metric: &str) -> bool {
    rule(metric).is_some()
}

/// The unit a common metric usually has. [`Unit::None`] for raw ids.
pub fn default_unit(metric: &str) -> Unit {
    rule(metric).map_or(Unit::None, |rule| rule.unit)
}

pub(super) fn hardware(metric: &str) -> Hardware {
    rule(metric).map_or(Hardware::Other, |rule| rule.hardware)
}

pub(super) fn kind(metric: &str) -> Kind {
    rule(metric).map_or(Kind::Other, |rule| rule.kind)
}

/// The GPU with the most dedicated memory, which is the graphics card on a
/// PC that also has integrated graphics. `None` when no GPU reports its
/// memory size, and then every GPU counts.
fn primary_gpu(sensors: &[Sensor]) -> Option<&str> {
    sensors
        .iter()
        .filter(|sensor| {
            sensor.hardware == Hardware::Gpu
                && sensor.kind == Kind::Data
                && sensor.name.eq_ignore_ascii_case("GPU Memory Total")
        })
        .filter_map(|sensor| Some((sensor.value?, sensor.hardware_name.as_str())))
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, name)| name)
}

/// The current value of a common metric, or `None` when no sensor of this
/// system provides it.
pub fn resolve(metric: &str, sensors: &[Sensor]) -> Option<Reading> {
    let rule = rule(metric)?;
    let gpu = (rule.hardware == Hardware::Gpu)
        .then(|| primary_gpu(sensors))
        .flatten();
    let candidates: Vec<&Sensor> = sensors
        .iter()
        .filter(|sensor| sensor.hardware == rule.hardware && sensor.kind == rule.kind)
        .filter(|sensor| gpu.is_none_or(|name| sensor.hardware_name == name))
        .collect();
    let named = |name: &'static str| {
        candidates
            .iter()
            .filter(move |sensor| sensor.name.eq_ignore_ascii_case(name))
            .copied()
    };
    let reading = |sensor: &Sensor| {
        sensor.value.map(|value| Reading {
            value,
            unit: sensor.unit,
        })
    };
    let preferred = || {
        rule.names
            .iter()
            .flat_map(|name| named(name))
            .find_map(reading)
    };
    match rule.combine {
        Combine::First => {
            preferred().or_else(|| candidates.iter().find_map(|sensor| reading(sensor)))
        }
        Combine::MeanFallback => preferred().or_else(|| {
            let values: Vec<Reading> = candidates
                .iter()
                .filter_map(|sensor| reading(sensor))
                .collect();
            let first = values.first()?;
            let mean = values.iter().map(|value| value.value).sum::<f64>() / values.len() as f64;
            Some(Reading {
                value: mean,
                unit: first.unit,
            })
        }),
        Combine::Sum => {
            let values: Vec<Reading> = rule
                .names
                .iter()
                .flat_map(|name| named(name))
                .filter_map(reading)
                .collect();
            let first = values.first()?;
            Some(Reading {
                value: values.iter().map(|value| value.value).sum(),
                unit: first.unit,
            })
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::sensors::{Hardware, Kind, Sensor, Unit};

    pub fn sensor(
        id: &str,
        name: &str,
        hardware: Hardware,
        kind: Kind,
        unit: Unit,
        value: Option<f64>,
    ) -> Sensor {
        Sensor {
            id: id.into(),
            name: name.into(),
            hardware_name: format!("{hardware:?}"),
            hardware,
            kind,
            unit,
            value,
        }
    }

    /// Shaped like LibreHardwareMonitor output: AMD CPU, NVIDIA GPU, two
    /// network adapters.
    #[rustfmt::skip]
    pub fn windows_fixture() -> Vec<Sensor> {
        use Hardware::*;
        use Kind::*;
        vec![
            sensor("/amdcpu/0/temperature/0", "Core (Tctl/Tdie)", Cpu, Temperature, Unit::Celsius, Some(61.5)),
            sensor("/amdcpu/0/temperature/1", "CCD1 (Tdie)", Cpu, Temperature, Unit::Celsius, Some(55.0)),
            sensor("/amdcpu/0/load/0", "CPU Total", Cpu, Load, Unit::Percent, Some(12.5)),
            sensor("/amdcpu/0/load/1", "CPU Core #1", Cpu, Load, Unit::Percent, Some(40.0)),
            sensor("/amdcpu/0/clock/1", "Core #1", Cpu, Clock, Unit::Megahertz, Some(4000.0)),
            sensor("/amdcpu/0/clock/2", "Core #2", Cpu, Clock, Unit::Megahertz, Some(5000.0)),
            sensor("/amdcpu/0/power/0", "Package", Cpu, Power, Unit::Watts, Some(65.0)),
            sensor("/lpc/nct6799d/fan/1", "Fan #2", Motherboard, Fan, Unit::Rpm, Some(900.0)),
            sensor("/lpc/nct6799d/fan/0", "CPU Fan", Motherboard, Fan, Unit::Rpm, Some(1200.0)),
            sensor("/gpu-nvidia/0/temperature/0", "GPU Core", Gpu, Temperature, Unit::Celsius, Some(48.0)),
            sensor("/gpu-nvidia/0/temperature/2", "GPU Hot Spot", Gpu, Temperature, Unit::Celsius, Some(58.0)),
            sensor("/gpu-nvidia/0/load/0", "GPU Core", Gpu, Load, Unit::Percent, Some(3.0)),
            sensor("/gpu-nvidia/0/smalldata/1", "GPU Memory Used", Gpu, Data, Unit::Megabytes, Some(2048.0)),
            sensor("/gpu-nvidia/0/fan/1", "GPU Fan 1", Gpu, Fan, Unit::Rpm, None),
            sensor("/gpu-nvidia/0/fan/2", "GPU Fan 2", Gpu, Fan, Unit::Rpm, Some(1500.0)),
            sensor("/ram/data/0", "Memory Used", Memory, Data, Unit::Megabytes, Some(16384.0)),
            sensor("/ram/load/0", "Memory", Memory, Load, Unit::Percent, Some(50.0)),
            sensor("/nic/eth/throughput/7", "Upload Speed", Network, Throughput, Unit::MegabytesPerSecond, Some(0.25)),
            sensor("/nic/eth/throughput/8", "Download Speed", Network, Throughput, Unit::MegabytesPerSecond, Some(1.5)),
            sensor("/nic/wifi/throughput/8", "Download Speed", Network, Throughput, Unit::MegabytesPerSecond, Some(0.5)),
            sensor("/nvme/0/throughput/0", "Read Rate", Storage, Throughput, Unit::MegabytesPerSecond, Some(10.0)),
            sensor("/nvme/0/throughput/1", "Write Rate", Storage, Throughput, Unit::MegabytesPerSecond, Some(2.0)),
        ]
    }

    /// Shaped like the Linux backend output.
    #[rustfmt::skip]
    pub fn linux_fixture() -> Vec<Sensor> {
        use Hardware::*;
        use Kind::*;
        vec![
            sensor("hwmon:k10temp/temp1", "Tctl", Cpu, Temperature, Unit::Celsius, Some(45.25)),
            sensor("proc:cpu/total", "total", Cpu, Load, Unit::Percent, Some(20.0)),
            sensor("proc:cpu/clock", "average", Cpu, Clock, Unit::Megahertz, Some(3600.0)),
            sensor("proc:memory/used", "used", Memory, Data, Unit::Megabytes, Some(8000.0)),
            sensor("proc:memory/load", "load", Memory, Load, Unit::Percent, Some(25.0)),
            sensor("proc:network/download", "download", Network, Throughput, Unit::MegabytesPerSecond, None),
            sensor("drm:card1/busy", "busy", Gpu, Load, Unit::Percent, Some(7.0)),
            sensor("hwmon:amdgpu/temp1", "edge", Gpu, Temperature, Unit::Celsius, Some(39.0)),
        ]
    }

    fn value(metric: &str, sensors: &[Sensor]) -> Option<f64> {
        resolve(metric, sensors).map(|reading| reading.value)
    }

    #[test]
    fn metrics_table_has_17_entries() {
        assert_eq!(METRICS.len(), 17);
        assert!(METRICS.iter().all(|(id, _)| is_common(id)));
        assert!(!is_common("/amdcpu/0/load/0"));
    }

    /// An integrated GPU listed before the graphics card, as on a Ryzen 7000
    /// desktop with an NVIDIA card.
    #[rustfmt::skip]
    fn two_gpus() -> Vec<Sensor> {
        use Hardware::*;
        use Kind::*;
        let gpu = |id: &str, name: &str, card: &str, kind, unit, value| Sensor {
            hardware_name: card.into(),
            ..sensor(id, name, Gpu, kind, unit, Some(value))
        };
        vec![
            gpu("/gpu-amd/0/load/0", "GPU Core", "AMD Radeon(TM) Graphics", Load, Unit::Percent, 0.0),
            gpu("/gpu-amd/0/temperature/0", "GPU VR SoC", "AMD Radeon(TM) Graphics", Temperature, Unit::Celsius, 43.0),
            gpu("/gpu-amd/0/smalldata/2", "GPU Memory Total", "AMD Radeon(TM) Graphics", Data, Unit::Megabytes, 512.0),
            gpu("/gpu-nvidia/0/load/0", "GPU Core", "NVIDIA GeForce RTX 4080 SUPER", Load, Unit::Percent, 22.0),
            gpu("/gpu-nvidia/0/temperature/0", "GPU Core", "NVIDIA GeForce RTX 4080 SUPER", Temperature, Unit::Celsius, 30.0),
            gpu("/gpu-nvidia/0/smalldata/2", "GPU Memory Total", "NVIDIA GeForce RTX 4080 SUPER", Data, Unit::Megabytes, 16376.0),
        ]
    }

    #[test]
    fn gpu_metrics_use_the_gpu_with_most_memory() {
        let sensors = two_gpus();
        assert_eq!(value("gpu.load", &sensors), Some(22.0));
        assert_eq!(value("gpu.temperature", &sensors), Some(30.0));
    }

    #[test]
    fn gpu_metrics_without_memory_total_use_any_gpu() {
        assert_eq!(value("gpu.load", &linux_fixture()), Some(7.0));
    }

    #[test]
    fn cpu_temperature_prefers_tctl() {
        assert_eq!(value("cpu.temperature", &windows_fixture()), Some(61.5));
        assert_eq!(value("cpu.temperature", &linux_fixture()), Some(45.25));
    }

    #[test]
    fn preferred_names_win_over_order() {
        // "Fan #2" comes first, "CPU Fan" is preferred.
        assert_eq!(value("cpu.fan", &windows_fixture()), Some(1200.0));
        // "GPU Hot Spot" is not preferred over "GPU Core".
        assert_eq!(value("gpu.temperature", &windows_fixture()), Some(48.0));
    }

    #[test]
    fn network_download_sums_adapters() {
        assert_eq!(value("network.download", &windows_fixture()), Some(2.0));
        let reading = resolve("network.download", &windows_fixture()).unwrap();
        assert_eq!(reading.unit, Unit::MegabytesPerSecond);
    }

    #[test]
    fn sum_of_only_missing_values_is_none() {
        assert_eq!(value("network.download", &linux_fixture()), None);
    }

    #[test]
    fn cpu_clock_falls_back_to_mean() {
        assert_eq!(value("cpu.clock", &windows_fixture()), Some(4500.0));
        assert_eq!(value("cpu.clock", &linux_fixture()), Some(3600.0));
    }

    #[test]
    fn missing_hardware_resolves_none() {
        let no_gpu: Vec<_> = windows_fixture()
            .into_iter()
            .filter(|sensor| sensor.hardware != Hardware::Gpu)
            .collect();
        assert_eq!(value("gpu.load", &no_gpu), None);
    }

    #[test]
    fn none_values_are_skipped() {
        // GPU Fan 1 has no value, GPU Fan 2 has one.
        assert_eq!(value("gpu.fan", &windows_fixture()), Some(1500.0));
    }

    #[test]
    fn name_match_ignores_case() {
        assert_eq!(value("cpu.load", &linux_fixture()), Some(20.0));
        assert_eq!(value("memory.load", &linux_fixture()), Some(25.0));
        assert_eq!(value("gpu.temperature", &linux_fixture()), Some(39.0));
    }

    #[test]
    fn unknown_metric_resolves_none() {
        assert_eq!(value("cpu.nope", &windows_fixture()), None);
    }

    #[test]
    fn default_units() {
        assert_eq!(default_unit("cpu.temperature"), Unit::Celsius);
        assert_eq!(default_unit("gpu.memory_used"), Unit::Megabytes);
        assert_eq!(default_unit("disk.write"), Unit::MegabytesPerSecond);
        assert_eq!(default_unit("cpu.fan"), Unit::Rpm);
        assert_eq!(default_unit("/raw/id"), Unit::None);
    }
}
