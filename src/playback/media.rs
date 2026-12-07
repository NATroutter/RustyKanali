use crate::playback::protocol::{
    fields, put_integer, put_message, raw_fields, request, response_body,
};
use crate::windows::usbprint::Session;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_MEDIA_STREAM: usize = 64 * 1024 * 1024;
pub const MAX_LAYOUT_PAYLOAD: usize = 2 * (MAX_MEDIA_STREAM + 21);
const CHUNK_SIZE: usize = 64 * 1024;
const TURRIS_TRANSFER_TRACK: u64 = 981_521;
const MEDIA_END: &[u8] = b"\x0a\x05media";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Format {
    Panorama,
    Stage,
    Holo,
    Turris,
}

impl Format {
    pub fn supports_split(self) -> bool {
        matches!(self, Self::Panorama | Self::Stage)
    }

    pub fn dimensions(self) -> (u32, u32) {
        match self {
            Self::Panorama => (2240, 1080),
            Self::Stage => (1440, 720),
            Self::Holo => (640, 480),
            Self::Turris => (1280, 720),
        }
    }

    fn from_code(code: u8) -> Option<Self> {
        [Self::Panorama, Self::Stage, Self::Holo, Self::Turris]
            .get(usize::from(code))
            .copied()
    }

    pub fn uses_mxhd(self) -> bool {
        self != Self::Panorama
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Target {
    pub format: Format,
    pub half: bool,
}

impl Target {
    #[cfg(test)]
    pub const FULL: Self = Self {
        format: Format::Panorama,
        half: false,
    };
    #[cfg(test)]
    pub const HALF: Self = Self {
        format: Format::Panorama,
        half: true,
    };

    pub fn new(format: Format, half: bool) -> Option<Self> {
        (!half || format.supports_split()).then_some(Self { format, half })
    }

    pub fn width(self) -> u32 {
        self.format.dimensions().0 / if self.half { 2 } else { 1 }
    }

    pub fn height(self) -> u32 {
        self.format.dimensions().1
    }

    pub fn fps(self, kind: u8) -> u32 {
        if self.format.uses_mxhd() && !self.half && kind != 0 {
            60
        } else {
            30
        }
    }

    pub fn decode(code: u8, half: bool) -> Option<(Self, u8)> {
        let kind = code & 3;
        if kind > 2 {
            return None;
        }
        Some((Self::new(Format::from_code(code >> 2)?, half)?, kind))
    }
}

#[derive(Clone)]
pub enum Layout<T> {
    Full(T),
    Split(T, T),
}

impl<T> Layout<T> {
    pub fn try_map<U, E>(self, mut map: impl FnMut(T) -> Result<U, E>) -> Result<Layout<U>, E> {
        Ok(match self {
            Self::Full(item) => Layout::Full(map(item)?),
            Self::Split(left, right) => Layout::Split(map(left)?, map(right)?),
        })
    }

    pub fn as_ref(&self) -> Layout<&T> {
        match self {
            Self::Full(item) => Layout::Full(item),
            Self::Split(left, right) => Layout::Split(left, right),
        }
    }

    pub fn items(&self) -> impl Iterator<Item = &T> {
        let (first, second) = match self {
            Self::Full(item) => (item, None),
            Self::Split(left, right) => (left, Some(right)),
        };
        std::iter::once(first).chain(second)
    }
}

pub struct Prepared {
    id: u128,
    kind: u8,
    target: Target,
    bytes: Vec<u8>,
}

impl Prepared {
    pub fn from_encoded(
        kind: u8,
        target: Target,
        mut bytes: Vec<u8>,
        frames: u32,
    ) -> Result<Self, String> {
        if target.format.uses_mxhd() {
            let metadata = mxhd_metadata(kind, target, frames)?;
            let mut file = Vec::with_capacity(4 + metadata.len() + bytes.len());
            file.extend_from_slice(&(metadata.len() as u32).to_le_bytes());
            file.extend_from_slice(&metadata);
            file.append(&mut bytes);
            bytes = file;
        }
        Self::new(kind, target, bytes)
    }

    pub fn new(kind: u8, target: Target, bytes: Vec<u8>) -> Result<Self, String> {
        Self::from_cache(new_id(), kind, target, bytes)
    }

    pub fn from_wire(kind: u8, bytes: Vec<u8>) -> Result<Self, String> {
        let (target, kind) = Target::decode(kind, false).ok_or("Unsupported media format.")?;
        Self::new(kind, target, bytes)
    }

    pub fn from_cache(id: u128, kind: u8, target: Target, bytes: Vec<u8>) -> Result<Self, String> {
        if kind > 2 {
            return Err("Unsupported media type.".into());
        }
        if bytes.len() >= MAX_MEDIA_STREAM {
            return Err("Encoded media reached the 64 MiB limit.".into());
        }
        if target.format.uses_mxhd() {
            validate_mxhd(&bytes, kind, target)?;
        } else if !annex_b(&bytes) {
            return Err("Expected an Annex B H.264 stream.".into());
        }
        Ok(Self {
            id,
            kind,
            target,
            bytes,
        })
    }

    pub fn with_id(mut self, id: u128) -> Self {
        self.id = id;
        self
    }

    pub fn wire(&self) -> (u8, &[u8]) {
        (self.kind | ((self.target.format as u8) << 2), &self.bytes)
    }

    fn name(&self) -> String {
        let extension = ["png", "gif", "mp4"][self.kind as usize];
        format!(
            "RustyKanali-{:032x}.{extension}.h264_{}x{}",
            self.id,
            self.target.width(),
            self.target.height()
        )
    }
}

fn annex_b(bytes: &[u8]) -> bool {
    [3, 4].into_iter().any(|len| {
        bytes.len() > len && bytes[..len - 1].iter().all(|&b| b == 0) && bytes[len - 1] == 1
    })
}

fn mxhd_metadata(kind: u8, target: Target, frames: u32) -> Result<Vec<u8>, String> {
    if kind > 2 || frames == 0 || (kind == 0 && frames != 1) {
        return Err("Invalid MXHD media frame count or kind.".into());
    }
    let (width, height, fps) = (target.width(), target.height(), target.fps(kind));
    let description = format!("Tryx media header v1, fps={fps}, size={width}x{height}");
    let mut metadata = Vec::new();
    put_integer(&mut metadata, 1, 0x4D58_4844);
    put_message(&mut metadata, 2, description.as_bytes());
    put_integer(&mut metadata, 3, u64::from(kind) + 2);
    put_integer(&mut metadata, 4, 1);
    put_integer(&mut metadata, 5, u64::from(fps));
    put_integer(&mut metadata, 6, u64::from(width));
    put_integer(&mut metadata, 7, u64::from(height));
    put_integer(&mut metadata, 8, u64::from(frames));
    Ok(metadata)
}

fn validate_mxhd(bytes: &[u8], kind: u8, target: Target) -> Result<(), String> {
    let invalid = "Invalid MXHD media header for this display.";
    let len = u32::from_le_bytes(bytes.get(..4).ok_or(invalid)?.try_into().unwrap()) as usize;
    if !(1..=256).contains(&len) {
        return Err(invalid.into());
    }
    let metadata = bytes.get(4..4 + len).ok_or(invalid)?;
    let mut frames = 0;
    fields(metadata, |field, value| {
        if field == 8 {
            frames = u32::try_from(value.integer()?).map_err(|_| invalid)?;
        }
        Ok(())
    })?;
    if mxhd_metadata(kind, target, frames)? != metadata || !annex_b(&bytes[4 + len..]) {
        return Err(invalid.into());
    }
    Ok(())
}

pub fn new_id() -> u128 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    (stamp.as_nanos() << 48)
        | (u128::from(std::process::id()) << 16)
        | u128::from(NEXT.fetch_add(1, Ordering::Relaxed) & 0xffff)
}

impl Layout<Prepared> {
    pub fn usb_timeout(&self) -> u64 {
        // Allow several seconds per MiB while retaining a per-transfer deadline.
        60 + self
            .items()
            .map(|item| item.bytes.len() as u64)
            .sum::<u64>()
            .div_ceil(1024 * 1024)
            * 5
    }

