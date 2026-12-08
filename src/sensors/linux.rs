//! Native Linux sensors: hwmon, thermal zones, `/proc`, amdgpu sysfs and
//! NVIDIA's NVML. Everything here is readable without root.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use super::{Backend, Hardware, Kind, Result, Sensor, Unit};

const MEGABYTE: f64 = 1024.0 * 1024.0;
const SECTOR: f64 = 512.0;

/// Reads sensors from the files under `root`, which is `/` outside tests.
pub struct Native {
    root: PathBuf,
    previous: Option<Sample>,
    nvml: Option<nvml::Nvml>,
}

/// Counters that need two reads to become rates.
#[derive(Clone, Copy)]
struct Sample {
    at: Instant,
    cpu: Option<CpuTimes>,
    network: (u64, u64),
    disk: (u64, u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CpuTimes {
    total: u64,
    idle: u64,
}

impl Native {
    pub fn new() -> Self {
        Self {
            root: PathBuf::from("/"),
            previous: None,
            nvml: nvml::Nvml::load(),
        }
    }

    /// Reads a fake file tree in tests.
    #[cfg(test)]
    pub fn with_root(root: PathBuf) -> Self {
        Self {
            root,
            previous: None,
            nvml: None,
        }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.root.join(relative)
    }

    fn read(&self, relative: &str) -> Option<String> {
        fs::read_to_string(self.path(relative)).ok()
    }
}

impl Backend for Native {
    fn sensors(&mut self) -> Result<Vec<Sensor>> {
        let mut sensors = Vec::new();
        hwmon(&self.path("sys/class/hwmon"), &mut sensors);
        thermal(&self.path("sys/class/thermal"), &mut sensors);
        if let Some(clock) = cpu_clock(&self.path("sys/devices/system/cpu")) {
            sensors.push(proc_sensor(
                "cpu/clock",
                "average",
                Hardware::Cpu,
                Kind::Clock,
                Unit::Megahertz,
                Some(clock),
            ));
        }
        if let Some((total, available)) =
            self.read("proc/meminfo").as_deref().and_then(parse_meminfo)
        {
            let used = total.saturating_sub(available) as f64 / 1024.0;
            let load = if total == 0 {
                0.0
            } else {
                used * 1024.0 / total as f64 * 100.0
            };
            sensors.push(proc_sensor(
                "memory/used",
                "used",
                Hardware::Memory,
                Kind::Data,
                Unit::Megabytes,
                Some(used),
            ));
            sensors.push(proc_sensor(
                "memory/load",
                "load",
                Hardware::Memory,
                Kind::Load,
                Unit::Percent,
                Some(load),
            ));
        }
        drm(&self.path("sys/class/drm"), &mut sensors);
        if let Some(nvml) = &self.nvml {
            nvml.sensors(&mut sensors);
        }
        self.rates(&mut sensors);
        Ok(sensors)
    }
}

impl Native {
    /// CPU load, network and disk rates from the change since the last read.
    fn rates(&mut self, sensors: &mut Vec<Sensor>) {
        let stat = self.read("proc/stat");
        let network = self.read("proc/net/dev");
        let disk = self.read("proc/diskstats");
        let now = Sample {
            at: Instant::now(),
            cpu: stat.as_deref().and_then(parse_proc_stat),
            network: network.as_deref().map(parse_net_dev).unwrap_or_default(),
            disk: disk.as_deref().map(parse_diskstats).unwrap_or_default(),
        };
        let previous = self.previous.replace(now);
        let seconds =
            previous.map(|previous| now.at.duration_since(previous.at).as_secs_f64().max(1e-3));
        let rate = |before: u64, after: u64, scale: f64| {
            seconds.map(|seconds| after.saturating_sub(before) as f64 * scale / MEGABYTE / seconds)
        };
        if now.cpu.is_some() {
            let load = previous
                .and_then(|previous| previous.cpu)
                .zip(now.cpu)
                .and_then(|(before, after)| cpu_load(before, after));
            sensors.push(proc_sensor(
                "cpu/total",
                "total",
                Hardware::Cpu,
                Kind::Load,
                Unit::Percent,
                load,
            ));
        }
        let (rx, tx) = previous.map_or((0, 0), |previous| previous.network);
        if network.is_some() {
            sensors.push(proc_sensor(
                "network/download",
                "download",
                Hardware::Network,
                Kind::Throughput,
                Unit::MegabytesPerSecond,
                rate(rx, now.network.0, 1.0),
            ));
            sensors.push(proc_sensor(
                "network/upload",
                "upload",
                Hardware::Network,
                Kind::Throughput,
                Unit::MegabytesPerSecond,
                rate(tx, now.network.1, 1.0),
            ));
        }
        let (read, written) = previous.map_or((0, 0), |previous| previous.disk);
        if disk.is_some() {
            sensors.push(proc_sensor(
                "disk/read",
                "read",
                Hardware::Storage,
                Kind::Throughput,
                Unit::MegabytesPerSecond,
                rate(read, now.disk.0, SECTOR),
            ));
            sensors.push(proc_sensor(
                "disk/write",
                "write",
                Hardware::Storage,
                Kind::Throughput,
                Unit::MegabytesPerSecond,
                rate(written, now.disk.1, SECTOR),
            ));
        }
    }
}

fn proc_sensor(
    id: &str,
    name: &str,
    hardware: Hardware,
    kind: Kind,
    unit: Unit,
    value: Option<f64>,
) -> Sensor {
    Sensor {
        id: format!("proc:{id}"),
        name: name.into(),
        hardware_name: "System".into(),
        hardware,
        kind,
        unit,
        value,
    }
}

fn read_number(path: &Path) -> Option<f64> {
    fs::read_to_string(path)
        .ok()?
        .trim()
        .parse::<i64>()
        .ok()
        .map(|value| value as f64)
}

fn read_trimmed(path: &Path) -> Option<String> {
    Some(fs::read_to_string(path).ok()?.trim().to_owned()).filter(|text| !text.is_empty())
}

/// Folder entries sorted by name, so sensor order is stable.
fn entries(folder: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<_> = fs::read_dir(folder)
        .map(|entries| {
            entries
                .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                .collect()
        })
        .unwrap_or_default();
    paths.sort();
    paths
}

fn file_name(path: &Path) -> &str {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
}

fn hwmon_hardware(name: &str) -> Hardware {
    match name {
        "k10temp" | "zenpower" | "coretemp" => Hardware::Cpu,
        "amdgpu" | "nouveau" | "radeon" | "i915" | "xe" => Hardware::Gpu,
        "nvme" | "drivetemp" => Hardware::Storage,
        _ => Hardware::Motherboard,
    }
}

fn hwmon(folder: &Path, sensors: &mut Vec<Sensor>) {
    for device in entries(folder) {
        let Some(chip) = read_trimmed(&device.join("name")) else {
            continue;
        };
        let hardware = hwmon_hardware(&chip);
        for path in entries(&device) {
            let file = file_name(&path);
            let Some((stem, suffix)) = file.split_once('_') else {
                continue;
            };
            let (kind, unit, scale) =
                match (stem.trim_end_matches(|c: char| c.is_ascii_digit()), suffix) {
                    ("temp", "input") => (Kind::Temperature, Unit::Celsius, 1000.0),
                    ("fan", "input") => (Kind::Fan, Unit::Rpm, 1.0),
                    ("in", "input") => (Kind::Voltage, Unit::Volts, 1000.0),
                    ("power", "average") => (Kind::Power, Unit::Watts, 1_000_000.0),
                    // Use the input only when the chip has no average.
                    ("power", "input") if !device.join(format!("{stem}_average")).exists() => {
                        (Kind::Power, Unit::Watts, 1_000_000.0)
                    }
                    _ => continue,
                };
            let Some(raw) = read_number(&path) else {
                continue;
            };
            let name = read_trimmed(&device.join(format!("{stem}_label")))
                .unwrap_or_else(|| stem.to_owned());
            sensors.push(Sensor {
                id: format!("hwmon:{chip}/{stem}"),
                name,
                hardware_name: chip.clone(),
                hardware,
                kind,
                unit,
                value: Some(raw / scale),
            });
        }
    }
}

fn thermal(folder: &Path, sensors: &mut Vec<Sensor>) {
    for zone in entries(folder) {
        if !file_name(&zone).starts_with("thermal_zone") {
            continue;
        }
        let (Some(kind), Some(raw)) = (
            read_trimmed(&zone.join("type")),
            read_number(&zone.join("temp")),
        ) else {
            continue;
        };
        let hardware = match kind.as_str() {
            "cpu_thermal" | "x86_pkg_temp" | "soc_thermal" => Hardware::Cpu,
            _ => Hardware::Other,
        };
        sensors.push(Sensor {
            id: format!("thermal:{kind}"),
            name: kind.clone(),
            hardware_name: "Thermal zones".into(),
            hardware,
            kind: Kind::Temperature,
            unit: Unit::Celsius,
            value: Some(raw / 1000.0),
        });
    }
}

/// The mean current clock of every core in MHz.
fn cpu_clock(folder: &Path) -> Option<f64> {
    let clocks: Vec<f64> = entries(folder)
        .into_iter()
        .filter(|path| {
            let name = file_name(path);
            name.strip_prefix("cpu")
                .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
        })
        .filter_map(|cpu| read_number(&cpu.join("cpufreq/scaling_cur_freq")))
        .collect();
    (!clocks.is_empty()).then(|| clocks.iter().sum::<f64>() / clocks.len() as f64 / 1000.0)
}

fn drm(folder: &Path, sensors: &mut Vec<Sensor>) {
    for card in entries(folder) {
        let name = file_name(&card);
        if !name
            .strip_prefix("card")
            .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
        {
            continue;
        }
        let device = card.join("device");
        if let Some(busy) = read_number(&device.join("gpu_busy_percent")) {
            sensors.push(Sensor {
                id: format!("drm:{name}/busy"),
                name: "busy".into(),
                hardware_name: name.to_owned(),
                hardware: Hardware::Gpu,
                kind: Kind::Load,
                unit: Unit::Percent,
                value: Some(busy),
            });
        }
        if let Some(used) = read_number(&device.join("mem_info_vram_used")) {
            sensors.push(Sensor {
                id: format!("drm:{name}/vram"),
                name: "vram used".into(),
                hardware_name: name.to_owned(),
                hardware: Hardware::Gpu,
                kind: Kind::Data,
                unit: Unit::Megabytes,
                value: Some(used / MEGABYTE),
            });
        }
    }
}

/// Total and idle (idle plus iowait) ticks of the "cpu" line.
fn parse_proc_stat(text: &str) -> Option<CpuTimes> {
    let line = text.lines().find(|line| line.starts_with("cpu "))?;
    let values: Vec<u64> = line
        .split_whitespace()
        .skip(1)
        .take(8)
        .filter_map(|value| value.parse().ok())
        .collect();
    if values.len() < 5 {
        return None;
    }
    Some(CpuTimes {
        total: values.iter().sum(),
        idle: values[3] + values[4],
    })
}

/// Busy share in percent between two samples.
fn cpu_load(before: CpuTimes, after: CpuTimes) -> Option<f64> {
    let total = after
        .total
        .checked_sub(before.total)
        .filter(|total| *total > 0)?;
    let idle = after.idle.saturating_sub(before.idle).min(total);
    Some((total - idle) as f64 / total as f64 * 100.0)
}

/// (MemTotal, MemAvailable) in kB.
fn parse_meminfo(text: &str) -> Option<(u64, u64)> {
    let field = |name: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(name))
            .and_then(|rest| rest.trim_start_matches(':').split_whitespace().next())
            .and_then(|value| value.parse().ok())
    };
    Some((field("MemTotal")?, field("MemAvailable")?))
}

