//! Hardware readings for the live system info overlay.
//!
//! Each platform has a backend that lists raw sensors. Common metric ids
//! (see [`common`]) map onto those sensors, so layouts move between PCs.

pub mod common;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
pub mod windows;

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

pub use crate::error::Result;

/// Where LibreHardwareMonitor serves its sensors by default. Only Windows
/// reads sensors from it.
pub const DEFAULT_SOURCE: &str = "http://127.0.0.1:8085/data.json";
/// Longest sensor source address.
pub const MAX_SOURCE: usize = 512;

/// Checks a sensor source address before the host uses it.
pub fn check_source(source: &str) -> std::result::Result<(), String> {
    if source.len() > MAX_SOURCE {
        return Err("The sensor address is too long.".into());
    }
    #[cfg(windows)]
    windows::check_url(source)?;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Hardware {
    Cpu,
    Gpu,
    Memory,
    Motherboard,
    Storage,
    Network,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Temperature,
    Load,
    Clock,
    Power,
    Fan,
    Data,
    Throughput,
    Voltage,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Unit {
    Celsius,
    Percent,
    Megahertz,
    Watts,
    Rpm,
    Megabytes,
    MegabytesPerSecond,
    Volts,
    None,
}

impl Unit {
    pub fn suffix(self) -> &'static str {
        match self {
            Self::Celsius => "°C",
            Self::Percent => "%",
            Self::Megahertz => "MHz",
            Self::Watts => "W",
            Self::Rpm => "RPM",
            Self::Megabytes => "MB",
            Self::MegabytesPerSecond => "MB/s",
            Self::Volts => "V",
            Self::None => "",
        }
    }
}

/// One sensor as a backend reports it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Sensor {
    pub id: String,
    pub name: String,
    pub hardware_name: String,
    pub hardware: Hardware,
    pub kind: Kind,
    pub unit: Unit,
    pub value: Option<f64>,
}

/// A current value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reading {
    pub value: f64,
    pub unit: Unit,
}

/// A source of raw sensors.
pub trait Backend: Send {
    fn sensors(&mut self) -> Result<Vec<Sensor>>;
}

/// Reads raw sensors and common metrics.
pub struct Reader {
    backend: Box<dyn Backend>,
}

impl Reader {
    /// The reader for this platform. On Windows `source` is the address of
    /// the LibreHardwareMonitor web server. Linux reads the kernel directly
    /// and ignores it.
    pub fn new(source: &str) -> Self {
        #[cfg(target_os = "linux")]
        let backend: Box<dyn Backend> = {
            let _ = source;
            Box::new(linux::Native::new())
        };
        #[cfg(windows)]
        let backend: Box<dyn Backend> = Box::new(windows::Lhm::new(source));
        Self::with_backend(backend)
    }

    pub fn with_backend(backend: Box<dyn Backend>) -> Self {
        Self { backend }
    }

    /// Every raw sensor, then one entry per common metric that resolves.
    pub fn list(&mut self) -> Result<Vec<Sensor>> {
        let mut sensors = self.backend.sensors()?;
        let resolved: Vec<_> = common::METRICS
            .iter()
            .filter_map(|(id, label)| {
                let reading = common::resolve(id, &sensors)?;
                Some(Sensor {
                    id: (*id).into(),
                    name: (*label).into(),
                    hardware_name: "Common".into(),
                    hardware: common::hardware(id),
                    kind: common::kind(id),
                    unit: reading.unit,
                    value: Some(reading.value),
                })
            })
            .collect();
        sensors.extend(resolved);
        Ok(sensors)
    }

    /// Current values of `metrics`, raw or common. A missing sensor or a
    /// backend failure leaves its key out. Never fails.
    pub fn read(&mut self, metrics: &[String]) -> HashMap<String, Reading> {
        let sensors = match self.backend.sensors() {
            Ok(sensors) => sensors,
            Err(error) => {
                log::debug!("Could not read the sensors. {error}");
                return HashMap::new();
            }
        };
        metrics
            .iter()
            .filter_map(|metric| {
                let reading = if common::is_common(metric) {
                    common::resolve(metric, &sensors)
                } else {
                    sensors
                        .iter()
                        .find(|sensor| sensor.id == *metric)
                        .and_then(|sensor| {
                            sensor.value.map(|value| Reading {
                                value,
                                unit: sensor.unit,
                            })
                        })
                };
                Some((metric.clone(), reading?))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::common::tests::windows_fixture;
    use super::*;

    struct Fixed(Result<Vec<Sensor>>);

    impl Backend for Fixed {
        fn sensors(&mut self) -> Result<Vec<Sensor>> {
            self.0.clone()
        }
    }

    #[test]
    fn reader_read_returns_raw_and_common() {
        let mut reader = Reader::with_backend(Box::new(Fixed(Ok(windows_fixture()))));
        let wanted = ["cpu.load", "/amdcpu/0/load/1", "nope"].map(String::from);
        let readings = reader.read(&wanted);
        assert_eq!(readings.len(), 2);
        assert_eq!(readings["cpu.load"].value, 12.5);
        assert_eq!(readings["/amdcpu/0/load/1"].value, 40.0);
        assert_eq!(readings["cpu.load"].unit, Unit::Percent);
    }

    #[test]
    fn reader_skips_raw_sensor_without_value() {
        let mut reader = Reader::with_backend(Box::new(Fixed(Ok(windows_fixture()))));
        let readings = reader.read(&["/gpu-nvidia/0/fan/1".into()]);
        assert!(readings.is_empty());
    }

    #[test]
    fn reader_survives_backend_error() {
        let mut reader = Reader::with_backend(Box::new(Fixed(Err("broken".into()))));
        assert!(reader.read(&["cpu.load".into()]).is_empty());
        assert!(reader.list().is_err());
    }

    #[test]
    fn list_adds_resolved_common_metrics() {
        let mut reader = Reader::with_backend(Box::new(Fixed(Ok(windows_fixture()))));
        let list = reader.list().unwrap();
        let raw = windows_fixture().len();
        let common: Vec<_> = list.iter().skip(raw).collect();
        assert!(common.iter().all(|sensor| common::is_common(&sensor.id)));
        let temperature = list
            .iter()
            .find(|sensor| sensor.id == "cpu.temperature")
            .unwrap();
        assert_eq!(temperature.value, Some(61.5));
        assert_eq!(temperature.name, "CPU temperature");
        // No common entry for a metric that resolves to nothing.
        let empty = Reader::with_backend(Box::new(Fixed(Ok(Vec::new())))).list();
        assert!(empty.unwrap().is_empty());
    }

    #[test]
    fn unit_suffixes() {
        assert_eq!(Unit::Celsius.suffix(), "°C");
        assert_eq!(Unit::Percent.suffix(), "%");
        assert_eq!(Unit::Megahertz.suffix(), "MHz");
        assert_eq!(Unit::Watts.suffix(), "W");
        assert_eq!(Unit::Rpm.suffix(), "RPM");
        assert_eq!(Unit::Megabytes.suffix(), "MB");
        assert_eq!(Unit::MegabytesPerSecond.suffix(), "MB/s");
        assert_eq!(Unit::Volts.suffix(), "V");
        assert_eq!(Unit::None.suffix(), "");
    }

    #[test]
    fn sensor_round_trips_as_json() {
        let sensor = windows_fixture().remove(0);
        let json = serde_json::to_string(&sensor).unwrap();
        assert_eq!(serde_json::from_str::<Sensor>(&json).unwrap(), sensor);
    }
}
