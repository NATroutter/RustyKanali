//! Windows sensors from the LibreHardwareMonitor web server.
//!
//! The user installs and runs LibreHardwareMonitor and turns on its remote
//! web server (Options, Remote Web Server). RustyKanali reads `data.json`
//! from it on this PC only.

use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

use serde_json::Value;

use super::{Backend, Hardware, Kind, Result, Sensor, Unit};
use crate::error::Error;

#[cfg(test)]
use super::DEFAULT_SOURCE as DEFAULT_URL;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(1);
const READ_TIMEOUT: Duration = Duration::from_secs(5);
/// Largest response accepted. A PC with many drives and adapters sends a
/// few hundred KiB.
const MAX_RESPONSE: u64 = 16 * 1024 * 1024;

/// Reads sensors from the LibreHardwareMonitor web server at one URL.
pub struct Lhm {
    url: String,
    address: std::result::Result<Address, String>,
}

impl Lhm {
    pub fn new(url: &str) -> Self {
        Self {
            url: url.to_owned(),
            address: Address::parse(url),
        }
    }

    fn fetch(&self, address: &Address) -> Result<Vec<u8>> {
        let unreachable = || {
            Error::from(format!(
                "LibreHardwareMonitor is not reachable at {}. Start it and turn on Options, \
                 Remote Web Server, Run.",
                self.url
            ))
        };
        let targets: Vec<SocketAddr> = (address.host.as_str(), address.port)
            .to_socket_addrs()
            .map_err(|_| unreachable())?
            .filter(|target| target.ip().is_loopback())
            .collect();
        let mut stream = targets
            .iter()
            .find_map(|target| TcpStream::connect_timeout(target, CONNECT_TIMEOUT).ok())
            .ok_or_else(unreachable)?;
        stream.set_read_timeout(Some(READ_TIMEOUT))?;
        stream.set_write_timeout(Some(READ_TIMEOUT))?;
        let host = if address.host.contains(':') {
            format!("[{}]", address.host)
        } else {
            address.host.clone()
        };
        write!(
            stream,
            "GET {} HTTP/1.1\r\nHost: {host}:{}\r\nAccept: application/json\r\n\
             Connection: close\r\n\r\n",
            address.path, address.port
        )?;
        let mut response = Vec::new();
        stream
            .take(MAX_RESPONSE + 1)
            .read_to_end(&mut response)
            .map_err(|error| {
                Error::from(format!(
                    "LibreHardwareMonitor did not answer in time. {error}"
                ))
            })?;
        if response.len() as u64 > MAX_RESPONSE {
            return Err("The LibreHardwareMonitor sensor list is too large.".into());
        }
        Ok(http_body(&response)?)
    }
}

impl Backend for Lhm {
    fn sensors(&mut self) -> Result<Vec<Sensor>> {
        let address = self.address.clone()?;
        parse_tree(&self.fetch(&address)?)
    }
}

/// Checks that `url` is a web server address on this PC.
pub fn check_url(url: &str) -> std::result::Result<(), String> {
    Address::parse(url).map(drop)
}

/// A web server address on this PC.
#[derive(Clone, Debug)]
struct Address {
    host: String,
    port: u16,
    path: String,
}

impl Address {
    /// Accepts `http://host[:port][/path]` where the host is this PC.
    fn parse(url: &str) -> std::result::Result<Self, String> {
        let invalid = || format!("{url:?} is not a LibreHardwareMonitor web address on this PC.");
        let rest = url.trim().strip_prefix("http://").ok_or_else(invalid)?;
        let (authority, path) = match rest.find('/') {
            Some(slash) => rest.split_at(slash),
            None => (rest, "/"),
        };
        let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
            let (host, after) = bracketed.split_once(']').ok_or_else(invalid)?;
            (host, after.strip_prefix(':'))
        } else {
            match authority.rsplit_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (authority, None),
            }
        };
        let port = match port {
            Some(port) => port.parse::<u16>().map_err(|_| invalid())?,
            None => 80,
        };
        let local = host.eq_ignore_ascii_case("localhost")
            || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
        if !local || port == 0 || path.contains(char::is_whitespace) {
            return Err(invalid());
        }
        Ok(Self {
            host: host.to_owned(),
            port,
            path: path.to_owned(),
        })
    }
}