/// Received and sent bytes of every interface except `lo`.
fn parse_net_dev(text: &str) -> (u64, u64) {
    text.lines()
        .filter_map(|line| line.split_once(':'))
        .filter(|(name, _)| name.trim() != "lo")
        .filter_map(|(_, rest)| {
            let values: Vec<u64> = rest
                .split_whitespace()
                .filter_map(|value| value.parse().ok())
                .collect();
            Some((*values.first()?, *values.get(8)?))
        })
        .fold((0, 0), |(rx, tx), (r, t)| (rx + r, tx + t))
}

/// Read and written sectors of whole disks.
fn parse_diskstats(text: &str) -> (u64, u64) {
    text.lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if !is_whole_disk(fields.get(2)?) {
                return None;
            }
            Some((
                fields.get(5)?.parse::<u64>().ok()?,
                fields.get(9)?.parse::<u64>().ok()?,
            ))
        })
        .fold((0, 0), |(read, written), (r, w)| (read + r, written + w))
}

fn is_whole_disk(name: &str) -> bool {
    if ["loop", "ram", "zram", "dm-", "md", "sr"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
    {
        return false;
    }
    if name.starts_with("nvme") || name.starts_with("mmcblk") {
        // nvme0n1 and mmcblk0 are disks. Their partitions end in p<number>.
        return !name.rsplit_once('p').is_some_and(|(head, tail)| {
            !tail.is_empty()
                && tail.chars().all(|c| c.is_ascii_digit())
                && head.chars().last().is_some_and(|c| c.is_ascii_digit())
        });
    }
    !name.ends_with(|c: char| c.is_ascii_digit())
}

/// NVIDIA readings through the driver's NVML library, loaded at runtime.
mod nvml {
    use std::ffi::{CStr, c_char, c_int, c_uint, c_void};

    use crate::sensors::{Hardware, Kind, Sensor, Unit};

    type Device = *mut c_void;

    #[repr(C)]
    struct Utilization {
        gpu: c_uint,
        memory: c_uint,
    }

    #[repr(C)]
    struct Memory {
        total: u64,
        free: u64,
        used: u64,
    }

    /// Function pointers into `libnvidia-ml.so.1`. The library stays loaded
    /// for the life of the process.
    pub struct Nvml {
        count: unsafe extern "C" fn(*mut c_uint) -> c_int,
        handle: unsafe extern "C" fn(c_uint, *mut Device) -> c_int,
        name: unsafe extern "C" fn(Device, *mut c_char, c_uint) -> c_int,
        temperature: unsafe extern "C" fn(Device, c_int, *mut c_uint) -> c_int,
        utilization: unsafe extern "C" fn(Device, *mut Utilization) -> c_int,
        clock: unsafe extern "C" fn(Device, c_int, *mut c_uint) -> c_int,
        memory: unsafe extern "C" fn(Device, *mut Memory) -> c_int,
        power: unsafe extern "C" fn(Device, *mut c_uint) -> c_int,
        fan: unsafe extern "C" fn(Device, *mut c_uint) -> c_int,
    }

    const SUCCESS: c_int = 0;

    /// Turns a symbol address into a function pointer.
    ///
    /// SAFETY: `F` must be the function pointer type of the symbol.
    unsafe fn cast<F: Copy>(pointer: *mut c_void) -> F {
        assert_eq!(size_of::<F>(), size_of::<*mut c_void>());
        // SAFETY: the sizes match and the caller names the right type.
        unsafe { std::mem::transmute_copy(&pointer) }
    }

    impl Nvml {
        /// `None` when the NVIDIA driver is not installed.
        pub fn load() -> Option<Self> {
            // SAFETY: dlopen and dlsym get valid C strings. Each symbol is
            // cast to the signature that the NVML headers declare.
            unsafe {
                let library = libc::dlopen(c"libnvidia-ml.so.1".as_ptr(), libc::RTLD_NOW);
                if library.is_null() {
                    return None;
                }
                let symbol = |name: &CStr| {
                    let pointer = libc::dlsym(library, name.as_ptr());
                    (!pointer.is_null()).then_some(pointer)
                };
                let init: unsafe extern "C" fn() -> c_int = cast(symbol(c"nvmlInit_v2")?);
                if init() != SUCCESS {
                    log::info!("NVML did not start. NVIDIA readings are unavailable.");
                    return None;
                }
                Some(Self {
                    count: cast(symbol(c"nvmlDeviceGetCount_v2")?),
                    handle: cast(symbol(c"nvmlDeviceGetHandleByIndex_v2")?),
                    name: cast(symbol(c"nvmlDeviceGetName")?),
                    temperature: cast(symbol(c"nvmlDeviceGetTemperature")?),
                    utilization: cast(symbol(c"nvmlDeviceGetUtilizationRates")?),
                    clock: cast(symbol(c"nvmlDeviceGetClockInfo")?),
                    memory: cast(symbol(c"nvmlDeviceGetMemoryInfo")?),
                    power: cast(symbol(c"nvmlDeviceGetPowerUsage")?),
                    fan: cast(symbol(c"nvmlDeviceGetFanSpeed")?),
                })
            }
        }

        pub fn sensors(&self, sensors: &mut Vec<Sensor>) {
            let mut count = 0;
            // SAFETY: every call passes a valid out pointer and a device
            // handle that NVML returned for an index below the count.
            unsafe {
                if (self.count)(&mut count) != SUCCESS {
                    return;
                }
                for index in 0..count {
                    let mut device = std::ptr::null_mut();
                    if (self.handle)(index, &mut device) != SUCCESS {
                        continue;
                    }
                    let mut buffer = [0 as c_char; 96];
                    let hardware_name =
                        if (self.name)(device, buffer.as_mut_ptr(), buffer.len() as c_uint)
                            == SUCCESS
                        {
                            CStr::from_ptr(buffer.as_ptr())
                                .to_string_lossy()
                                .into_owned()
                        } else {
                            format!("NVIDIA GPU {index}")
                        };
                    let mut push =
                        |key: &str, name: &str, kind: Kind, unit: Unit, value: Option<f64>| {
                            if let Some(value) = value {
                                sensors.push(Sensor {
                                    id: format!("nvml:{index}/{key}"),
                                    name: name.into(),
                                    hardware_name: hardware_name.clone(),
                                    hardware: Hardware::Gpu,
                                    kind,
                                    unit,
                                    value: Some(value),
                                });
                            }
                        };
                    let read = |call: &dyn Fn(*mut c_uint) -> c_int| {
                        let mut value = 0;
                        (call(&mut value) == SUCCESS).then_some(f64::from(value))
                    };
                    push(
                        "temperature",
                        "GPU Core",
                        Kind::Temperature,
                        Unit::Celsius,
                        read(&|out| (self.temperature)(device, 0, out)),
                    );
                    let mut utilization = Utilization { gpu: 0, memory: 0 };
                    let load = ((self.utilization)(device, &mut utilization) == SUCCESS)
                        .then_some(f64::from(utilization.gpu));
                    push("load", "GPU Core", Kind::Load, Unit::Percent, load);
                    push(
                        "clock",
                        "GPU Core",
                        Kind::Clock,
                        Unit::Megahertz,
                        read(&|out| (self.clock)(device, 0, out)),
                    );
                    let mut memory = Memory {
                        total: 0,
                        free: 0,
                        used: 0,
                    };
                    let used = ((self.memory)(device, &mut memory) == SUCCESS)
                        .then(|| memory.used as f64 / super::MEGABYTE);
                    push(
                        "memory",
                        "GPU Memory Used",
                        Kind::Data,
                        Unit::Megabytes,
                        used,
                    );
                    push(
                        "power",
                        "GPU Power",
                        Kind::Power,
                        Unit::Watts,
                        read(&|out| (self.power)(device, out))
                            .map(|milliwatts| milliwatts / 1000.0),
                    );
                    push(
                        "fan",
                        "GPU Fan",
                        Kind::Fan,
                        Unit::Percent,
                        read(&|out| (self.fan)(device, out)),
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::sensors::{Backend, Hardware, Kind, Unit};

    /// A fake root folder, removed when dropped.
    struct Root(PathBuf);

    impl Root {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir()
                .join(format!("rustykanali-sensors-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn write(&self, relative: &str, contents: &str) {
            let path = self.0.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Root {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const STAT: &str =
        "cpu  100 0 50 400 20 0 0 0 0 0\ncpu0 50 0 25 200 10 0 0 0 0 0\nintr 1 2 3\n";
    const MEMINFO: &str =
        "MemTotal:       16000000 kB\nMemFree:         1000000 kB\nMemAvailable:    4000000 kB\n";
    const NET_DEV: &str = "Inter-|   Receive                                                |  Transmit\n face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n    lo: 5000 10 0 0 0 0 0 0 5000 10 0 0 0 0 0 0\n  eth0: 1000 10 0 0 0 0 0 0 300 5 0 0 0 0 0 0\n wlan0: 24 1 0 0 0 0 0 0 76 1 0 0 0 0 0 0\n";
    const DISKSTATS: &str = "   8       0 sda 100 0 2048 10 50 0 1024 5 0 0 0\n   8       1 sda1 90 0 2000 10 40 0 1000 5 0 0 0\n 259       0 nvme0n1 10 0 100 1 10 0 50 1 0 0 0\n   7       0 loop0 5 0 999 1 0 0 0 0 0 0 0\n";

    fn find<'a>(sensors: &'a [Sensor], id: &str) -> &'a Sensor {
        sensors
            .iter()
            .find(|sensor| sensor.id == id)
            .unwrap_or_else(|| panic!("no sensor {id}"))
    }

    #[test]
    fn proc_stat_total_and_idle() {
        assert_eq!(
            parse_proc_stat(STAT),
            Some(CpuTimes {
                total: 570,
                idle: 420
            })
        );
        assert_eq!(parse_proc_stat("intr 1 2\n"), None);
    }

    #[test]
    fn cpu_load_from_two_samples() {
        let before = CpuTimes {
            total: 400,
            idle: 100,
        };
        let after = CpuTimes {
            total: 600,
            idle: 150,
        };
        assert_eq!(cpu_load(before, after), Some(75.0));
        assert_eq!(cpu_load(after, after), None);
    }

    #[test]
    fn meminfo_used() {
        assert_eq!(parse_meminfo(MEMINFO), Some((16_000_000, 4_000_000)));
        assert_eq!(parse_meminfo("MemTotal: 1 kB\n"), None);
    }

    #[test]
    fn net_dev_skips_lo() {
        assert_eq!(parse_net_dev(NET_DEV), (1024, 376));
    }

    #[test]
    fn diskstats_whole_disks_only() {
        assert_eq!(parse_diskstats(DISKSTATS), (2148, 1074));
    }

    #[test]
    fn whole_disk_names() {
        for (name, whole) in [
            ("sda", true),
            ("sda1", false),
            ("nvme0n1", true),
            ("nvme0n1p1", false),
            ("mmcblk0", true),
            ("mmcblk0p1", false),
            ("vda", true),
            ("loop0", false),
            ("ram0", false),
            ("zram0", false),
            ("dm-0", false),
        ] {
            assert_eq!(is_whole_disk(name), whole, "{name}");
        }
    }

    #[test]
    fn hwmon_tree_reads_k10temp_tctl() {
        let root = Root::new("k10temp");
        root.write("sys/class/hwmon/hwmon0/name", "k10temp\n");
        root.write("sys/class/hwmon/hwmon0/temp1_input", "45250\n");
        root.write("sys/class/hwmon/hwmon0/temp1_label", "Tctl\n");
        let sensors = Native::with_root(root.path().into()).sensors().unwrap();
        let tctl = find(&sensors, "hwmon:k10temp/temp1");
        assert_eq!(tctl.name, "Tctl");
        assert_eq!(tctl.hardware, Hardware::Cpu);
        assert_eq!(tctl.hardware_name, "k10temp");
        assert_eq!(tctl.kind, Kind::Temperature);
        assert_eq!(tctl.unit, Unit::Celsius);
        assert_eq!(tctl.value, Some(45.25));
    }

    #[test]
    fn hwmon_fan_power_and_voltage() {
        let root = Root::new("nct");
        root.write("sys/class/hwmon/hwmon2/name", "nct6798\n");
        root.write("sys/class/hwmon/hwmon2/fan1_input", "1200\n");
        root.write("sys/class/hwmon/hwmon2/in0_input", "1100\n");
        root.write("sys/class/hwmon/hwmon3/name", "amdgpu\n");
        root.write("sys/class/hwmon/hwmon3/power1_average", "45000000\n");
        root.write("sys/class/hwmon/hwmon3/power1_input", "1\n");
        let sensors = Native::with_root(root.path().into()).sensors().unwrap();
        let fan = find(&sensors, "hwmon:nct6798/fan1");
        assert_eq!(
            (fan.hardware, fan.kind, fan.value),
            (Hardware::Motherboard, Kind::Fan, Some(1200.0))
        );
        assert_eq!(find(&sensors, "hwmon:nct6798/in0").value, Some(1.1));
        let power = find(&sensors, "hwmon:amdgpu/power1");
        assert_eq!(
            (power.hardware, power.unit, power.value),
            (Hardware::Gpu, Unit::Watts, Some(45.0))
        );
        assert_eq!(
            sensors
                .iter()
                .filter(|sensor| sensor.id == "hwmon:amdgpu/power1")
                .count(),
            1
        );
    }

    #[test]
    fn hwmon_without_label_uses_stem() {
        let root = Root::new("nolabel");
        root.write("sys/class/hwmon/hwmon1/name", "nvme\n");
        root.write("sys/class/hwmon/hwmon1/temp1_input", "38000\n");
        let sensors = Native::with_root(root.path().into()).sensors().unwrap();
        let temp = find(&sensors, "hwmon:nvme/temp1");
        assert_eq!(temp.name, "temp1");
        assert_eq!(temp.hardware, Hardware::Storage);
    }

    #[test]
    fn unreadable_file_is_skipped() {
        let root = Root::new("garbage");
        root.write("sys/class/hwmon/hwmon0/name", "coretemp\n");
        root.write("sys/class/hwmon/hwmon0/temp1_input", "50000\n");
        root.write("sys/class/hwmon/hwmon0/temp2_input", "garbage\n");
        let sensors = Native::with_root(root.path().into()).sensors().unwrap();
        assert!(
            sensors
                .iter()
                .any(|sensor| sensor.id == "hwmon:coretemp/temp1")
        );
        assert!(
            !sensors
                .iter()
                .any(|sensor| sensor.id == "hwmon:coretemp/temp2")
        );
    }

    #[test]
    fn thermal_zone_on_arm_board() {
        let root = Root::new("thermal");
        root.write("sys/class/thermal/thermal_zone0/type", "cpu_thermal\n");
        root.write("sys/class/thermal/thermal_zone0/temp", "51540\n");
        let sensors = Native::with_root(root.path().into()).sensors().unwrap();
        let zone = find(&sensors, "thermal:cpu_thermal");
        assert_eq!(
            (zone.hardware, zone.name.as_str()),
            (Hardware::Cpu, "cpu_thermal")
        );
        assert!((zone.value.unwrap() - 51.54).abs() < 1e-9);
    }

    #[test]
    fn cpu_clock_is_mean_of_cores() {
        let root = Root::new("cpufreq");
        root.write(
            "sys/devices/system/cpu/cpu0/cpufreq/scaling_cur_freq",
            "3000000\n",
        );
        root.write(
            "sys/devices/system/cpu/cpu1/cpufreq/scaling_cur_freq",
            "4000000\n",
        );
        let sensors = Native::with_root(root.path().into()).sensors().unwrap();
        let clock = find(&sensors, "proc:cpu/clock");
        assert_eq!(
            (clock.name.as_str(), clock.value),
            ("average", Some(3500.0))
        );
    }

    #[test]
    fn amdgpu_busy_and_vram() {
        let root = Root::new("drm");
        root.write("sys/class/drm/card1/device/gpu_busy_percent", "7\n");
        root.write(
            "sys/class/drm/card1/device/mem_info_vram_used",
            "1073741824\n",
        );
        root.write("sys/class/drm/card1-DP-1/status", "connected\n");
        let sensors = Native::with_root(root.path().into()).sensors().unwrap();
        let busy = find(&sensors, "drm:card1/busy");
        assert_eq!(
            (busy.hardware, busy.kind, busy.value),
            (Hardware::Gpu, Kind::Load, Some(7.0))
        );
        let vram = find(&sensors, "drm:card1/vram");
        assert_eq!(
            (vram.name.as_str(), vram.value),
            ("vram used", Some(1024.0))
        );
    }

    #[test]
    fn memory_from_meminfo() {
        let root = Root::new("memory");
        root.write("proc/meminfo", MEMINFO);
        let sensors = Native::with_root(root.path().into()).sensors().unwrap();
        assert_eq!(find(&sensors, "proc:memory/used").value, Some(11718.75));
        assert_eq!(find(&sensors, "proc:memory/load").value, Some(75.0));
    }

    #[test]
    fn first_read_rates_are_none() {
        let root = Root::new("rates");
        root.write("proc/stat", STAT);
        root.write("proc/net/dev", NET_DEV);
        root.write("proc/diskstats", DISKSTATS);
        let mut native = Native::with_root(root.path().into());
        let first = native.sensors().unwrap();
        for id in [
            "proc:cpu/total",
            "proc:network/download",
            "proc:network/upload",
            "proc:disk/read",
            "proc:disk/write",
        ] {
            assert_eq!(find(&first, id).value, None, "{id}");
        }
        root.write("proc/stat", "cpu  200 0 100 450 20 0 0 0 0 0\n");
        let second = native.sensors().unwrap();
        // Busy grew by 150 of 200 ticks.
        assert_eq!(find(&second, "proc:cpu/total").value, Some(75.0));
        assert_eq!(find(&second, "proc:network/download").value, Some(0.0));
        assert_eq!(find(&second, "proc:cpu/total").name, "total");
    }

    #[test]
    fn empty_root_lists_nothing_and_does_not_fail() {
        let root = Root::new("empty");
        assert!(
            Native::with_root(root.path().into())
                .sensors()
                .unwrap()
                .is_empty()
        );
    }
}
