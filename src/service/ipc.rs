//! Messages between the desktop and the playback host.
//!
//! The playback host is the Windows service, reached over a named pipe, or
//! the standalone worker process, reached over its standard input and output.
//! Both use this encoding. Every message is a one-byte tag, a little-endian
//! u32 body length, and the body. Strings are a u32 length and UTF-8 bytes.
//!
//! The desktop and the host always run the same build: the service runs the
//! installed executable, the installer stops it before replacing that file,
//! and the pipe name carries the protocol version. The encoding therefore
//! needs no compatibility layers.

use std::io::{self, Read, Write};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::device::{self, DisplayList, MAX_DISPLAY_KEY, VerifiedDisplay};
use crate::error::{Error, ErrorKind, Result};
use crate::overlay::model::{Layout as OverlayLayout, WebSource, nearest_interval};
use crate::playback::media::{DisplayStatus, Layout, MAX_LAYOUT_PAYLOAD, Prepared};

/// Largest body of any message other than a media upload. Sixteen web sources
/// at their limits fit with room to spare.
const MAX_BODY: usize = 1024 * 1024;
const HEADER_SIZE: usize = 5;

/// The live overlay that the host keeps on the display.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct OverlayConfig {
    pub enabled: bool,
    pub interval_seconds: u8,
    /// The LibreHardwareMonitor web server address. Used on Windows only.
    #[serde(default = "default_source")]
    pub sensor_source: String,
    /// Text elements only. Shapes are baked into the media.
    pub layout: OverlayLayout,
    /// The web sources that the layout's Web data elements read.
    #[serde(default)]
    pub web_sources: Vec<WebSource>,
}

fn default_source() -> String {
    crate::sensors::DEFAULT_SOURCE.into()
}

impl OverlayConfig {
    /// Snaps the interval to an allowed value and checks the sensor source
    /// and the layout limits.
    pub fn checked(mut self) -> std::result::Result<Self, String> {
        self.interval_seconds = nearest_interval(self.interval_seconds);
        crate::sensors::check_source(&self.sensor_source)?;
        self.layout.validate()?;
        crate::overlay::model::validate_sources(&self.web_sources)?;
        Ok(self)
    }
}

/// What the desktop asks the playback host to do.
pub enum Request {
    /// Shows media. `keep` holds the USB link and restores the media later.
    /// The layout is shared so the sender can cache the media afterwards.
    Apply {
        layout: Arc<Layout<Prepared>>,
        keep: bool,
    },
    /// Releases the display and forgets the media to restore.
    Stop,
    /// Restores the last RustyKanali media when the display returns.
    Restore,
    ReadDisplay,
    SetBrightness(u8),
    ListDisplays,
    SelectDisplay(String),
    /// Replaces the live overlay.
    SetOverlay(OverlayConfig),
}

mod request_tag {
    pub const APPLY: u8 = 1;
    pub const STOP: u8 = 2;
    pub const RESTORE: u8 = 3;
    pub const READ_DISPLAY: u8 = 4;
    pub const SET_BRIGHTNESS: u8 = 5;
    pub const LIST_DISPLAYS: u8 = 6;
    pub const SELECT_DISPLAY: u8 = 7;
    pub const SET_OVERLAY: u8 = 8;
}

