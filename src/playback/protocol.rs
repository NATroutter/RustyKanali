pub const MAX_PAYLOAD: usize = 1024 * 1024;

/// TRYX command numbers. A reply uses the request number plus 400.
pub mod command {
    pub const PING: u64 = 10;
    pub const DEVICE_INFO: u64 = 100;
    pub const SYSTEM_INFO: u64 = 102;
    pub const FILE_LIST: u64 = 103;
    pub const READ_CONFIG: u64 = 104;
    pub const WRITE_CONFIG: u64 = 200;
    /// Applies the stored configuration. Its optional acknowledgement uses
    /// the WRITE_CONFIG reply number.
    pub const ACTIVATE: u64 = 201;
    /// Sets the firmware's text overlay. It shares its number with
    /// [`ACTIVATE`]: an empty body clears the overlay.
    pub const OVERLAY_LAYOUT: u64 = 201;
    /// Changes the texts of overlay labels. Sent without a header.
    pub const METRIC_BATCH: u64 = 300;
    pub const TRANSFER_BEGIN: u64 = 400;
    pub const TRANSFER_DATA: u64 = 401;
    pub const TRANSFER_END: u64 = 402;

    pub const fn reply(command: u64) -> u64 {
        command + 400
    }
}

#[derive(Clone, Copy)]
pub enum Query {
    DeviceInfo,
    FileList,
}

impl Query {
    pub fn name(self) -> &'static str {
        match self {
            Self::DeviceInfo => "DeviceInfo",
            Self::FileList => "FileList",
        }
    }

    pub fn request(self, track: u64) -> Vec<u8> {
        match self {
            Self::DeviceInfo => request(1, track, command::DEVICE_INFO, b"\x0a\x02NA"),
            Self::FileList => request(1, track, command::FILE_LIST, &[]),
        }
    }

    pub fn response(self, payload: &[u8], track: u64) -> Result<Option<Vec<String>>, String> {
        let expected = match self {
            Self::DeviceInfo => command::reply(command::DEVICE_INFO),
            Self::FileList => command::reply(command::FILE_LIST),
        };
        response_body(payload, track, expected, false)?
            .map(|body| match self {
                Self::DeviceInfo => DeviceInfo::read(body).map(|info| info.lines()),
                Self::FileList => file_list(body),
            })
            .transpose()
    }
}

pub fn request(version: u64, track: u64, command: u64, body: &[u8]) -> Vec<u8> {
    let mut header = Vec::new();
    if version != 0 {
        put_integer(&mut header, 1, version);
    }
    if track != 0 {
        put_integer(&mut header, 2, track);
    }
    let mut payload = Vec::new();
    put_message(&mut payload, 1, &header);
    put_message(&mut payload, command, body);
    let mut frame = b"TRYX".to_vec();
    frame.extend((payload.len() as u32).to_le_bytes());
    frame.extend(payload);
    frame
}

pub fn response_body(
    payload: &[u8],
    track: u64,
    expected: u64,
    transfer: bool,
) -> Result<Option<&[u8]>, String> {
    let mut header = None;
    let mut error = None;
    let mut body = None;
    fields(payload, |number, value| {
        match number {
            1 => once(&mut header, value.bytes()?)?,
            2 => once(&mut error, value.bytes()?)?,
            n if n == expected => once(&mut body, value.bytes()?)?,
            _ => {}
        }
        Ok(())
    })?;
    let Some(header) = header else {
        return Ok(None);
    };
    let mut version = None;
    let mut response_track = None;
    fields(header, |number, value| {
        match number {
            1 => once(&mut version, value.integer()?)?,
            2 => once(&mut response_track, value.integer()?)?,
            _ => {}
        }
        Ok(())
    })?;
    if response_track != Some(track) {
        return Ok(None);
    }
    if version != Some(1) && !(transfer && version.unwrap_or(0) == 0) {
        return Err(format!("unexpected response wire version {version:?}"));
    }
    if let Some(error) = error {
        let mut code = 0;
        let mut reason = "";
        fields(error, |number, value| {
            match number {
                1 => code = value.integer()?,
                2 => reason = value.string()?,
                _ => {}
            }
            Ok(())
        })?;
        if code != 0 {
            return Err(format!(
                "device rejected the query (code {code}, {reason:?})"
            ));
        }
    }
    body.map(Some)
        .ok_or_else(|| "matching transaction lacked the expected response body".into())
}