    pub fn wire_len(&self) -> usize {
        self.items().map(|item| 21 + item.bytes.len()).sum()
    }

    pub fn write_wire(&self, mut out: impl Write) -> io::Result<()> {
        for item in self.items() {
            out.write_all(&item.id.to_le_bytes())?;
            out.write_all(&[item.wire().0])?;
            out.write_all(&(item.bytes.len() as u32).to_le_bytes())?;
            out.write_all(&item.bytes)?;
        }
        Ok(())
    }

    pub fn read_wire(input: impl Read, count: u8, length: usize) -> Result<Self, String> {
        if !(1..=2).contains(&count) || length > MAX_LAYOUT_PAYLOAD {
            return Err("Invalid playback layout.".into());
        }
        let mut input = input.take(length as u64);
        let mut part = || -> Result<Prepared, String> {
            let mut header = [0; 21];
            input
                .read_exact(&mut header)
                .map_err(|error| error.to_string())?;
            let id = u128::from_le_bytes(header[..16].try_into().unwrap());
            let size = u32::from_le_bytes(header[17..].try_into().unwrap()) as usize;
            if !(1..MAX_MEDIA_STREAM).contains(&size) || size as u64 > input.limit() {
                return Err("Invalid prepared media length.".into());
            }
            let mut bytes = vec![0; size];
            input
                .read_exact(&mut bytes)
                .map_err(|error| error.to_string())?;
            let (target, kind) = Target::decode(header[16], count == 2)
                .ok_or("Unsupported media format or layout.")?;
            Prepared::from_cache(id, kind, target, bytes)
        };
        let first = part()?;
        let layout = if count == 1 {
            Layout::Full(first)
        } else {
            let second = part()?;
            if first.target != second.target {
                return Err("Split media must use the same display format.".into());
            }
            Layout::Split(first, second)
        };
        if input.limit() != 0 {
            return Err("Unexpected data after the playback layout.".into());
        }
        Ok(layout)
    }
}

pub fn encode(path: &Path, image_only: bool, format: Format) -> Result<Prepared, String> {
    super::render::encode(
        path,
        image_only,
        Target {
            format,
            half: false,
        },
        None,
        None,
        std::process::Command::spawn,
        |_| {},
    )
}

pub fn apply(layout: &Layout<Prepared>) -> Result<Session, String> {
    let mut session = Session::open()?;
    apply_to(&mut session, layout)?;
    Ok(session)
}

pub fn apply_to(session: &mut Session, layout: &Layout<Prepared>) -> Result<(), String> {
    let split = matches!(layout, Layout::Split(..));
    let target =
        Target::new(session.format, split).ok_or("This display does not support split screen.")?;
    if layout.items().any(|item| item.target != target) {
        return Err(
            "The connected display changed or the media was prepared for another display size."
                .into(),
        );
    }
    let info = query(session, 100, 500, b"\x0a\x02NA")
        .map_err(|e| format!("DeviceInfo preflight: {e}"))?;
    let mut product = "";
    fields(&info, |n, value| {
        if n == 4 {
            product = value.string()?;
        }
        Ok(())
    })?;
    if product.is_empty() || (session.id == "1021" && product != "PASE") {
        return Err(format!("Unexpected cooler product {product:?}."));
    }

    let names = match layout {
        Layout::Full(item) => Layout::Full(item.name()),
        Layout::Split(left, right) => Layout::Split(left.name(), right.name()),
    };
    let config = writable_config(session).map_err(|e| format!("configuration preflight: {e}"))?;
    let updated = select_media(&config, &names)?;
    let updated = if session.format == Format::Turris {
        display_config(&updated, 1, 1)?
    } else {
        updated
    };
    let catalog = query(session, 103, 503, &[])?;
    let mut uploaded = None;
    for (item, name) in layout.items().zip(names.items()) {
        if uploaded == Some(name) || catalog_has(&catalog, name, Some(item.bytes.len()))? {
            continue;
        }
        if catalog_has(&catalog, name, None)? {
            return Err(
                "The cooler already has a conflicting file with this cached media name.".into(),
            );
        }
        upload(session, name, &item.bytes)?;
        uploaded = Some(name);
    }

    write_config(session, &updated)?;
    activate(session, true, |config| verify_selection(config, &names))?;
    crate::desktop::notice(format_args!("Apply verified by configuration readback"));
    Ok(())
}

fn upload(session: &mut Session, name: &str, data: &[u8]) -> Result<(), String> {
    crate::desktop::notice(format_args!("Uploading {name} ({} bytes)", data.len()));
    let track = if session.format == Format::Turris {
        TURRIS_TRANSFER_TRACK
    } else {
        session.next_track()
    };
    let mut begin = Vec::new();
    put_message(&mut begin, 1, name.as_bytes());
    put_integer(&mut begin, 2, data.len() as u64);
    transfer(session, track, 400, &begin, "begin")?;
    let chunk_size = if session.format == Format::Turris {
        256 * 1024
    } else {
        CHUNK_SIZE
    };
    for chunk in data.chunks(chunk_size) {
        let mut body = Vec::new();
        put_message(&mut body, 1, chunk);
        transfer(session, track, 401, &body, "data")?;
    }
    transfer(session, track, 402, MEDIA_END, "end")?;
    if !catalog_has(&query(session, 103, 503, &[])?, name, Some(data.len()))? {
        return Err("Upload acknowledged but the file name, size and writable media entry could not be verified.".into());
    }
    Ok(())
}

pub fn resume() -> Result<Option<Session>, String> {
    let mut session = Session::open()?;
    let config = query(&mut session, 104, 504, &[])?;
    let Ok(names) = selection(&config) else {
        return Ok(None);
    };
    let Some(target) = Target::new(session.format, matches!(names, Layout::Split(..))) else {
        return Ok(None);
    };
    let suffix = format!(".h264_{}x{}", target.width(), target.height());
    if !names
        .items()
        .all(|name| name.starts_with("RustyKanali-") && name.ends_with(&suffix))
    {
        return Ok(None);
    }
    let catalog = query(&mut session, 103, 503, &[])?;
    let entries = crate::playback::protocol::catalog(&catalog)?;
    if !names.items().all(|name| {
        entries.iter().any(|entry| {
            !entry.preset
                && !entry.read_only
                && entry.size > 0
                && entry.path.rsplit('/').next() == Some(name.as_str())
        })
    }) {
        return Ok(None);
    }
    activate(&mut session, true, |config| {
        verify_selection(config, &names)
    })?;
    Ok(Some(session))
}
fn activate<T>(
    session: &mut Session,
    media_changed: bool,
    verify: impl Fn(&[u8]) -> Result<T, String>,
) -> Result<T, String> {
    let activation = session.next_track();
    session
        .write(request(1, activation, 201, &[]))
        .map_err(|e| format!("configuration stored but activation outcome unconfirmed: {e}"))?;
    if media_changed && session.format == Format::Turris {
        // Turris uses a media transfer end message to restart the selected file.
        if let Err(error) = transfer(session, TURRIS_TRANSFER_TRACK, 402, MEDIA_END, "restart") {
            crate::desktop::notice(format_args!("Media restart: {error}"));
        }
    }
    let readback = session.next_track();
    session
        .exchange(request(1, readback, 104, &[]), |payload| {
            // An optional activation acknowledgement can arrive ahead of readback.
            response_body(payload, activation, 600, false)?;
            let Some(config) = response_body(payload, readback, 504, false)? else {
                return Ok(None);
            };
            verify(config).map(Some)
        })
        .map_err(|e| format!("configuration stored but Apply readback failed: {e}"))
}

pub fn display_info(session: &mut Session) -> Result<String, String> {
    let info = query(session, 100, 500, b"\x0a\x02NA")?;
    let mut firmware = "";
    let mut app = "";
    fields(&info, |field, value| {
        match field {
            3 => firmware = value.string()?,
            5 => app = value.string()?,
            _ => {}
        }
        Ok(())
    })?;
    let config = query(session, 104, 504, &[])?;
    let config = if session.format == Format::Turris {
        complete_turris_config(&config, &[])?
    } else {
        config
    };
    let brightness = brightness(&config)?;
    let clean = |value: &str| value.replace(['\n', '\r', '\t'], " ");
    let mut result = format!("{brightness}\t{}\t{}", clean(firmware), clean(app));
    if let Ok(layout) = selection(&config) {
        for name in layout.items() {
            result.push('\t');
            result.push_str(&clean(name));
        }
    }
    Ok(result)
}

pub fn set_brightness(session: &mut Session, level: u8) -> Result<String, String> {
    if level > 100 {
        return Err("Brightness must be between 0 and 100.".into());
    }
    let current = writable_config(session)?;
    let updated = brightness_config(&current, level)?;
    write_config(session, &updated)?;
    activate(session, false, |config| {
        let actual = brightness(config)?;
        if actual != level {
            return Err(format!(
                "The cooler reported {actual}% brightness after the change."
            ));
        }
        Ok(actual.to_string())
    })
}

fn write_config(session: &mut Session, config: &[u8]) -> Result<(), String> {
    let timeout = match session.format {
        Format::Stage => 1_000,
        Format::Turris => 300,
        _ => return query(session, 200, 600, config).map(drop),
    };
    // These devices can store a configuration without acknowledging the write.
    // The following activation must still confirm the change by reading it back.
    let track = session.next_track();
    session
        .exchange_optional(
            request(1, track, 200, config),
            std::time::Duration::from_millis(timeout),
            |payload| Ok(response_body(payload, track, 600, false)?.map(|_| ())),
        )
        .map(drop)
}

fn writable_config(session: &mut Session) -> Result<Vec<u8>, String> {
    let config = query(session, 104, 504, &[])?;
    if session.format != Format::Turris {
        return Ok(config);
    }
    let system = query(session, 102, 502, b"\x0a\x02NA").unwrap_or_default();
    complete_turris_config(&config, &system)
}

fn complete_turris_config(config: &[u8], system: &[u8]) -> Result<Vec<u8>, String> {
    let mut defaults = [
        "default_poweron_1280x720.mp4.h264",
        "default_standby_1280x720.mp4.h264",
    ];
    fields(system, |field, value| {
        if matches!(field, 2 | 3) {
            let name = value.string()?;
            if !name.is_empty() {
                defaults[field as usize - 2] = name;
            }
        }
        Ok(())
    })?;
    let mut updated = Vec::new();
    let mut present = [false; 6];
    raw_fields(config, |field, value, raw| {
        if (1..=5).contains(&field) {
            present[field as usize] = true;
        }
        if field == 1 {
            let mut power_on = false;
            let mut detail = Vec::new();
            raw_fields(value.bytes()?, |field, value, raw| {
                if field != 1 || !value.string()?.is_empty() {
                    power_on |= field == 1;
                    detail.extend_from_slice(raw);
                }
                Ok(())
            })?;
            if !power_on {
                put_message(&mut detail, 1, defaults[0].as_bytes());
            }
            put_message(&mut updated, 1, &detail);
        } else {
            updated.extend_from_slice(raw);
        }
        Ok(())
    })?;
    if !present[1] {
        let mut detail = Vec::new();
        put_message(&mut detail, 1, defaults[0].as_bytes());
        put_message(&mut updated, 1, &detail);
    }
    if !present[2] {
        let mut detail = Vec::new();
        put_integer(&mut detail, 1, 1);
        put_message(&mut detail, 2, defaults[1].as_bytes());
        put_message(&mut updated, 2, &detail);
    }
    if !present[3] {
        put_message(&mut updated, 3, &[]);
    }
    if !present[5] {
        put_message(&mut updated, 5, &[8, 1, 16, 100]);
    }
    Ok(updated)
}

pub fn automatic_keepalive(session: &mut Session) -> Result<bool, String> {
    let system = query(session, 102, 502, b"\x0a\x02NA")?;
    let mut automatic = false;
    fields(&system, |field, value| {
        if field == 14 {
            fields(value.bytes()?, |field, value| {
                if field == 1 {
                    automatic = value.integer()? != 0;
                }
                Ok(())
            })?;
        }
        Ok(())
    })?;
    Ok(automatic)
}

fn brightness(config: &[u8]) -> Result<u8, String> {
    let mut level = None;
    fields(config, |field, value| {
        if field == 5 {
            level = Some(0);
            fields(value.bytes()?, |field, value| {
                if field == 2 {
                    level = Some(value.integer()?);
                }
                Ok(())
            })?;
        }
        Ok(())
    })?;
    match level {
        Some(level @ 0..=100) => Ok(level as u8),
        _ => Err("The cooler did not report a valid brightness level.".into()),
    }
}

fn brightness_config(config: &[u8], level: u8) -> Result<Vec<u8>, String> {
    brightness(config)?;
    display_config(config, 2, u64::from(level))
}

fn display_config(config: &[u8], property: u64, setting: u64) -> Result<Vec<u8>, String> {
    let mut updated = Vec::new();
    raw_fields(config, |field, value, raw| {
        if field == 5 {
            let mut display = Vec::new();
            raw_fields(value.bytes()?, |field, _, raw| {
                if field != property {
                    display.extend_from_slice(raw);
                }
                Ok(())
            })?;
            put_integer(&mut display, property, setting);
            put_message(&mut updated, 5, &display);
        } else {
            updated.extend_from_slice(raw);
        }
        Ok(())
    })?;
    Ok(updated)
}

fn query(
    session: &mut Session,
    command: u64,
    expected: u64,
    body: &[u8],
) -> Result<Vec<u8>, String> {
    let track = session.next_track();
    session.exchange(request(1, track, command, body), |payload| {
        Ok(response_body(payload, track, expected, false)?.map(<[u8]>::to_vec))
    })
}

fn transfer(
    session: &mut Session,
    track: u64,
    stage: u64,
    body: &[u8],
    label: &str,
) -> Result<(), String> {
    session
        .exchange(request(0, track, stage, body), |payload| {
            let Some(body) = response_body(payload, track, stage + 400, true)? else {
                return Ok(None);
            };
            let mut status = 0;
            fields(body, |n, value| {
                if n == 1 {
                    status = value.integer()?;
                }
                Ok(())
            })?;
            if status != 0 {
                return Err(format!("device returned transfer status {status}"));
            }
            Ok(Some(()))
        })
        .map_err(|e| format!("upload {label} failed; transfer may be incomplete: {e}"))
}

fn catalog_has(catalog: &[u8], name: &str, expected_size: Option<usize>) -> Result<bool, String> {
    Ok(crate::playback::protocol::catalog(catalog)?
        .iter()
        .any(|entry| {
            entry.path.rsplit('/').next() == Some(name)
                && expected_size.is_none_or(|bytes| {
                    !entry.preset && !entry.read_only && entry.size as usize == bytes
                })
        }))
}

fn work_config(config: &[u8]) -> Result<&[u8], String> {
    let mut work = None;
    fields(config, |field, value| {
        if field == 3 && work.replace(value.bytes()?).is_some() {
            return Err("duplicate work configuration".into());
        }
        Ok(())
    })?;
    work.ok_or_else(|| "device did not return a work configuration".into())
}

fn select_media(config: &[u8], names: &Layout<String>) -> Result<Vec<u8>, String> {
    let mut work = Vec::new();
    raw_fields(work_config(config)?, |field, _, raw| {
        let replaced = match names {
            Layout::Full(_) => matches!(field, 1..=3),
            Layout::Split(_, _) => matches!(field, 1 | 2 | 4 | 5),
        };
        if !replaced {
            work.extend_from_slice(raw);
        }
        Ok(())
    })?;
    // Omit the loop mode for single-file repeat in each selected area.
    match names {
        Layout::Full(name) => put_message(&mut work, 3, name.as_bytes()),
        Layout::Split(left, right) => {
            put_integer(&mut work, 1, 1);
            put_message(&mut work, 4, left.as_bytes());
            put_message(&mut work, 5, right.as_bytes());
        }
    }
    let mut updated = Vec::new();
    raw_fields(config, |field, _, raw| {
        if field == 3 {
            put_message(&mut updated, 3, &work);
        } else {
            updated.extend_from_slice(raw);
        }
        Ok(())
    })?;
    Ok(updated)
}

fn selection(config: &[u8]) -> Result<Layout<String>, String> {
    let mut files = [""; 3];
    let mut mode = 0;
    let mut repeat = 0;
    fields(work_config(config)?, |field, value| {
        match field {
            1 => mode = value.integer()?,
            2 => repeat = value.integer()?,
            3..=5 => files[field as usize - 3] = value.string()?,
            _ => {}
        }
        Ok(())
    })?;
    let [full, left, right] = files.map(|name| name.rsplit('/').next().unwrap_or("").to_owned());
    match (mode, repeat) {
        (0, 0) if !full.is_empty() => Ok(Layout::Full(full)),
        (1, 0) if !left.is_empty() && !right.is_empty() => Ok(Layout::Split(left, right)),
        _ => Err(format!(
            "Unsupported selection in readback (mode {mode}, repeat {repeat})."
        )),
    }
}

fn verify_selection(config: &[u8], expected: &Layout<String>) -> Result<(), String> {
    let actual = selection(config)?;
    let matches = match (expected, &actual) {
        (Layout::Full(expected), Layout::Full(actual)) => expected == actual,
        (Layout::Split(left, right), Layout::Split(actual_left, actual_right)) => {
            left == actual_left && right == actual_right
        }
        _ => false,
    };
    matches
        .then_some(())
        .ok_or_else(|| "The cooler reported a different playback selection.".into())
}

#[cfg(test)]
#[path = "../../tests/unit/media.rs"]
mod tests;
