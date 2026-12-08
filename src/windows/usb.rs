//! TRYX displays on the Windows USB printer class driver (usbprint.sys).

use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_Get_Device_Interface_List_SizeW,
    CM_Get_Device_Interface_ListW, CR_BUFFER_SMALL, CR_SUCCESS,
};
use windows_sys::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_SHARING_VIOLATION, GENERIC_READ,
    GENERIC_WRITE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAG_OVERLAPPED, OPEN_EXISTING};
use windows_sys::Win32::System::Threading::{
    CreateEventW, EVENT_MODIFY_STATE, OpenEventW, SYNCHRONIZATION_SYNCHRONIZE, SetEvent,
    WaitForSingleObject,
};
use windows_sys::core::{GUID, w};

pub(crate) use super::usb_diagnostics::descriptor_failed_on_display_port;

use super::overlapped::{Event, Operation, wait_any};
use crate::device::{Found, FrameSink, Transport};
use crate::error::{Context, Error, Result};

/// Device interface class of USB printer-class functions (usbprint.sys).
const GUID_DEVINTERFACE_USBPRINT: GUID = GUID::from_u128(0x28d78fad_5a12_11d1_ae5b_0000f803a8c2);
/// Lowercase interface path prefix of every TRYX USB function.
const TRYX_INTERFACE_PREFIX: &str = r"\\?\usb#vid_391a&pid_";
const READ_SIZE: usize = 16 * 1024;
const EMPTY_READ_MIN: Duration = Duration::from_millis(20);
const EMPTY_READ_MAX: Duration = Duration::from_millis(200);
const HANDOFF_TIMEOUT: Duration = Duration::from_secs(8);

/// NUL-terminated interface path for `CreateFileW`.
pub(crate) type Address = Vec<u16>;

/// Whether `key` has the form of a TRYX interface path.
pub(crate) fn valid_key(key: &str) -> bool {
    key.starts_with(TRYX_INTERFACE_PREFIX)
}

/// Connected TRYX printer-class interfaces.
pub(crate) fn interfaces() -> Result<Vec<Found>> {
    Ok(printer_interfaces()?
        .into_iter()
        .filter_map(|path| {
            let key = String::from_utf16(path.strip_suffix(&[0])?)
                .ok()?
                .to_ascii_lowercase();
            let product_id = key
                .strip_prefix(TRYX_INTERFACE_PREFIX)?
                .split(['#', '&'])
                .next()?
                .to_owned();
            Some(Found {
                product_id,
                key,
                address: path,
            })
        })
        .collect())
}

fn printer_interfaces() -> Result<Vec<Vec<u16>>> {
    // A device can arrive between the size query and the list query.
    for _ in 0..3 {
        let mut size = 0;
        // The size counts UTF-16 code units, including the final NUL.
        let result = unsafe {
            CM_Get_Device_Interface_List_SizeW(
                &mut size,
                &GUID_DEVINTERFACE_USBPRINT,
                std::ptr::null(),
                CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
            )
        };
        if result != CR_SUCCESS {
            return Err(
                format!("Configuration Manager size query failed (0x{result:08x}).").into(),
            );
        }
        if size == 0 {
            return Ok(Vec::new());
        }
        let mut buffer = vec![0_u16; size as usize];
        let result = unsafe {
            CM_Get_Device_Interface_ListW(
                &GUID_DEVINTERFACE_USBPRINT,
                std::ptr::null(),
                buffer.as_mut_ptr(),
                size,
                CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
            )
        };
        match result {
            CR_SUCCESS => {
                return Ok(buffer
                    .split(|&unit| unit == 0)
                    .take_while(|path| !path.is_empty())
                    .map(|path| path.iter().copied().chain([0]).collect())
                    .collect());
            }
            CR_BUFFER_SMALL => {}
            _ => {
                return Err(
                    format!("Configuration Manager list query failed (0x{result:08x}).").into(),
                );
            }
        }
    }
    Err("The USB interface list kept changing during discovery. Try again.".into())
}

/// Opens an interface for exclusive overlapped access.
pub(crate) fn open(address: &Address) -> Result<Arc<dyn Transport>> {
    let handle = unsafe {
        CreateFileW(
            address.as_ptr(),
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
    Ok(Arc::new(Device(Arc::new(unsafe {
        OwnedHandle::from_raw_handle(handle)
    }))))
}

/// An interface handle opened with `FILE_FLAG_OVERLAPPED`.
pub(crate) struct Device(pub(crate) Arc<OwnedHandle>);

impl Transport for Device {
    fn write(&self, frame: &[u8], deadline: Instant) -> Result<()> {
        let mut output = Operation::new(&self.0, frame.to_vec())?;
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

    fn start_reader(self: Arc<Self>, sink: FrameSink) -> Result<Box<dyn Send>> {
        Ok(Box::new(Reader::start(&self.0, sink)?))
    }
}

/// Keeps one bulk IN read pending for as long as the session is open. The
/// thread re-arms the read right after every completion.
struct Reader {
    stop: Event,
    thread: Option<JoinHandle<()>>,
}

impl Reader {
    fn start(device: &Arc<OwnedHandle>, mut sink: FrameSink) -> io::Result<Self> {
        let stop = Event::new()?;
        let signal = stop.try_clone()?;
        let device = Arc::clone(device);
        // The operation holds raw handles, so the thread creates its own.
        let thread = std::thread::Builder::new()
            .name("tryx-usb-reader".into())
            .spawn(move || match Operation::new(&device, vec![0; READ_SIZE]) {
                Ok(input) => read_until_stopped(input, &signal, &mut sink),
                Err(error) => {
                    sink(Err(
                        Error::from(error).context("Could not prepare a USB read.")
                    ));
                }
            })?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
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

fn next_empty_read_delay(delay: Duration) -> Duration {
    (delay * 2).min(EMPTY_READ_MAX)
}

fn read_until_stopped(mut input: Operation, stop: &Event, sink: &mut FrameSink) {
    let mut empty_delay = EMPTY_READ_MIN;
    loop {
        if let Err(error) = input.start_read() {
            sink(Err(
                Error::from(error).context("USB read submission failed.")
            ));
            return;
        }
        // Dropping `input` on return cancels the pending read and waits for
        // the driver to release it.
        match wait_any(&[input.completion(), stop.handle()], None) {
            Ok(Some(0)) => {}
            Ok(_) => return,
            Err(error) => {
                sink(Err(Error::from(error).context("USB read wait failed.")));
                return;
            }
        }
        let count = match input.finish(Instant::now()) {
            Ok(count) => count,
            Err(error) => {
                sink(Err(Error::from(error).context("USB read failed.")));
                return;
            }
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
        if !sink(Ok(&input.buffer[..count])) {
            return;
        }
    }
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

#[cfg(test)]
#[path = "../../tests/unit/usb_windows.rs"]
mod tests;