impl Request {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Apply { .. } => "apply media",
            Self::Stop => "stop playback",
            Self::Restore => "restore playback",
            Self::ReadDisplay => "read display",
            Self::SetBrightness(_) => "set brightness",
            Self::ListDisplays => "list displays",
            Self::SelectDisplay(_) => "select display",
            Self::SetOverlay(_) => "set overlay",
        }
    }

    pub fn write_to(&self, mut output: impl Write) -> io::Result<()> {
        use request_tag::*;
        match self {
            Self::Apply { layout, keep } => {
                let count = layout.items().count() as u8;
                write_header(&mut output, APPLY, 2 + layout.wire_len())?;
                output.write_all(&[u8::from(*keep), count])?;
                layout.write_wire(&mut output)?;
            }
            Self::Stop => write_header(&mut output, STOP, 0)?,
            Self::Restore => write_header(&mut output, RESTORE, 0)?,
            Self::ReadDisplay => write_header(&mut output, READ_DISPLAY, 0)?,
            Self::SetBrightness(level) => {
                write_header(&mut output, SET_BRIGHTNESS, 1)?;
                output.write_all(&[*level])?;
            }
            Self::ListDisplays => write_header(&mut output, LIST_DISPLAYS, 0)?,
            Self::SelectDisplay(key) => {
                write_header(&mut output, SELECT_DISPLAY, key.len())?;
                output.write_all(key.as_bytes())?;
            }
            Self::SetOverlay(config) => {
                let body = serde_json::to_vec(config).map_err(io::Error::other)?;
                write_header(&mut output, SET_OVERLAY, body.len())?;
                output.write_all(&body)?;
            }
        }
        output.flush()
    }

    /// Reads one request. `Ok(None)` means the input ended cleanly before a
    /// new request started.
    pub fn read_from(mut input: impl Read) -> Result<Option<Self>> {
        use request_tag::*;
        let Some((tag, size)) = read_header(&mut input)? else {
            return Ok(None);
        };
        let expect_size = |expected: usize| {
            if size == expected {
                Ok(())
            } else {
                Err(invalid("request size"))
            }
        };
        let request = match tag {
            APPLY => {
                if !(2..=2 + MAX_LAYOUT_PAYLOAD).contains(&size) {
                    return Err(invalid("media size"));
                }
                let mut flags = [0; 2];
                input.read_exact(&mut flags)?;
                let keep = match flags[0] {
                    0 => false,
                    1 => true,
                    _ => return Err(invalid("keep flag")),
                };
                let layout = Layout::read_wire(&mut input, flags[1], size - 2)?;
                Self::Apply {
                    layout: Arc::new(layout),
                    keep,
                }
            }
            STOP => expect_size(0).map(|()| Self::Stop)?,
            RESTORE => expect_size(0).map(|()| Self::Restore)?,
            READ_DISPLAY => expect_size(0).map(|()| Self::ReadDisplay)?,
            SET_BRIGHTNESS => {
                expect_size(1)?;
                let mut level = [0];
                input.read_exact(&mut level)?;
                if level[0] > 100 {
                    return Err(invalid("brightness"));
                }
                Self::SetBrightness(level[0])
            }
            LIST_DISPLAYS => expect_size(0).map(|()| Self::ListDisplays)?,
            SELECT_DISPLAY => {
                if !(1..=MAX_DISPLAY_KEY).contains(&size) {
                    return Err(invalid("display selection"));
                }
                let mut key = vec![0; size];
                input.read_exact(&mut key)?;
                let key = String::from_utf8(key).map_err(|_| invalid("display selection"))?;
                if !device::valid_display_key(&key) {
                    return Err(invalid("display selection"));
                }
                Self::SelectDisplay(key)
            }
            SET_OVERLAY => {
                if size > MAX_BODY {
                    return Err(invalid("overlay size"));
                }
                let mut body = vec![0; size];
                input.read_exact(&mut body)?;
                let config: OverlayConfig =
                    serde_json::from_slice(&body).map_err(|_| invalid("overlay"))?;
                Self::SetOverlay(config.checked().map_err(|_| invalid("overlay"))?)
            }
            _ => return Err(invalid("request")),
        };
        Ok(Some(request))
    }
}

/// A successful answer to a [`Request`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Response {
    Done,
    Display(DisplayStatus),
    Brightness(u8),
    Displays(DisplayList),
}

impl Response {
    fn unexpected(&self) -> Error {
        Error::new(
            ErrorKind::Failed,
            format!("The playback host sent an unexpected reply: {self:?}."),
        )
    }

    pub fn into_done(self) -> Result<()> {
        match self {
            Self::Done => Ok(()),
            other => Err(other.unexpected()),
        }
    }

    pub fn into_display(self) -> Result<DisplayStatus> {
        match self {
            Self::Display(status) => Ok(status),
            other => Err(other.unexpected()),
        }
    }

