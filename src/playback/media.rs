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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Target {
    Full,
    Half,
}

impl Target {
    pub fn width(self) -> u32 {
        match self {
            Self::Full => 2240,
            Self::Half => 1120,
        }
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
    pub fn new(kind: u8, target: Target, bytes: Vec<u8>) -> Result<Self, String> {
        Self::from_cache(new_id(), kind, target, bytes)
    }

    pub fn from_wire(kind: u8, bytes: Vec<u8>) -> Result<Self, String> {
        Self::new(kind, Target::Full, bytes)
    }

    pub fn from_cache(id: u128, kind: u8, target: Target, bytes: Vec<u8>) -> Result<Self, String> {
        if kind > 2 {
            return Err("Unsupported media type.".into());
        }
        if bytes.len() >= MAX_MEDIA_STREAM
            || !(bytes.starts_with(&[0, 0, 1]) || bytes.starts_with(&[0, 0, 0, 1]))
        {
            return Err("Expected a bounded Annex B H.264 stream.".into());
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
        (self.kind, &self.bytes)
    }

    fn name(&self) -> String {
        let extension = ["png", "gif", "mp4"][self.kind as usize];
        format!(
            "RustyKanali-{:032x}.{extension}.h264_{}x1080",
            self.id,
            self.target.width()
        )
    }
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
            out.write_all(&[item.kind])?;
            out.write_all(&(item.bytes.len() as u32).to_le_bytes())?;
            out.write_all(&item.bytes)?;
        }
        Ok(())
    }

    pub fn read_wire(input: impl Read, count: u8, length: usize) -> Result<Self, String> {
        if !(1..=2).contains(&count) || length > MAX_LAYOUT_PAYLOAD {
            return Err("Invalid playback layout.".into());
        }
        let target = if count == 1 {
            Target::Full
        } else {
            Target::Half
        };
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
            Prepared::from_cache(id, header[16], target, bytes)
        };
        let first = part()?;
        let layout = if count == 1 {
            Layout::Full(first)
        } else {
            Layout::Split(first, part()?)
        };
        if input.limit() != 0 {
            return Err("Unexpected data after the playback layout.".into());
        }
        Ok(layout)
    }
}

pub fn encode(path: &Path, image_only: bool) -> Result<Prepared, String> {
    super::render::encode(
        path,
        image_only,
        Target::Full,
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
    let info = query(session, 100, 500, b"\x0a\x02NA")
        .map_err(|e| format!("DeviceInfo preflight: {e}"))?;
    let mut product = "";
    fields(&info, |n, value| {
        if n == 4 {
            product = value.string()?;
        }
        Ok(())
    })?;
    if product != "PASE" {
        return Err(format!("Unexpected cooler product {product:?}."));
    }

    let names = match layout {
        Layout::Full(item) => Layout::Full(item.name()),
        Layout::Split(left, right) => Layout::Split(left.name(), right.name()),
    };
    let config =
        query(session, 104, 504, &[]).map_err(|e| format!("configuration preflight: {e}"))?;
    let updated = select_media(&config, &names)?;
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

    query(session, 200, 600, &updated)
        .map_err(|e| format!("configuration write outcome unconfirmed: {e}"))?;
    activate(session, &names)?;
    crate::desktop::notice(format_args!("Apply verified by configuration readback"));
    Ok(())
}

fn upload(session: &mut Session, name: &str, data: &[u8]) -> Result<(), String> {
    crate::desktop::notice(format_args!("Uploading {name} ({} bytes)", data.len()));
    let track = session.next_track();
    let mut begin = Vec::new();
    put_message(&mut begin, 1, name.as_bytes());
    put_integer(&mut begin, 2, data.len() as u64);
    transfer(session, track, 400, &begin, "begin")?;
    for chunk in data.chunks(CHUNK_SIZE) {
        let mut body = Vec::new();
        put_message(&mut body, 1, chunk);
        transfer(session, track, 401, &body, "data")?;
    }
    transfer(session, track, 402, b"\x0a\x05media", "end")?;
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
    if !names.items().all(|name| name.starts_with("RustyKanali-")) {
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
    activate(&mut session, &names)?;
    Ok(Some(session))
}
fn activate(session: &mut Session, names: &Layout<String>) -> Result<(), String> {
    let activation = session.next_track();
    session
        .write(request(1, activation, 201, &[]))
        .map_err(|e| format!("configuration stored but activation outcome unconfirmed: {e}"))?;
    let readback = session.next_track();
    session
        .exchange(request(1, readback, 104, &[]), |payload| {
            // An optional activation acknowledgement can arrive ahead of readback.
            response_body(payload, activation, 600, false)?;
            let Some(config) = response_body(payload, readback, 504, false)? else {
                return Ok(None);
            };
            verify_selection(config, names)?;
            Ok(Some(()))
        })
        .map_err(|e| format!("configuration stored but Apply readback failed: {e}"))?;
    Ok(())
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
    let current = query(session, 104, 504, &[])?;
    let updated = brightness_config(&current, level)?;
    query(session, 200, 600, &updated)?;
    let track = session.next_track();
    session.write(request(1, track, 201, &[]))?;
    let readback = query(session, 104, 504, &[])?;
    let actual = brightness(&readback)?;
    if actual != level {
        return Err(format!(
            "The cooler reported {actual}% brightness after the change."
        ));
    }
    Ok(actual.to_string())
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
    let mut updated = Vec::new();
    raw_fields(config, |field, value, raw| {
        if field == 5 {
            let mut display = Vec::new();
            raw_fields(value.bytes()?, |field, _, raw| {
                if field != 2 {
                    display.extend_from_slice(raw);
                }
                Ok(())
            })?;
            put_integer(&mut display, 2, u64::from(level));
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
