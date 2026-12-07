use crate::playback::media::Format;
use crate::playback::protocol::{DeviceInfo, MAX_PAYLOAD, Query, fields, request, response_body};
use std::ffi::c_void;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::ptr;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const QUERY_TIMEOUT: Duration = Duration::from_secs(3);
const DISCOVERY_BUDGET: Duration = Duration::from_secs(8);
const MAX_CANDIDATES: usize = 8;
pub const MAX_DISPLAY_KEY: usize = 370;
pub const TRANSFER_TIMEOUT: &str = "USB transfer timed out";
const FRAME_HEADER: usize = 8;
const READ_SIZE: usize = 16 * 1024;
const EMPTY_READ_RETRY: Duration = Duration::from_millis(20);
const ERROR_IO_PENDING: i32 = 997;
const WAIT_TIMEOUT: i32 = 258;

#[repr(C)]
struct Overlapped {
    internal: usize,
    internal_high: usize,
    offset: u32,
    offset_high: u32,
    event: RawHandle,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateFileW(
        path: *const u16,
        access: u32,
        share: u32,
        security: *const c_void,
        disposition: u32,
        flags: u32,
        template: RawHandle,
    ) -> RawHandle;
    fn CreateEventW(
        security: *const c_void,
        manual_reset: i32,
        initial: i32,
        name: *const u16,
    ) -> RawHandle;
    fn OpenEventW(access: u32, inherit: i32, name: *const u16) -> RawHandle;
    fn SetEvent(event: RawHandle) -> i32;
    fn WaitForSingleObject(handle: RawHandle, milliseconds: u32) -> u32;
    fn ReadFile(
        handle: RawHandle,
        buffer: *mut u8,
        size: u32,
        count: *mut u32,
        op: *mut Overlapped,
    ) -> i32;
    fn WriteFile(
        handle: RawHandle,
        buffer: *const u8,
        size: u32,
        count: *mut u32,
        op: *mut Overlapped,
    ) -> i32;
    fn GetOverlappedResultEx(
        handle: RawHandle,
        op: *mut Overlapped,
        count: *mut u32,
        ms: u32,
        alertable: i32,
    ) -> i32;
    fn GetOverlappedResult(
        handle: RawHandle,
        op: *mut Overlapped,
        count: *mut u32,
        wait: i32,
    ) -> i32;
    fn CancelIoEx(handle: RawHandle, op: *mut Overlapped) -> i32;
}

pub struct PlaybackStop(OwnedHandle);

impl PlaybackStop {
    fn name() -> Vec<u16> {
        "Local\\RustyKanali-PASE-PlaybackStop"
            .encode_utf16()
            .chain([0])
            .collect()
    }

    pub fn create() -> Result<Self, String> {
        Self::try_create()?.ok_or_else(|| {
            "USB playback is already active. Stop it before opening another file.".into()
        })
    }

    fn try_create() -> Result<Option<Self>, String> {
        let event = unsafe { CreateEventW(ptr::null(), 1, 0, Self::name().as_ptr()) };
        let status = io::Error::last_os_error();
        if event.is_null() {
            return Err(format!("could not create playback stop event: {status}"));
        }
        let event = unsafe { OwnedHandle::from_raw_handle(event) };
        if status.raw_os_error() == Some(183) {
            return Ok(None);
        }
        Ok(Some(Self(event)))
    }

    pub fn take_over() -> Result<Self, String> {
        if let Some(event) = Self::try_create()? {
            return Ok(event);
        }
        Self::handoff()?;
        Self::create()
    }