    pub fn into_brightness(self) -> Result<u8> {
        match self {
            Self::Brightness(level) => Ok(level),
            other => Err(other.unexpected()),
        }
    }

    pub fn into_displays(self) -> Result<DisplayList> {
        match self {
            Self::Displays(list) => Ok(list),
            other => Err(other.unexpected()),
        }
    }
}

/// The state of the USB link that the host keeps for playback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    /// Media is playing and the host holds the display.
    Ready,
    /// The host has nothing to restore.
    Idle,
    /// The host lost the display and keeps trying to restore playback.
    Retrying(String),
}

/// What the playback host sends back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Message {
    Reply(Result<Response>),
    Link(Link),
}

mod message_tag {
    pub const DONE: u8 = 1;
    pub const DISPLAY: u8 = 2;
    pub const BRIGHTNESS: u8 = 3;
    pub const DISPLAYS: u8 = 4;
    pub const FAILED: u8 = 5;
    pub const LINK_READY: u8 = 6;
    pub const LINK_IDLE: u8 = 7;
    pub const LINK_RETRYING: u8 = 8;
}

impl Message {
    pub fn write_to(&self, mut output: impl Write) -> io::Result<()> {
        use message_tag::*;
        let mut body = Body::default();
        let tag = match self {
            Self::Reply(Ok(Response::Done)) => DONE,
            Self::Reply(Ok(Response::Display(status))) => {
                body.text(&status.product_id);
                body.byte(status.brightness);
                body.text(&status.firmware);
                body.text(&status.app);
                body.list(&status.media, |body, name| body.text(name));
                DISPLAY
            }
            Self::Reply(Ok(Response::Brightness(level))) => {
                body.byte(*level);
                BRIGHTNESS
            }
            Self::Reply(Ok(Response::Displays(list))) => {
                body.optional_text(list.selected.as_deref());
                body.optional_text(list.active.as_deref());
                body.list(&list.verified, |body, display| {
                    body.text(&display.id);
                    body.text(&display.key);
                });
                DISPLAYS
            }
            Self::Reply(Err(error)) => {
                body.byte(error.kind() as u8);
                body.text(error.message());
                FAILED
            }
            Self::Link(Link::Ready) => LINK_READY,
            Self::Link(Link::Idle) => LINK_IDLE,
            Self::Link(Link::Retrying(error)) => {
                body.text(error);
                LINK_RETRYING
            }
        };
        let body = body.finish();
        write_header(&mut output, tag, body.len())?;
        output.write_all(&body)?;
        output.flush()
    }

    /// Reads one message. `Ok(None)` means the input ended cleanly.
    pub fn read_from(mut input: impl Read) -> Result<Option<Self>> {
        use message_tag::*;
        let Some((tag, size)) = read_header(&mut input)? else {
            return Ok(None);
        };
        if size > MAX_BODY {
            return Err(invalid("reply size"));
        }
        let mut bytes = vec![0; size];
        input.read_exact(&mut bytes)?;
        let mut body = Fields(&bytes);
        let message = match tag {
            DONE => Self::Reply(Ok(Response::Done)),
            DISPLAY => {
                let product_id = body.text()?;
                if crate::device::model(&product_id).is_none() {
                    return Err(invalid("USB product ID"));
                }
                Self::Reply(Ok(Response::Display(DisplayStatus {
                    product_id,
                    brightness: body.brightness()?,
                    firmware: body.text()?,
                    app: body.text()?,
                    media: body.list(Fields::text)?,
                })))
            }
            BRIGHTNESS => Self::Reply(Ok(Response::Brightness(body.brightness()?))),
            DISPLAYS => {
                let selected = body.optional_key()?;
                let active = body.optional_key()?;
                let verified = body.list(|body| {
                    let id = body.text()?;
                    let key = body.text()?;
                    if crate::device::model(&id).is_none() || !device::valid_display_key(&key) {
                        return Err(invalid("verified display"));
                    }
                    Ok(VerifiedDisplay { id, key })
                })?;
                Self::Reply(Ok(Response::Displays(DisplayList {
                    selected,
                    active,
                    verified,
                })))
            }
            FAILED => {
                let kind = ErrorKind::from_code(body.byte()?);
                Self::Reply(Err(Error::new(kind, body.text()?)))
            }
            LINK_READY => Self::Link(Link::Ready),
            LINK_IDLE => Self::Link(Link::Idle),
            LINK_RETRYING => Self::Link(Link::Retrying(body.text()?)),
            _ => return Err(invalid("reply")),
        };
        if !body.0.is_empty() {
            return Err(invalid("reply length"));
        }
        Ok(Some(message))
    }
}