/// The body of a complete HTTP response, or why it failed.
fn http_body(response: &[u8]) -> std::result::Result<Vec<u8>, String> {
    let invalid = || "LibreHardwareMonitor sent an invalid answer.".to_owned();
    let split = response
        .windows(4)
        .position(|bytes| bytes == b"\r\n\r\n")
        .ok_or_else(invalid)?;
    let head = std::str::from_utf8(&response[..split]).map_err(|_| invalid())?;
    let body = &response[split + 4..];
    let mut lines = head.split("\r\n");
    let status: u16 = lines
        .next()
        .filter(|line| line.starts_with("HTTP/1."))
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .ok_or_else(invalid)?;
    match status {
        200 => {}
        401 | 403 => {
            return Err(
                "LibreHardwareMonitor asks for a password. Turn off the web server \
                        authentication in LibreHardwareMonitor."
                    .into(),
            );
        }
        _ => return Err(format!("LibreHardwareMonitor answered with HTTP {status}.")),
    }
    let mut chunked = false;
    let mut length = None;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if name.eq_ignore_ascii_case("transfer-encoding") {
            chunked = value.eq_ignore_ascii_case("chunked");
        } else if name.eq_ignore_ascii_case("content-length") {
            length = value.parse::<usize>().ok();
        }
    }
    if chunked {
        return dechunk(body).ok_or_else(invalid);
    }
    match length {
        Some(length) => body.get(..length).map(<[u8]>::to_vec).ok_or_else(invalid),
        None => Ok(body.to_vec()),
    }
}

fn dechunk(mut input: &[u8]) -> Option<Vec<u8>> {
    let mut body = Vec::new();
    loop {
        let line_end = input.windows(2).position(|bytes| bytes == b"\r\n")?;
        let size_text = std::str::from_utf8(&input[..line_end]).ok()?;
        let size_text = size_text.split(';').next()?.trim();
        let size = usize::from_str_radix(size_text, 16).ok()?;
        input = &input[line_end + 2..];
        if size == 0 {
            return Some(body);
        }
        body.extend_from_slice(input.get(..size)?);
        input = input.get(size + 2..)?;
    }
}

/// Every sensor of a LibreHardwareMonitor `data.json` tree.
fn parse_tree(json: &[u8]) -> Result<Vec<Sensor>> {
    let root: Value = serde_json::from_slice(json).map_err(|error| {
        Error::from(format!(
            "LibreHardwareMonitor sent an invalid sensor list. {error}"
        ))
    })?;
    let mut sensors = Vec::new();
    collect(&root, None, &mut sensors);
    Ok(sensors)
}

/// Walks the tree. `owner` is the nearest hardware: its id and name.
fn collect<'a>(node: &'a Value, owner: Option<(&'a str, &'a str)>, sensors: &mut Vec<Sensor>) {
    let text = |key: &str| node.get(key).and_then(Value::as_str);
    let name = text("Text").unwrap_or_default().trim();
    let owner = match text("HardwareId") {
        Some(id) => Some((id, name)),
        None => owner,
    };
    if let (Some(id), Some(kind)) = (text("SensorId"), text("Type")) {
        let raw = text("RawValue")
            .or_else(|| text("Value"))
            .unwrap_or_default();
        let parsed = reading(raw);
        let (hardware_id, hardware_name) = owner.unwrap_or_default();
        sensors.push(Sensor {
            id: id.to_owned(),
            name: name.to_owned(),
            hardware_name: hardware_name.to_owned(),
            hardware: hardware(hardware_id),
            kind: kind_of(kind),
            unit: parsed.map_or(Unit::None, |(_, unit)| unit),
            value: parsed.map(|(value, _)| value),
        });
    }
    if let Some(children) = node.get("Children").and_then(Value::as_array) {
        for child in children {
            collect(child, owner, sensors);
        }
    }
}

fn hardware(id: &str) -> Hardware {
    let first = id
        .trim_start_matches('/')
        .split('/')
        .next()
        .unwrap_or_default();
    match first {
        "amdcpu" | "intelcpu" | "cpu" => Hardware::Cpu,
        "gpu-nvidia" | "gpu-amd" | "gpu-intel" => Hardware::Gpu,
        // "/vram" is virtual memory and "/memory/dimm" a memory module.
        "ram" => Hardware::Memory,
        "motherboard" | "lpc" | "ec" => Hardware::Motherboard,
        "nvme" | "ssd" | "hdd" | "storage" => Hardware::Storage,
        "nic" => Hardware::Network,
        _ => Hardware::Other,
    }
}