    pub fn handoff() -> Result<(), String> {
        if !Self::signal()? {
            return Ok(());
        }
        // The previous worker drops the USB handle before releasing its event.
        let deadline = Instant::now() + Duration::from_secs(8);
        while Self::open(0x0010_0000)?.is_some() {
            if Instant::now() >= deadline {
                return Err("The previous playback worker is still releasing the display.".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    }

    pub fn request_stop() -> Result<(), String> {
        if Self::signal()? {
            Ok(())
        } else {
            Err("No background playback is running.".into())
        }
    }

    pub fn is_active() -> bool {
        Self::open(0x0010_0000).is_ok_and(|event| event.is_some())
    }

    fn open(access: u32) -> Result<Option<OwnedHandle>, String> {
        let event = unsafe { OpenEventW(access, 0, Self::name().as_ptr()) };
        if event.is_null() {
            let error = io::Error::last_os_error();
            return if error.raw_os_error() == Some(2) {
                Ok(None)
            } else {
                Err(format!("could not open playback stop event: {error}"))
            };
        }
        Ok(Some(unsafe { OwnedHandle::from_raw_handle(event) }))
    }

    fn signal() -> Result<bool, String> {
        let Some(event) = Self::open(2)? else {
            return Ok(false);
        };
        if unsafe { SetEvent(event.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error().to_string());
        }
        Ok(true)
    }

    pub fn requested(&self) -> bool {
        unsafe { WaitForSingleObject(self.0.as_raw_handle(), 0) == 0 }
    }
}

// The buffer and OVERLAPPED live until completion, including after cancellation.
struct Operation {
    device: Arc<OwnedHandle>,
    _event: OwnedHandle,
    state: Box<Overlapped>,
    buffer: Vec<u8>,
    pending: bool,
}

impl Operation {
    fn new(device: &Arc<OwnedHandle>, buffer: Vec<u8>) -> io::Result<Self> {
        let event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        if event.is_null() {
            return Err(io::Error::last_os_error());
        }
        let event = unsafe { OwnedHandle::from_raw_handle(event) };
        let state = Box::new(Overlapped {
            internal: 0,
            internal_high: 0,
            offset: 0,
            offset_high: 0,
            event: event.as_raw_handle(),
        });
        Ok(Self {
            device: Arc::clone(device),
            _event: event,
            state,
            buffer,
            pending: false,
        })
    }

    fn start(&mut self, read: bool) -> io::Result<()> {
        let handle = self.device.as_raw_handle();
        let size = self.buffer.len() as u32;
        let result = unsafe {
            if read {
                ReadFile(
                    handle,
                    self.buffer.as_mut_ptr(),
                    size,
                    ptr::null_mut(),
                    &mut *self.state,
                )
            } else {
                WriteFile(
                    handle,
                    self.buffer.as_ptr(),
                    size,
                    ptr::null_mut(),
                    &mut *self.state,
                )
            }
        };
        if result == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_IO_PENDING) {
                return Err(error);
            }
            self.pending = true;
        }
        Ok(())
    }

    fn finish(&mut self, deadline: Instant) -> io::Result<usize> {
        let ms = deadline
            .saturating_duration_since(Instant::now())
            .as_millis() as u32;
        let mut count = 0;
        let result = unsafe {
            GetOverlappedResultEx(
                self.device.as_raw_handle(),
                &mut *self.state,
                &mut count,
                ms,
                0,
            )
        };
        if result == 0 {
            let error = io::Error::last_os_error();
            if matches!(error.raw_os_error(), Some(WAIT_TIMEOUT | 996)) {
                return Err(io::Error::new(io::ErrorKind::TimedOut, TRANSFER_TIMEOUT));
            }
            // Keep the completion guard armed for unexpected wait failures.
            return Err(error);
        }
        self.pending = false;
        Ok(count as usize)
    }
}

impl Drop for Operation {
    fn drop(&mut self) {
        if self.pending {
            let mut count = 0;
            unsafe {
                CancelIoEx(self.device.as_raw_handle(), &mut *self.state);
                GetOverlappedResult(self.device.as_raw_handle(), &mut *self.state, &mut count, 1);
            }
        }
    }
}

pub struct Session {
    device: Arc<OwnedHandle>,
    input: Option<Operation>,
    buffer: Vec<u8>,
    track: u64,
    pub id: &'static str,
    pub key: String,
    pub format: Format,
    pub info: DeviceInfo,
    ping: Option<bool>,
}

impl Session {
    pub fn open() -> Result<Self, String> {
        let selection =
            crate::settings::preferred_display(false).map_err(|error| error.to_string())?;
        Self::open_selected(selection.as_deref())
    }

