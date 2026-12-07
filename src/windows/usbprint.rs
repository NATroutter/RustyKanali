//! TRYX displays on the Windows USB printer class driver (usbprint.sys).

use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_SHARING_VIOLATION, GENERIC_READ,
    GENERIC_WRITE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAG_OVERLAPPED, OPEN_EXISTING};
use windows_sys::Win32::System::Threading::{
    CreateEventW, EVENT_MODIFY_STATE, OpenEventW, SYNCHRONIZATION_SYNCHRONIZE, SetEvent,
    WaitForSingleObject,
};
use windows_sys::core::w;

use super::overlapped::{Event, Operation, wait_any};
use super::{DisplayInterface, Model};
use crate::error::{Context, Error, ErrorKind, Result};
use crate::playback::media::Format;
use crate::playback::protocol::{
    DeviceInfo, MAX_PAYLOAD, Query, command, fields, request, response_body,
};

const QUERY_TIMEOUT: Duration = Duration::from_secs(3);
const DISCOVERY_BUDGET: Duration = Duration::from_secs(8);
const MAX_CANDIDATES: usize = 8;
pub const MAX_DISPLAY_KEY: usize = 370;
const FRAME_HEADER: usize = 8;
const READ_SIZE: usize = 16 * 1024;
/// Received frames waiting for a request. Older frames belong to finished
/// transactions, so the reader drops new frames instead of blocking the link.
const FRAME_QUEUE: usize = 256;
const EMPTY_READ_MIN: Duration = Duration::from_millis(20);
const EMPTY_READ_MAX: Duration = Duration::from_millis(200);
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(2);
const HANDOFF_TIMEOUT: Duration = Duration::from_secs(8);

/// The keepalive ping, with the body "hello?".
fn ping_frame() -> Vec<u8> {
    request(0, 0, command::PING, b"\x0a\x06hello?")
}

/// Signals a standalone playback process to release the display.
///
/// The process that holds the USB link owns a named event. Other processes
/// set it to ask for the link, then wait until the owner closes the event.
pub struct PlaybackStop(OwnedHandle);

impl PlaybackStop {
    const NAME: *const u16 = w!("Local\\RustyKanali-PASE-PlaybackStop");

    pub fn create() -> Result<Self> {
        Self::try_create()?.ok_or_else(|| {
            "USB playback is already active. Stop it before opening another file.".into()
        })
    }

    fn try_create() -> Result<Option<Self>> {
        let event = unsafe { CreateEventW(ptr::null(), 1, 0, Self::NAME) };
        let status = io::Error::last_os_error();
        if event.is_null() {
            return Err(Error::from(status).context("Could not create the playback stop event."));
        }
        let event = unsafe { OwnedHandle::from_raw_handle(event) };
        if status.raw_os_error() == Some(ERROR_ALREADY_EXISTS as i32) {
            return Ok(None);
        }
        Ok(Some(Self(event)))
    }

    pub fn take_over() -> Result<Self> {
        if let Some(event) = Self::try_create()? {
            return Ok(event);
        }
        Self::handoff()?;
        Self::create()
    }