pub fn put_integer(out: &mut Vec<u8>, number: u64, value: u64) {
    put_varint(out, number << 3);
    put_varint(out, value);
}

/// The error code of an overlay layout reply when a label names a font that
/// the display lacks. The firmware skips that label and draws the rest.
pub const MISSING_FONT: u64 = 1;

/// Whether a frame that arrives during keepalive reports success. A late
/// overlay reply with a missing font warning counts as success.
pub fn check_periodic_response(payload: &[u8]) -> Result<bool, String> {
    let mut code = 0;
    let mut overlay_ack = false;
    fields(payload, |number, value| {
        if number == 2 {
            fields(value.bytes()?, |field, value| {
                if field == 1 {
                    code = code.max(value.integer()?);
                }
                Ok(())
            })?;
        } else if number == command::reply(command::WRITE_CONFIG) {
            overlay_ack = true;
        }
        Ok(())
    })?;
    Ok(code == 0 || (code == MISSING_FONT && overlay_ack))
}

#[derive(Default, Debug)]
pub struct DeviceInfo {
    fields: [Option<String>; 5],
}

impl DeviceInfo {
    pub fn from_product(product: &str) -> Self {
        let mut info = Self::default();
        info.fields[3] = Some(product.to_owned());
        info
    }

    pub fn read(body: &[u8]) -> Result<Self, String> {
        let mut info = [const { None }; 5];
        fields(body, |number, value| {
            if let 1..=5 = number {
                once(&mut info[number as usize - 1], value.string()?.to_owned())?;
            }
            Ok(())
        })?;
        if info.iter().flatten().all(String::is_empty) {
            return Err("DeviceInfo contained no product or version information".into());
        }
        Ok(Self { fields: info })
    }

    pub fn lines(&self) -> Vec<String> {
        ["OS", "OS version", "Firmware", "Product", "Device app"]
            .into_iter()
            .zip(&self.fields)
            .filter_map(|(label, value)| {
                let value = value.as_deref().filter(|value| !value.is_empty())?;
                Some(format!("{label}: {value:?}"))
            })
            .collect()
    }

    pub fn product(&self) -> &str {
        self.fields[3].as_deref().unwrap_or_default()
    }

    pub fn firmware(&self) -> &str {
        self.fields[2].as_deref().unwrap_or_default()
    }

    pub fn app(&self) -> &str {
        self.fields[4].as_deref().unwrap_or_default()
    }
}

pub struct MediaEntry<'a> {
    pub preset: bool,
    pub path: &'a str,
    pub extension: &'a str,
    pub size: u32,
    pub read_only: bool,
}

pub fn catalog(body: &[u8]) -> Result<Vec<MediaEntry<'_>>, String> {
    let mut entries = Vec::new();
    fields(body, |number, value| {
        if number != 1 && number != 2 {
            return Ok(());
        }
        let mut entry = MediaEntry {
            preset: number == 2,
            path: "",
            extension: "",
            size: 0,
            read_only: false,
        };
        fields(value.bytes()?, |number, value| {
            match number {
                1 => entry.path = value.string()?,
                2 => entry.extension = value.string()?,
                3 => {
                    entry.size = u32::try_from(value.integer()?).map_err(|_| "invalid file size")?
                }
                4 => entry.read_only = value.integer()? != 0,
                _ => {}
            }
            Ok(())
        })?;
        if entry.path.is_empty() {
            return Err("FileList entry lacks a path".into());
        }
        entries.push(entry);
        Ok(())
    })?;
    Ok(entries)
}