    pub fn open_selected(selection: Option<&str>) -> Result<Self, String> {
        let candidates = display_candidates(selection)?;
        let timeout = probe_timeout(candidates.len());
        unique_verified(candidates.into_iter().map(|(id, format, path, key)| {
            Self::open_candidate(id, format, &path, key, timeout).map_err(|error| {
                format!(
                    "Could not verify TRYX USB ID 391A:{}: {error}",
                    id.to_ascii_uppercase()
                )
            })
        }))
    }

    fn open_candidate(
        id: &'static str,
        format: Format,
        path: &[u16],
        key: String,
        timeout: Duration,
    ) -> Result<Self, String> {
        // GENERIC_READ | GENERIC_WRITE, exclusive, OPEN_EXISTING, FILE_FLAG_OVERLAPPED.
        let handle = unsafe {
            CreateFileW(
                path.as_ptr(),
                0xc0000000,
                0,
                ptr::null(),
                3,
                0x40000000,
                ptr::null_mut(),
            )
        };
        if handle as isize == -1 {
            let error = io::Error::last_os_error();
            let hint = if error.raw_os_error() == Some(32) {
                " Close KANALI completely if it is running, then retry."
            } else {
                ""
            };
            return Err(format!(
                "opening USB printer interface failed: {error}.{hint}"
            ));
        }
        let device = Arc::new(unsafe { OwnedHandle::from_raw_handle(handle) });
        let track = (SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos() as u64)
            .max(1);
        let mut session = Self {
            device,
            input: None,
            buffer: Vec::new(),
            track,
            id,
            key,
            format,
            info: DeviceInfo::default(),
            ping: None,
        };
        let track = session.next_track();
        let info =
            session.exchange_optional(Query::DeviceInfo.request(track), timeout, |payload| {
                verify_device_reply(id, track, payload)
            })?;
        session.info = match info {
            Some(info) => info,
            None => {
                // Some firmware answers the system query even when DeviceInfo is silent.
                let track = session.next_track();
                session
                    .exchange_optional(request(1, track, 102, b"\x0a\x02NA"), timeout, |payload| {
                        verify_system_reply(id, format, track, payload)
                    })?
                    .ok_or("The device did not answer the TRYX identity queries.")?
            }
        };
        Ok(session)
    }

    pub fn next_track(&mut self) -> u64 {
        self.track = self.track.wrapping_add(1).max(1);
        self.track
    }

    pub fn inspect() -> Result<(), String> {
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
            .map_err(|error| format!("{}: {error}", query.name()))?;
        println!("{}", query.name());
        for line in lines {
            println!("  {line}");
        }
        Ok(())
    }

    pub fn write(&self, frame: Vec<u8>) -> Result<(), String> {
        let deadline = Instant::now() + QUERY_TIMEOUT;
        send(
            &mut Operation::new(&self.device, frame).map_err(|e| e.to_string())?,
            deadline,
        )
    }

    fn take_input(&mut self) -> Result<Operation, String> {
        if let Some(input) = self.input.take() {
            return Ok(input);
        }
        let mut input =
            Operation::new(&self.device, vec![0; READ_SIZE]).map_err(|e| e.to_string())?;
        start_read(&mut input)?;
        Ok(input)
    }