    /// Asks the current owner to release the display and waits until it has.
    pub fn handoff() -> Result<()> {
        if !Self::signal()? {
            return Ok(());
        }
        // The owner drops its USB handle before it closes the event.
        let deadline = Instant::now() + HANDOFF_TIMEOUT;
        while Self::open(SYNCHRONIZATION_SYNCHRONIZE)?.is_some() {
            if Instant::now() >= deadline {
                return Err("The previous playback worker is still releasing the display.".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    }

    pub fn request_stop() -> Result<()> {
        if Self::signal()? {
            Ok(())
        } else {
            Err("No background playback is running.".into())
        }
    }

    pub fn is_active() -> bool {
        Self::open(SYNCHRONIZATION_SYNCHRONIZE).is_ok_and(|event| event.is_some())
    }

    fn open(access: u32) -> Result<Option<OwnedHandle>> {
        let event = unsafe { OpenEventW(access, 0, Self::NAME) };
        if event.is_null() {
            let error = io::Error::last_os_error();
            return if error.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) {
                Ok(None)
            } else {
                Err(Error::from(error).context("Could not open the playback stop event."))
            };
        }
        Ok(Some(unsafe { OwnedHandle::from_raw_handle(event) }))
    }

    fn signal() -> Result<bool> {
        let Some(event) = Self::open(EVENT_MODIFY_STATE)? else {
            return Ok(false);
        };
        if unsafe { SetEvent(event.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(true)
    }

    pub fn requested(&self) -> bool {
        unsafe { WaitForSingleObject(self.0.as_raw_handle(), 0) == WAIT_OBJECT_0 }
    }
}

type Received = Result<Vec<u8>>;

/// Splits the USB byte stream into TRYX frame payloads.
#[derive(Default)]
struct FrameReader {
    buffer: Vec<u8>,
}

impl FrameReader {
    fn push(&mut self, bytes: &[u8]) -> Result<Vec<Vec<u8>>> {
        self.buffer.extend_from_slice(bytes);
        let mut frames = Vec::new();
        while let Some(size) = complete_frame_size(&self.buffer)? {
            frames.push(self.buffer[FRAME_HEADER..size].to_vec());
            self.buffer.drain(..size);
        }
        Ok(frames)
    }
}

fn complete_frame_size(buffer: &[u8]) -> Result<Option<usize>> {
    let Some(header) = buffer.first_chunk::<FRAME_HEADER>() else {
        return Ok(None);
    };
    if &header[..4] != b"TRYX" {
        return Err("Invalid TRYX frame magic.".into());
    }
    let payload_size = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
    if payload_size == 0 || payload_size > MAX_PAYLOAD {
        return Err(format!("Invalid TRYX payload size {payload_size}.").into());
    }
    let size = FRAME_HEADER + payload_size;
    Ok((buffer.len() >= size).then_some(size))
}

fn next_empty_read_delay(delay: Duration) -> Duration {
    (delay * 2).min(EMPTY_READ_MAX)
}

/// Keeps one bulk IN read pending for as long as the session is open.
///
/// TRYX Panorama firmware can stop responding on USB, and then fail
/// enumeration with Code 43 until the power supply is switched off, when the
/// host stops polling its bulk IN endpoint. Requests therefore never own the
/// read. This thread re-arms it right after every completion and hands the
/// complete frames to the request side.
struct Reader {
    stop: Event,
    thread: Option<JoinHandle<()>>,
}

impl Reader {
    fn start(device: &Arc<OwnedHandle>) -> io::Result<(Self, Receiver<Received>)> {
        let stop = Event::new()?;
        let signal = stop.try_clone()?;
        let device = Arc::clone(device);
        let (frames, received) = mpsc::sync_channel(FRAME_QUEUE);
        // The operation holds raw handles, so the thread creates its own.
        let thread = std::thread::Builder::new()
            .name("tryx-usb-reader".into())
            .spawn(move || match Operation::new(&device, vec![0; READ_SIZE]) {
                Ok(input) => read_until_stopped(input, &signal, &frames),
                Err(error) => {
                    let error = Error::from(error).context("Could not prepare a USB read.");
                    log::warn!("{error}");
                    let _ = frames.try_send(Err(error));
                }
            })?;
        Ok((
            Self {
                stop,
                thread: Some(thread),
            },
            received,
        ))
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.stop.set();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn read_until_stopped(mut input: Operation, stop: &Event, frames: &SyncSender<Received>) {
    let report = |error: Error| {
        log::warn!("USB reader stopped. {error}");
        let _ = frames.try_send(Err(error));
    };
    let mut stream = FrameReader::default();
    let mut empty_delay = EMPTY_READ_MIN;
    loop {
        if let Err(error) = input.start_read() {
            return report(Error::from(error).context("USB read submission failed."));
        }
        // Dropping `input` on return cancels the pending read and waits for
        // the driver to release it.
        match wait_any(&[input.completion(), stop.handle()], None) {
            Ok(Some(0)) => {}
            Ok(_) => return,
            Err(error) => return report(Error::from(error).context("USB read wait failed.")),
        }
        let count = match input.finish(Instant::now()) {
            Ok(count) => count,
            Err(error) => return report(Error::from(error).context("USB read failed.")),
        };
        if count == 0 {
            // Some drivers complete an empty read at once. Back off so an
            // idle link does not spin, but keep reading.
            if stop.wait(empty_delay) {
                return;
            }
            empty_delay = next_empty_read_delay(empty_delay);
            continue;
        }
        empty_delay = EMPTY_READ_MIN;
        let payloads = match stream.push(&input.buffer[..count]) {
            Ok(payloads) => payloads,
            Err(error) => return report(error.context("USB stream is out of sync.")),
        };
        for payload in payloads {
            match frames.try_send(Ok(payload)) {
                Ok(()) | Err(TrySendError::Full(_)) => {}
                Err(TrySendError::Disconnected(_)) => return,
            }
        }
    }
}

fn send(output: &mut Operation, deadline: Instant) -> Result<()> {
    output
        .start_write()
        .context("USB write submission failed.")?;
    let written = output
        .finish(deadline)
        .context("USB write did not complete.")?;
    if written != output.buffer.len() {
        return Err(format!(
            "Incomplete USB write ({written} of {} bytes).",
            output.buffer.len()
        )
        .into());
    }
    Ok(())
}

pub struct Session {
    // Declared first so the reader stops before the rest of the session drops.
    _reader: Reader,
    frames: Receiver<Received>,
    device: Arc<OwnedHandle>,
    track: u64,
    pub id: &'static str,
    pub key: String,
    pub format: Format,
    pub info: DeviceInfo,
    ping: Option<bool>,
}

impl Session {
    pub fn open() -> Result<Self> {
        let selection = crate::settings::preferred_display(false)?;
        Self::open_selected(selection.as_deref())
    }

    pub fn open_selected(selection: Option<&str>) -> Result<Self> {
        let candidates = display_candidates(selection)?;
        let timeout = probe_timeout(candidates.len());
        unique_verified(candidates.into_iter().map(|candidate| {
            let id = candidate.model.product_id.to_ascii_uppercase();
            Self::open_candidate(candidate, timeout)
                .context(format_args!("Could not verify TRYX USB ID 391A:{id}."))
        }))
    }

    fn open_candidate(candidate: Candidate, timeout: Duration) -> Result<Self> {
        let Candidate { model, path, key } = candidate;
        // Exclusive access: KANALI or another RustyKanali process must not
        // interleave frames with this session.
        let handle = unsafe {
            CreateFileW(
                path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            let error = io::Error::last_os_error();
            let hint = if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) {
                " Close KANALI completely if it is running, then retry."
            } else {
                ""
            };
            return Err(format!("Opening the USB printer interface failed. {error}.{hint}").into());
        }
        let device = unsafe { OwnedHandle::from_raw_handle(handle) };
        let mut session = Self::attach(device, model, key)?;
        let track = session.next_track();
        let info =
            session.exchange_optional(Query::DeviceInfo.request(track), timeout, |payload| {
                verify_device_reply(model, track, payload)
            })?;
        session.info = match info {
            Some(info) => info,
            None => {
                // Some firmware answers the system query even when DeviceInfo is silent.
                let track = session.next_track();
                session
                    .exchange_optional(
                        request(1, track, command::SYSTEM_INFO, b"\x0a\x02NA"),
                        timeout,
                        |payload| verify_system_reply(model, track, payload),
                    )?
                    .ok_or_else(|| {
                        Error::new(
                            ErrorKind::TimedOut,
                            "The device did not answer the TRYX identity queries.",
                        )
                    })?
            }
        };
        log::info!(
            "Verified TRYX display 391A:{} at {}.",
            model.product_id.to_ascii_uppercase(),
            session.key
        );
        Ok(session)
    }

    fn attach(device: OwnedHandle, model: &'static Model, key: String) -> Result<Self> {
        let device = Arc::new(device);
        let (reader, frames) = Reader::start(&device).context("Could not start the USB reader.")?;
        // Seed transaction numbers from the clock so a new session never
        // matches replies that belong to an earlier one.
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|error| error.to_string())?
            .as_nanos() as u64;
        Ok(Self {
            _reader: reader,
            frames,
            device,
            track: seed.max(1),
            id: model.product_id,
            key,
            format: model.format,
            info: DeviceInfo::default(),
            ping: None,
        })
    }

    pub fn next_track(&mut self) -> u64 {
        self.track = self.track.wrapping_add(1).max(1);
        self.track
    }

    pub fn inspect() -> Result<()> {
        let mut session = Self::open()?;
        println!("DeviceInfo");
        for line in session.info.lines() {
            println!("  {line}");
        }
        let query = Query::FileList;
        let track = session.next_track();
        let lines = session
            .exchange(query.request(track), |payload| {
                query.response(payload, track)
            })
            .context(format_args!("{}:", query.name()))?;
        println!("{}", query.name());
        for line in lines {
            println!("  {line}");
        }
        Ok(())
    }

    pub fn write(&self, frame: Vec<u8>) -> Result<()> {
        let mut output = Operation::new(&self.device, frame)?;
        send(&mut output, Instant::now() + QUERY_TIMEOUT)
    }

    /// Waits for the next frame payload. `Ok(None)` means the deadline passed.
    fn receive(&self, deadline: Instant) -> Result<Option<Vec<u8>>> {
        match self
            .frames
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            Ok(Ok(payload)) => Ok(Some(payload)),
            Ok(Err(error)) => Err(error),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err("The USB reader stopped.".into()),
        }
    }

    /// Holds the link and pings the display until `stopped` returns true or
    /// the optional duration ends. `heartbeat` runs on every cycle so a
    /// watchdog can tell a busy link from a hung driver.
    pub fn keepalive(
        &mut self,
        seconds: Option<u32>,
        pause_seconds: u32,
        mut stopped: impl FnMut() -> bool,
        mut heartbeat: impl FnMut(),
    ) -> Result<()> {
        use crate::playback::media;
        if self.ping.is_none() {
            heartbeat();
            let automatic =
                self.format == Format::Turris && media::automatic_keepalive(self).unwrap_or(false);
            self.ping = Some(!automatic);
        }
        let mut ping = self.ping.unwrap_or(true);
        let frame = ping_frame();
        let stop = seconds.map(|seconds| Instant::now() + Duration::from_secs(u64::from(seconds)));
        let close = stop.map(|stop| stop + Duration::from_secs(u64::from(pause_seconds)));
        match seconds {
            Some(seconds) => log::info!("USB Ping only for {seconds} seconds."),
            None => log::debug!("USB Ping active until stopped."),
        }
        let mut sent = 0_u64;
        let mut paused = false;
        while close.is_none_or(|close| Instant::now() < close) && !stopped() {
            heartbeat();
            let now = Instant::now();
            let mut tick = now + KEEPALIVE_INTERVAL;
            if stop.is_none_or(|stop| now < stop) {
                tick = stop.map_or(tick, |stop| tick.min(stop));
                if ping {
                    self.write(frame.clone())
                        .context("Keepalive ping write failed.")?;
                    sent += 1;
                }
            } else if !paused {
                log::info!(
                    "USB Ping paused for {pause_seconds} seconds. The link stays open and keeps reading."
                );
                paused = true;
            }
            let tick = close.map_or(tick, |close| tick.min(close));
            while let Some(payload) = self.receive(tick).context("Keepalive read failed.")? {
                if !crate::playback::protocol::check_periodic_response(&payload)? {
                    if self.format != Format::Turris {
                        return Err("The display reported an error during keepalive.".into());
                    }
                    ping = false;
                    self.ping = Some(false);
                }
            }
        }
        log::debug!("Keepalive stopped after {sent} USB Ping writes.");
        Ok(())
    }

    /// Sends a request and waits for the reply that `parse` accepts.
    pub fn exchange<T, E: Into<Error>>(
        &mut self,
        frame: Vec<u8>,
        parse: impl FnMut(&[u8]) -> Result<Option<T>, E>,
    ) -> Result<T> {
        self.exchange_optional(frame, QUERY_TIMEOUT, parse)?
            .ok_or_else(|| {
                Error::new(
                    ErrorKind::TimedOut,
                    "USB transfer timed out. The display did not answer.",
                )
            })
    }

    /// Like [`Self::exchange`], but returns `Ok(None)` when no matching reply
    /// arrives in time.
    pub fn exchange_optional<T, E: Into<Error>>(
        &mut self,
        frame: Vec<u8>,
        timeout: Duration,
        mut parse: impl FnMut(&[u8]) -> Result<Option<T>, E>,
    ) -> Result<Option<T>> {
        let deadline = Instant::now() + timeout;
        let mut output = Operation::new(&self.device, frame)?;
        send(&mut output, deadline)?;
        // Frames for earlier transactions can still be queued. Their track
        // numbers differ, so the parser skips them.
        let mut skipped = 0;
        while let Some(payload) = self.receive(deadline)? {
            match parse(&payload).map_err(Into::into)? {
                Some(result) => return Ok(Some(result)),
                None => skipped += 1,
            }
        }
        log::debug!("No matching USB reply after {skipped} other frame(s).");
        Ok(None)
    }
}

/// A connected interface that may be a TRYX display.
struct Candidate {
    model: &'static Model,
    path: Vec<u16>,
    key: String,
}

fn display_candidates(selection: Option<&str>) -> Result<Vec<Candidate>> {
    let interfaces = super::display_interfaces()?;
    if interfaces.is_empty() && super::usb_diagnostics::descriptor_failed_on_display_port() {
        return Err(super::display_not_identified());
    }
    let mut candidates: Vec<_> = interfaces
        .into_iter()
        .filter_map(|DisplayInterface { model, path }| {
            let key = String::from_utf16(path.strip_suffix(&[0])?)
                .ok()?
                .to_ascii_lowercase();
            (valid_display_key(&key) && selection.is_none_or(|selected| selected == key))
                .then_some(Candidate { model, path, key })
        })
        .collect();
    candidates.sort_unstable_by(|a, b| a.key.cmp(&b.key));
    candidates.dedup_by(|a, b| a.key == b.key);
    if candidates.len() > MAX_CANDIDATES {
        return Err(
            "Too many matching USB interfaces to verify the connected TRYX displays.".into(),
        );
    }
    if candidates.is_empty() && selection.is_some() {
        return Err(Error::new(
            ErrorKind::NoDisplay,
            "The selected TRYX display is disconnected.",
        ));
    }
    Ok(candidates)
}

fn probe_timeout(count: usize) -> Duration {
    let probes = u32::try_from(2 * count.max(1)).unwrap_or(u32::MAX);
    QUERY_TIMEOUT.min(DISCOVERY_BUDGET / probes)
}

pub fn valid_display_key(key: &str) -> bool {
    key.len() <= MAX_DISPLAY_KEY
        && key.starts_with(super::TRYX_INTERFACE_PREFIX)
        && !key.contains(['\0', '\t', '\r', '\n', '"'])
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedDisplay {
    /// USB product ID.
    pub id: String,
    /// Interface path that identifies this display.
    pub key: String,
}

/// Displays that answered the TRYX identity query.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DisplayList {
    /// The display the user chose, connected or not.
    pub selected: Option<String>,
    /// The display that the playback host holds right now.
    pub active: Option<String>,
    pub verified: Vec<VerifiedDisplay>,
}

impl DisplayList {
    pub fn current(&self) -> Option<&str> {
        self.selected.as_deref().or(self.active.as_deref())
    }
}

/// Probes every connected candidate. The active display is not probed again,
/// because its session already holds the exclusive handle.
pub fn list_verified(active: Option<&str>, selected: Option<&str>) -> Result<DisplayList> {
    let candidates = display_candidates(None)?;
    let timeout = probe_timeout(candidates.len());
    let mut verified: Vec<_> = candidates
        .into_iter()
        .filter_map(|candidate| {
            let display = VerifiedDisplay {
                id: candidate.model.product_id.to_owned(),
                key: candidate.key.clone(),
            };
            let is_active = active.is_some_and(|active| active == candidate.key);
            (is_active || Session::open_candidate(candidate, timeout).is_ok()).then_some(display)
        })
        .collect();
    verified.sort_unstable_by(|a, b| (&a.id, &a.key).cmp(&(&b.id, &b.key)));
    Ok(DisplayList {
        selected: selected.map(str::to_owned),
        active: active.map(str::to_owned),
        verified,
    })
}

fn unique_verified<T>(candidates: impl Iterator<Item = Result<T>>) -> Result<T> {
    let mut verified = None;
    let mut first_error = None;
    for candidate in candidates {
        match candidate {
            Ok(device) if verified.is_none() => verified = Some(device),
            Ok(_) => {
                return Err(
                    "More than one TRYX display was verified. Select a playback display in Settings."
                        .into(),
                );
            }
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    verified.ok_or_else(|| first_error.unwrap_or_else(super::no_display))
}

fn verify_device_reply(model: &Model, track: u64, payload: &[u8]) -> Result<Option<DeviceInfo>> {
    let reply = command::reply(command::DEVICE_INFO);
    let Some(body) = response_body(payload, track, reply, false)? else {
        return Ok(None);
    };
    let info = DeviceInfo::read(body)?;
    if !model.matches_product(info.product()) {
        return Err("The reported TRYX product does not match this USB ID.".into());
    }
    Ok(Some(info))
}

fn verify_system_reply(model: &Model, track: u64, payload: &[u8]) -> Result<Option<DeviceInfo>> {
    let reply = command::reply(command::SYSTEM_INFO);
    let Some(body) = response_body(payload, track, reply, false)? else {
        return Ok(None);
    };
    let mut product = "";
    let mut size = (0, 0);
    fields(body, |field, value| {
        match field {
            1 => product = value.string()?,
            12 => fields(value.bytes()?, |field, value| {
                match field {
                    1 => size.0 = value.integer()?,
                    2 => size.1 = value.integer()?,
                    _ => {}
                }
                Ok(())
            })?,
            _ => {}
        }
        Ok(())
    })?;
    let (width, height) = model.format.dimensions();
    if !model.matches_product(product) || size != (u64::from(width), u64::from(height)) {
        return Err("The reported TRYX product or screen size does not match this USB ID.".into());
    }
    Ok(Some(DeviceInfo::from_product(product)))
}

#[cfg(test)]
#[path = "../../tests/unit/usbprint.rs"]
mod tests;