fn file_list(body: &[u8]) -> Result<Vec<String>, String> {
    let entries = catalog(body)?;
    let mut lines = vec![format!("{} file(s)", entries.len())];
    lines.extend(entries.into_iter().map(|entry| {
        let source = if entry.preset { "preset" } else { "media" };
        format!(
            "{source} {:?}, extension {:?}, {} bytes, read-only={}",
            entry.path, entry.extension, entry.size, entry.read_only
        )
    }));
    Ok(lines)
}

fn once<T>(slot: &mut Option<T>, value: T) -> Result<(), String> {
    if slot.replace(value).is_some() {
        return Err("duplicate response field".into());
    }
    Ok(())
}

fn put_varint(out: &mut Vec<u8>, mut number: u64) {
    while number >= 128 {
        out.push((number as u8 & 127) | 128);
        number >>= 7;
    }
    out.push(number as u8);
}

pub fn put_message(out: &mut Vec<u8>, number: u64, message: &[u8]) {
    put_varint(out, number << 3 | 2);
    put_varint(out, message.len() as u64);
    out.extend(message);
}

/// Writes a protobuf `sint32` field with zigzag encoding.
pub fn put_sint(out: &mut Vec<u8>, number: u64, value: i32) {
    put_integer(
        out,
        number,
        u64::from(((value << 1) ^ (value >> 31)) as u32),
    );
}

/// A frame without the header field. The firmware takes text updates (300)
/// this way and sends no reply.
pub fn headerless(command: u64, body: &[u8]) -> Vec<u8> {
    let mut payload = Vec::new();
    put_message(&mut payload, command, body);
    let mut frame = b"TRYX".to_vec();
    frame.extend((payload.len() as u32).to_le_bytes());
    frame.extend(payload);
    frame
}

fn take<'a>(input: &mut &'a [u8], size: usize) -> Result<&'a [u8], String> {
    let (value, rest) = input
        .split_at_checked(size)
        .ok_or("truncated protobuf field")?;
    *input = rest;
    Ok(value)
}

fn varint(input: &mut &[u8]) -> Result<u64, String> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let byte = take(input, 1)?[0];
        if shift == 63 && byte > 1 {
            break;
        }
        value |= u64::from(byte & 127) << shift;
        if byte < 128 {
            return Ok(value);
        }
    }
    Err("protobuf varint overflow".into())
}

pub enum Value<'a> {
    Integer(u64),
    Bytes(&'a [u8]),
    Fixed,
}

impl<'a> Value<'a> {
    pub fn bytes(self) -> Result<&'a [u8], String> {
        match self {
            Self::Bytes(value) => Ok(value),
            _ => Err("expected protobuf length-delimited field".into()),
        }
    }

    pub fn integer(self) -> Result<u64, String> {
        match self {
            Self::Integer(value) => Ok(value),
            _ => Err("expected protobuf integer field".into()),
        }
    }

    pub fn string(self) -> Result<&'a str, String> {
        std::str::from_utf8(self.bytes()?).map_err(|_| "invalid protobuf UTF-8".into())
    }
}

pub fn fields<'a>(
    input: &'a [u8],
    mut visit: impl FnMut(u64, Value<'a>) -> Result<(), String>,
) -> Result<(), String> {
    raw_fields(input, |number, value, _| visit(number, value))
}

pub fn raw_fields<'a>(
    mut input: &'a [u8],
    mut visit: impl FnMut(u64, Value<'a>, &'a [u8]) -> Result<(), String>,
) -> Result<(), String> {
    while !input.is_empty() {
        let original = input;
        let key = varint(&mut input)?;
        let number = key >> 3;
        if !(1..(1 << 29)).contains(&number) {
            return Err("invalid protobuf field number".into());
        }
        let value = match key & 7 {
            0 => Value::Integer(varint(&mut input)?),
            2 => {
                let size =
                    usize::try_from(varint(&mut input)?).map_err(|_| "invalid field length")?;
                Value::Bytes(take(&mut input, size)?)
            }
            wire @ (1 | 5) => {
                take(&mut input, if wire == 1 { 8 } else { 4 })?;
                Value::Fixed
            }
            _ => return Err("unsupported protobuf wire type".into()),
        };
        visit(number, value, &original[..original.len() - input.len()])?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../tests/unit/protocol.rs"]
mod tests;