fn kind_of(name: &str) -> Kind {
    match name {
        "Temperature" => Kind::Temperature,
        "Load" => Kind::Load,
        "Clock" => Kind::Clock,
        "Power" => Kind::Power,
        "Fan" => Kind::Fan,
        "Data" | "SmallData" => Kind::Data,
        "Throughput" => Kind::Throughput,
        "Voltage" => Kind::Voltage,
        _ => Kind::Other,
    }
}

/// The value and unit of a formatted reading such as "58,4 °C". Values are
/// converted to the units of [`Unit`]. `None` when there is no number.
fn reading(text: &str) -> Option<(f64, Unit)> {
    let text = text.trim();
    let end = text
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, '-' | ',' | '.')))
        .unwrap_or(text.len());
    let number: String = text[..end].replace(',', ".");
    let value: f64 = number.parse().ok()?;
    let suffix = text[end..].trim();
    let (unit, value) = match suffix {
        "°C" => (Unit::Celsius, value),
        "°F" => (Unit::Celsius, (value - 32.0) * 5.0 / 9.0),
        "%" => (Unit::Percent, value),
        "MHz" => (Unit::Megahertz, value),
        "W" => (Unit::Watts, value),
        "RPM" => (Unit::Rpm, value),
        "V" => (Unit::Volts, value),
        "KB" => (Unit::Megabytes, value / 1024.0),
        "MB" => (Unit::Megabytes, value),
        "GB" => (Unit::Megabytes, value * 1024.0),
        "TB" => (Unit::Megabytes, value * 1024.0 * 1024.0),
        "B/s" => (Unit::MegabytesPerSecond, value / 1_048_576.0),
        "KB/s" => (Unit::MegabytesPerSecond, value / 1024.0),
        "MB/s" => (Unit::MegabytesPerSecond, value),
        "GB/s" => (Unit::MegabytesPerSecond, value * 1024.0),
        _ => (Unit::None, value),
    };
    Some((value, unit))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sensors::{Hardware, Kind, Unit};

    /// Shaped like LibreHardwareMonitor 0.9 data.json, with a Finnish
    /// number format.
    const TREE: &str = r#"{"id":0,"Text":"Sensor","Children":[
      {"id":1,"Text":"DESKTOP","Children":[
        {"id":2,"Text":"Gigabyte X870E","HardwareId":"/motherboard","Children":[
          {"id":3,"Text":"ITE IT8696E","HardwareId":"/lpc/it8696e/0","Children":[
            {"id":4,"Text":"Voltages","Children":[
              {"id":5,"Text":"Vcore","SensorId":"/lpc/it8696e/0/voltage/0","Type":"Voltage","Value":"1,272 V","RawValue":"1,272 V","Children":[]}]},
            {"id":6,"Text":"Fans","Children":[
              {"id":7,"Text":"CPU Fan","SensorId":"/lpc/it8696e/0/fan/0","Type":"Fan","Value":"1383 RPM","RawValue":"1383 RPM","Children":[]}]}]}]},
        {"id":8,"Text":"AMD Ryzen 9 9900X3D","HardwareId":"/amdcpu/0","Children":[
          {"id":9,"Text":"Temperatures","Children":[
            {"id":10,"Text":"Core (Tctl/Tdie)","SensorId":"/amdcpu/0/temperature/2","Type":"Temperature","Value":"58,4 °C","RawValue":"58,4 °C","Children":[]}]}]},
        {"id":11,"Text":"Virtual Memory","HardwareId":"/vram","Children":[
          {"id":12,"Text":"Data","Children":[
            {"id":13,"Text":"Memory Used","SensorId":"/vram/data/2","Type":"Data","Value":"34,5 GB","RawValue":"34,5 GB","Children":[]}]}]},
        {"id":14,"Text":"Total Memory","HardwareId":"/ram","Children":[
          {"id":15,"Text":"Data","Children":[
            {"id":16,"Text":"Memory Used","SensorId":"/ram/data/0","Type":"Data","Value":"18,0 GB","RawValue":"18,0 GB","Children":[]}]}]},
        {"id":17,"Text":"NVIDIA GeForce RTX 4080 SUPER","HardwareId":"/gpu-nvidia/0","Children":[
          {"id":18,"Text":"Data","Children":[
            {"id":19,"Text":"GPU Memory Total","SensorId":"/gpu-nvidia/0/smalldata/0","Type":"SmallData","Value":"16376,0 MB","RawValue":"16376,0 MB","Children":[]},
            {"id":20,"Text":"GPU Fan","SensorId":"/gpu-nvidia/0/fan/1","Type":"Fan","Value":"-","RawValue":"-","Children":[]}]}]},
        {"id":21,"Text":"Ethernet","HardwareId":"/nic/%7B4FF9%7D","Children":[
          {"id":22,"Text":"Throughput","Children":[
            {"id":23,"Text":"Download Speed","SensorId":"/nic/%7B4FF9%7D/throughput/8","Type":"Throughput","Value":"2,0 MB/s","RawValue":"2097152,0 B/s","Children":[]}]}]},
        {"id":24,"Text":"WD_BLACK SN850X","HardwareId":"/nvme/3","Children":[
          {"id":25,"Text":"Levels","Children":[
            {"id":26,"Text":"Available Spare","SensorId":"/nvme/3/level/0","Type":"Level","Value":"100,0 %","RawValue":"100,0 %","Children":[]}]}]}
      ]}]}"#;

    fn find<'a>(sensors: &'a [Sensor], id: &str) -> &'a Sensor {
        sensors.iter().find(|sensor| sensor.id == id).unwrap()
    }

    #[test]
    fn parses_every_sensor_of_the_tree() {
        let sensors = parse_tree(TREE.as_bytes()).unwrap();
        assert_eq!(sensors.len(), 9);
        let vcore = find(&sensors, "/lpc/it8696e/0/voltage/0");
        assert_eq!(vcore.name, "Vcore");
        assert_eq!(vcore.hardware_name, "ITE IT8696E");
        assert_eq!(vcore.hardware, Hardware::Motherboard);
        assert_eq!((vcore.kind, vcore.unit), (Kind::Voltage, Unit::Volts));
        assert_eq!(vcore.value, Some(1.272));
    }

    #[test]
    fn parses_cpu_temperature_with_decimal_comma() {
        let sensors = parse_tree(TREE.as_bytes()).unwrap();
        let tctl = find(&sensors, "/amdcpu/0/temperature/2");
        assert_eq!(tctl.hardware, Hardware::Cpu);
        assert_eq!(tctl.hardware_name, "AMD Ryzen 9 9900X3D");
        assert_eq!((tctl.kind, tctl.unit), (Kind::Temperature, Unit::Celsius));
        assert_eq!(tctl.value, Some(58.4));
    }

    #[test]
    fn data_gigabytes_become_megabytes() {
        let sensors = parse_tree(TREE.as_bytes()).unwrap();
        let used = find(&sensors, "/ram/data/0");
        assert_eq!((used.kind, used.unit), (Kind::Data, Unit::Megabytes));
        assert_eq!(used.value, Some(18432.0));
        let total = find(&sensors, "/gpu-nvidia/0/smalldata/0");
        assert_eq!(
            (total.hardware, total.unit),
            (Hardware::Gpu, Unit::Megabytes)
        );
        assert_eq!(total.value, Some(16376.0));
    }

    #[test]
    fn throughput_bytes_become_megabytes_per_second() {
        let sensors = parse_tree(TREE.as_bytes()).unwrap();
        let download = find(&sensors, "/nic/%7B4FF9%7D/throughput/8");
        assert_eq!(download.hardware, Hardware::Network);
        assert_eq!(download.unit, Unit::MegabytesPerSecond);
        assert_eq!(download.value, Some(2.0));
    }

    #[test]
    fn missing_value_is_none() {
        let sensors = parse_tree(TREE.as_bytes()).unwrap();
        assert_eq!(find(&sensors, "/gpu-nvidia/0/fan/1").value, None);
    }

    #[test]
    fn virtual_memory_is_not_memory() {
        // Otherwise "memory.used" shows the page file.
        let sensors = parse_tree(TREE.as_bytes()).unwrap();
        assert_eq!(find(&sensors, "/vram/data/2").hardware, Hardware::Other);
        let mut reader = crate::sensors::Reader::with_backend(Box::new(Fixed(sensors)));
        let readings = reader.read(&["memory.used".into()]);
        assert_eq!(readings["memory.used"].value, 18432.0);
    }

    #[test]
    fn other_types_keep_their_percent_unit() {
        let sensors = parse_tree(TREE.as_bytes()).unwrap();
        let spare = find(&sensors, "/nvme/3/level/0");
        assert_eq!(spare.hardware, Hardware::Storage);
        assert_eq!((spare.kind, spare.unit), (Kind::Other, Unit::Percent));
    }

    #[test]
    fn readings_convert_units() {
        assert_eq!(reading("212,0 °F"), Some((100.0, Unit::Celsius)));
        assert_eq!(reading("45.5 °C"), Some((45.5, Unit::Celsius)));
        assert_eq!(reading("-3,5 °C"), Some((-3.5, Unit::Celsius)));
        assert_eq!(
            reading("1,5 KB/s"),
            Some((1.5 / 1024.0, Unit::MegabytesPerSecond))
        );
        assert_eq!(reading("7 ns"), Some((7.0, Unit::None)));
        assert_eq!(reading(""), None);
        assert_eq!(reading("n/a"), None);
    }

    #[test]
    fn rejects_bad_json() {
        assert!(parse_tree(b"{").is_err());
    }

    #[test]
    fn accepts_only_local_http_urls() {
        let address = Address::parse("http://127.0.0.1:8785/data.json").unwrap();
        assert_eq!((address.host.as_str(), address.port), ("127.0.0.1", 8785));
        assert_eq!(address.path, "/data.json");
        let default = Address::parse(DEFAULT_URL).unwrap();
        assert_eq!(default.port, 8085);
        assert_eq!(
            Address::parse("http://localhost/data.json").unwrap().port,
            80
        );
        assert_eq!(
            Address::parse("http://[::1]:9000/data.json").unwrap().host,
            "::1"
        );
        for bad in [
            "https://127.0.0.1:8085/data.json",
            "http://192.168.1.5:8085/data.json",
            "http://example.com/data.json",
            "http://127.0.0.1:99999/data.json",
            "ftp://127.0.0.1/data.json",
            "",
        ] {
            assert!(Address::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn reads_http_bodies() {
        let plain =
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n[]";
        assert_eq!(http_body(plain).unwrap(), b"[]");
        let chunked =
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n[1\r\n1\r\n]\r\n0\r\n\r\n";
        assert_eq!(http_body(chunked).unwrap(), b"[1]");
        let closed = b"HTTP/1.0 200 OK\r\n\r\n{}";
        assert_eq!(http_body(closed).unwrap(), b"{}");
    }

    #[test]
    fn http_errors_explain_what_to_do() {
        let locked = http_body(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n");
        assert!(locked.unwrap_err().contains("password"));
        let missing = http_body(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
        assert!(missing.unwrap_err().contains("404"));
        assert!(http_body(b"garbage").is_err());
    }

    #[test]
    fn unreachable_server_names_the_program() {
        // Port 9 (discard) has no listener on a normal PC.
        let error = Lhm::new("http://127.0.0.1:9/data.json")
            .sensors()
            .unwrap_err()
            .to_string();
        assert!(error.contains("LibreHardwareMonitor"), "{error}");
        let error = Lhm::new("http://192.168.1.5/data.json")
            .sensors()
            .unwrap_err()
            .to_string();
        assert!(error.contains("this PC"), "{error}");
    }

    /// Run with `cargo test running_server -- --ignored --nocapture` while
    /// LibreHardwareMonitor serves data.json. Set RUSTYKANALI_LHM to use
    /// another address.
    #[test]
    #[ignore = "needs LibreHardwareMonitor with its web server running"]
    fn reads_the_running_server() {
        let url = std::env::var("RUSTYKANALI_LHM").unwrap_or_else(|_| DEFAULT_URL.into());
        let mut reader = crate::sensors::Reader::new(&url);
        let sensors = reader.list().unwrap();
        assert!(!sensors.is_empty());
        let metrics: Vec<String> = crate::sensors::common::METRICS
            .iter()
            .map(|(id, _)| (*id).to_owned())
            .collect();
        let values = reader.read(&metrics);
        println!("{} sensors at {url}", sensors.len());
        for metric in &metrics {
            println!("{metric}: {:?}", values.get(metric));
        }
    }

    struct Fixed(Vec<Sensor>);

    impl crate::sensors::Backend for Fixed {
        fn sensors(&mut self) -> Result<Vec<Sensor>> {
            Ok(self.0.clone())
        }
    }
}