    pub fn keepalive(
        &mut self,
        seconds: Option<u32>,
        pause_seconds: u32,
        mut stopped: impl FnMut() -> bool,
        mut heartbeat: impl FnMut(),
    ) -> Result<(), String> {
        use crate::playback::media;
        if self.ping.is_none() {
            heartbeat();
            let auto =
                self.format == Format::Turris && media::automatic_keepalive(self).unwrap_or(false);
            self.ping = Some(!auto);
        }
        let mut ping = self.ping.unwrap_or(true);
        let frame = crate::playback::protocol::request(0, 0, 10, b"\x0a\x06hello?");
        let stop = seconds.map(|seconds| Instant::now() + Duration::from_secs(u64::from(seconds)));
        let close = stop.map(|stop| stop + Duration::from_secs(u64::from(pause_seconds)));
        let continuous = self.format == Format::Panorama;
        let mut input = self.take_input()?;
        match seconds {
            Some(seconds) => {
                crate::desktop::notice(format_args!("USB Ping only for {seconds} seconds"))
            }
            None => crate::desktop::notice(format_args!("USB Ping active until stopped")),
        }
        let mut sent = 0_u64;
        let mut paused = false;
        while close.is_none_or(|close| Instant::now() < close) && !stopped() {
            heartbeat();
            let now = Instant::now();
            let mut tick = now + Duration::from_secs(2);
            if stop.is_none_or(|stop| now < stop) {
                tick = stop.map_or(tick, |stop| tick.min(stop));
                if ping {
                    self.write(frame.clone())
                        .map_err(|e| format!("keepalive Ping write: {e}"))?;
                    sent += 1;
                }
            } else if !paused {
                println!(
                    "USB Ping paused for {pause_seconds} seconds; handle and receive loop remain open"
                );
                paused = true;
            }
            let tick = close.map_or(tick, |close| tick.min(close));
            let mut received = 0;
            while Instant::now() < tick {
                match input.finish(tick) {
                    Ok(count) if (1..=input.buffer.len()).contains(&count) => {
                        received += count;
                        if received > MAX_PAYLOAD {
                            return Err("keepalive received too much data".into());
                        }
                        self.buffer.extend_from_slice(&input.buffer[..count]);
                        start_read(&mut input)?;
                        while let Some(size) = complete_frame_size(&self.buffer)? {
                            let response = crate::playback::protocol::check_periodic_response(
                                &self.buffer[FRAME_HEADER..size],
                            )?;
                            if !response {
                                if self.format != Format::Turris {
                                    return Err("device reported an error during keepalive".into());
                                }
                                ping = false;
                                self.ping = Some(false);
                            }
                            self.buffer.drain(..size);
                        }
                    }
                    Ok(0) if continuous => {
                        std::thread::sleep(
                            EMPTY_READ_RETRY.min(tick.saturating_duration_since(Instant::now())),
                        );
                        start_read(&mut input)?;
                    }
                    Ok(_) => return Err("keepalive received an invalid read length".into()),
                    Err(error) if error.kind() == io::ErrorKind::TimedOut => {
                        // Win32 waits use whole milliseconds. Honor the tick
                        // deadline if the wait rounded down and returned early.
                        std::thread::sleep(tick.saturating_duration_since(Instant::now()));
                        break;
                    }
                    Err(error) => return Err(format!("keepalive read: {error}")),
                }
            }
        }
        self.input = continuous.then_some(input);
        crate::desktop::notice(format_args!(
            "Keepalive stopped after {sent} USB Ping writes"
        ));
        Ok(())
    }

    pub fn exchange<T>(
        &mut self,
        frame: Vec<u8>,
        parse: impl FnMut(&[u8]) -> Result<Option<T>, String>,
    ) -> Result<T, String> {
        self.exchange_with_timeout(frame, QUERY_TIMEOUT, false, parse)?
            .ok_or_else(|| "USB response deadline expired.".into())
    }

    pub fn exchange_optional<T>(
        &mut self,
        frame: Vec<u8>,
        timeout: Duration,
        parse: impl FnMut(&[u8]) -> Result<Option<T>, String>,
    ) -> Result<Option<T>, String> {
        self.exchange_with_timeout(frame, timeout, true, parse)
    }