fn invalid(what: &str) -> Error {
    Error::new(
        ErrorKind::Failed,
        format!("Received an invalid playback {what}."),
    )
}

fn write_header(output: &mut impl Write, tag: u8, size: usize) -> io::Result<()> {
    let size = u32::try_from(size).map_err(io::Error::other)?;
    let mut header = [tag, 0, 0, 0, 0];
    header[1..].copy_from_slice(&size.to_le_bytes());
    output.write_all(&header)
}

fn read_header(input: &mut impl Read) -> Result<Option<(u8, usize)>> {
    let mut header = [0; HEADER_SIZE];
    // A clean end of input before the first byte is not an error.
    if input.read(&mut header[..1])? == 0 {
        return Ok(None);
    }
    input.read_exact(&mut header[1..])?;
    let size = u32::from_le_bytes([header[1], header[2], header[3], header[4]]);
    Ok(Some((header[0], size as usize)))
}

/// Builds a message body.
#[derive(Default)]
struct Body(Vec<u8>);

impl Body {
    fn byte(&mut self, value: u8) {
        self.0.push(value);
    }

    fn length(&mut self, length: usize) {
        // Bodies stay far below u32::MAX because MAX_BODY bounds them.
        self.0.extend((length as u32).to_le_bytes());
    }

    fn text(&mut self, text: &str) {
        self.length(text.len());
        self.0.extend(text.as_bytes());
    }

    fn optional_text(&mut self, text: Option<&str>) {
        match text {
            Some(text) => {
                self.byte(1);
                self.text(text);
            }
            None => self.byte(0),
        }
    }

    fn list<T>(&mut self, items: &[T], mut write: impl FnMut(&mut Self, &T)) {
        self.length(items.len());
        for item in items {
            write(self, item);
        }
    }

    fn finish(self) -> Vec<u8> {
        self.0
    }
}

/// Reads a message body.
struct Fields<'a>(&'a [u8]);

impl Fields<'_> {
    fn take(&mut self, size: usize) -> Result<&[u8]> {
        let (value, rest) = self
            .0
            .split_at_checked(size)
            .ok_or_else(|| invalid("reply"))?;
        self.0 = rest;
        Ok(value)
    }

    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn length(&mut self) -> Result<usize> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize)
    }

    fn text(&mut self) -> Result<String> {
        let size = self.length()?;
        String::from_utf8(self.take(size)?.to_vec()).map_err(|_| invalid("text"))
    }

    fn brightness(&mut self) -> Result<u8> {
        match self.byte()? {
            level @ 0..=100 => Ok(level),
            _ => Err(invalid("brightness")),
        }
    }

    fn optional_key(&mut self) -> Result<Option<String>> {
        match self.byte()? {
            0 => Ok(None),
            1 => {
                let key = self.text()?;
                if !device::valid_display_key(&key) {
                    return Err(invalid("display key"));
                }
                Ok(Some(key))
            }
            _ => Err(invalid("display key")),
        }
    }

    fn list<T>(&mut self, mut read: impl FnMut(&mut Self) -> Result<T>) -> Result<Vec<T>> {
        let count = self.length()?;
        // Every item takes at least four bytes, which bounds the allocation.
        if count > self.0.len() / 4 {
            return Err(invalid("list length"));
        }
        (0..count).map(|_| read(self)).collect()
    }
}

#[cfg(test)]
#[path = "../../tests/unit/ipc.rs"]
mod tests;