    fn exchange_with_timeout<T>(
        &mut self,
        frame: Vec<u8>,
        timeout: Duration,
        allow_silence: bool,
        mut parse: impl FnMut(&[u8]) -> Result<Option<T>, String>,
    ) -> Result<Option<T>, String> {
        let continuous = self.format == Format::Panorama;
        let deadline = Instant::now() + timeout;
        let mut input = self.take_input()?;
        let buffer = &mut self.buffer;
        let mut output = Operation::new(&self.device, frame).map_err(|e| e.to_string())?;
        send(&mut output, deadline)?;
        let written = output.buffer.len();

        let mut received = 0;
        loop {
            let count = match input.finish(deadline) {
                Ok(count) => count,
                Err(error) => {
                    if error.kind() == io::ErrorKind::TimedOut {
                        self.input = continuous.then_some(input);
                        if allow_silence && buffer.is_empty() {
                            return Ok(None);
                        }
                    }
                    return Err(format!(
                        "ReadFile completion failed after writing {written} bytes and receiving {received}: {error}"
                    ));
                }
            };
            if count > input.buffer.len() || (count == 0 && !continuous) {
                return Err(format!("unexpected USB read length {count}"));
            }
            received += count;
            if received > 2 * MAX_PAYLOAD {
                return Err("USB response exceeded the transaction byte limit".into());
            }
            buffer.extend_from_slice(&input.buffer[..count]);
            if continuous {
                if count == 0 {
                    std::thread::sleep(
                        EMPTY_READ_RETRY.min(deadline.saturating_duration_since(Instant::now())),
                    );
                }
                // Panorama firmware can lose the USB link when polling stops between requests.
                start_read(&mut input)?;
            }
            while let Some(frame_size) = complete_frame_size(buffer)? {
                let result = parse(&buffer[FRAME_HEADER..frame_size])?;
                buffer.drain(..frame_size);
                if let Some(lines) = result {
                    self.input = continuous.then_some(input);
                    return Ok(Some(lines));
                }
            }

            if Instant::now() >= deadline {
                self.input = continuous.then_some(input);
                if allow_silence && buffer.is_empty() {
                    return Ok(None);
                }
                return Err(format!(
                    "response deadline expired after receiving {received} bytes"
                ));
            }
            if !continuous {
                start_read(&mut input)?;
            }
        }
    }
}

type DisplayCandidate = (&'static str, Format, Vec<u16>, String);

fn display_candidates(selection: Option<&str>) -> Result<Vec<DisplayCandidate>, String> {
    let interfaces = super::display_interfaces()?;
    if interfaces.is_empty() && super::usb_diagnostics::descriptor_failed_on_display_port() {
        return Err(super::DESCRIPTOR_FAILURE.into());
    }
    let mut candidates: Vec<_> = interfaces
        .into_iter()
        .filter_map(|(id, _, format, path)| {
            let key = String::from_utf16(path.strip_suffix(&[0])?)
                .ok()?
                .to_ascii_lowercase();
            (valid_display_key(&key) && selection.is_none_or(|selected| selected == key))
                .then_some((id, format, path, key))
        })
        .collect();
    candidates.sort_unstable_by(|a, b| a.3.cmp(&b.3));
    candidates.dedup_by(|a, b| a.3 == b.3);
    if candidates.len() > MAX_CANDIDATES {
        return Err(
            "Too many matching USB interfaces to verify the connected TRYX displays.".into(),
        );
    }
    if candidates.is_empty() && selection.is_some() {
        return Err("The selected TRYX display is disconnected.".into());
    }
    Ok(candidates)
}

fn probe_timeout(count: usize) -> Duration {
    QUERY_TIMEOUT.min(DISCOVERY_BUDGET / (2 * count.max(1)) as u32)
}

pub fn valid_display_key(key: &str) -> bool {
    key.len() <= MAX_DISPLAY_KEY
        && key.starts_with(r"\\?\usb#vid_391a&pid_")
        && !key.contains(['\0', '\t', '\r', '\n', '"'])
}

pub struct VerifiedDisplay {
    pub id: String,
    pub key: String,
}

pub fn list_verified(active: Option<&str>, selected: Option<&str>) -> Result<String, String> {
    let candidates = display_candidates(None)?;
    let timeout = probe_timeout(candidates.len());
    let mut list = selected.unwrap_or("").to_owned();
    list.push('\t');
    list.push_str(active.unwrap_or(""));
    for (id, format, path, key) in candidates {
        let verified = active.is_some_and(|active| active == key)
            || Session::open_candidate(id, format, &path, key.clone(), timeout).is_ok();
        if verified {
            list.push('\t');
            list.push_str(id);
            list.push('\t');
            list.push_str(&key);
        }
    }
    Ok(list)
}

fn unique_verified<T>(candidates: impl Iterator<Item = Result<T, String>>) -> Result<T, String> {
    let mut verified = None;
    let mut first_error = None;
    for candidate in candidates {
        match candidate {
            Ok(device) if verified.is_none() => verified = Some(device),
            Ok(_) => return Err(
                "More than one TRYX display was verified. Select a playback display in Settings."
                    .into(),
            ),
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    verified.ok_or_else(|| {
        first_error.unwrap_or_else(|| "No recognized TRYX display connected.".into())
    })
}

fn verify_device_reply(id: &str, track: u64, payload: &[u8]) -> Result<Option<DeviceInfo>, String> {
    let Some(body) = response_body(payload, track, 500, false)? else {
        return Ok(None);
    };
    let info = DeviceInfo::read(body)?;
    if !super::matches_product(id, info.product()) {
        return Err("The reported TRYX product does not match this USB ID.".into());
    }
    Ok(Some(info))
}

fn verify_system_reply(
    id: &str,
    format: Format,
    track: u64,
    payload: &[u8],
) -> Result<Option<DeviceInfo>, String> {
    let Some(body) = response_body(payload, track, 502, false)? else {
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
    let (width, height) = format.dimensions();
    if !super::matches_product(id, product) || size != (u64::from(width), u64::from(height)) {
        return Err("The reported TRYX product or screen size does not match this USB ID.".into());
    }
    Ok(Some(DeviceInfo::from_product(product)))
}

#[cfg(test)]
#[path = "../../tests/unit/usbprint.rs"]
mod tests;

fn start_read(input: &mut Operation) -> Result<(), String> {
    input
        .start(true)
        .map_err(|e| format!("ReadFile submission failed: {e}"))
}

fn send(output: &mut Operation, deadline: Instant) -> Result<(), String> {
    output
        .start(false)
        .map_err(|e| format!("WriteFile submission failed: {e}"))?;
    let written = output
        .finish(deadline)
        .map_err(|e| format!("WriteFile completion failed: {e}"))?;
    if written != output.buffer.len() {
        return Err(format!(
            "incomplete request write ({written}/{} bytes)",
            output.buffer.len()
        ));
    }
    Ok(())
}

fn complete_frame_size(buffer: &[u8]) -> Result<Option<usize>, String> {
    if buffer.len() < FRAME_HEADER {
        return Ok(None);
    }
    if &buffer[..4] != b"TRYX" {
        return Err("invalid TRYX frame magic".into());
    }
    let payload_size = u32::from_le_bytes(buffer[4..8].try_into().unwrap()) as usize;
    if payload_size == 0 || payload_size > MAX_PAYLOAD {
        return Err(format!("invalid TRYX payload size {payload_size}"));
    }
    let size = FRAME_HEADER + payload_size;
    Ok((buffer.len() >= size).then_some(size))
}
