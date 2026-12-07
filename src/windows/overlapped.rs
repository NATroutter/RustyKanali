//! Events and overlapped (asynchronous) I/O on Windows handles.

use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    ERROR_IO_INCOMPLETE, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, HANDLE, WAIT_FAILED,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
use windows_sys::Win32::System::IO::{
    CancelIoEx, GetOverlappedResult, GetOverlappedResultEx, OVERLAPPED,
};
use windows_sys::Win32::System::Pipes::ConnectNamedPipe;
use windows_sys::Win32::System::Threading::{
    CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};

/// Converts a timeout to the millisecond argument of the Win32 wait functions.
fn milliseconds(timeout: Option<Duration>) -> u32 {
    timeout.map_or(INFINITE, |timeout| {
        u32::try_from(timeout.as_millis()).map_or(INFINITE - 1, |ms| ms.min(INFINITE - 1))
    })
}

/// An unnamed manual-reset event.
pub struct Event(OwnedHandle);

impl Event {
    pub fn new() -> io::Result<Self> {
        let handle = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(handle) }))
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        self.0.try_clone().map(Self)
    }

    pub fn set(&self) {
        unsafe { SetEvent(self.handle()) };
    }

    /// Waits until the event is set. Returns false on timeout.
    pub fn wait(&self, timeout: Duration) -> bool {
        unsafe { WaitForSingleObject(self.handle(), milliseconds(Some(timeout))) == WAIT_OBJECT_0 }
    }

    pub fn handle(&self) -> HANDLE {
        self.0.as_raw_handle()
    }
}

/// Waits until one of the handles is signaled and returns its index.
/// `Ok(None)` means the timeout passed first.
pub fn wait_any(handles: &[HANDLE], timeout: Option<Duration>) -> io::Result<Option<usize>> {
    let count = u32::try_from(handles.len()).map_err(io::Error::other)?;
    let result =
        unsafe { WaitForMultipleObjects(count, handles.as_ptr(), 0, milliseconds(timeout)) };
    match result {
        WAIT_TIMEOUT => Ok(None),
        WAIT_FAILED => Err(io::Error::last_os_error()),
        signaled if signaled.wrapping_sub(WAIT_OBJECT_0) < count => {
            Ok(Some((signaled - WAIT_OBJECT_0) as usize))
        }
        other => Err(io::Error::other(format!(
            "Unexpected wait result {other:#x}."
        ))),
    }
}

/// One overlapped read or write.
///
/// The buffer and the OVERLAPPED block must stay in place until the driver
/// completes the request, even after cancellation. Dropping a pending
/// operation therefore cancels it and waits for the completion.
pub struct Operation {
    device: Arc<OwnedHandle>,
    event: Event,
    state: Box<OVERLAPPED>,
    pub buffer: Vec<u8>,
    pending: bool,
}

impl Operation {
    pub fn new(device: &Arc<OwnedHandle>, buffer: Vec<u8>) -> io::Result<Self> {
        let event = Event::new()?;
        let mut state = Box::new(OVERLAPPED::default());
        state.hEvent = event.handle();
        Ok(Self {
            device: Arc::clone(device),
            event,
            state,
            buffer,
            pending: false,
        })
    }

    /// The event that is set when the operation completes.
    pub fn completion(&self) -> HANDLE {
        self.event.handle()
    }

    pub fn start_read(&mut self) -> io::Result<()> {
        let size = u32::try_from(self.buffer.len()).map_err(io::Error::other)?;
        let device = self.device.as_raw_handle();
        let started = unsafe {
            ReadFile(
                device,
                self.buffer.as_mut_ptr(),
                size,
                ptr::null_mut(),
                &mut *self.state,
            )
        };
        self.started(started)
    }

    pub fn start_write(&mut self) -> io::Result<()> {
        let size = u32::try_from(self.buffer.len()).map_err(io::Error::other)?;
        let device = self.device.as_raw_handle();
        let started = unsafe {
            WriteFile(
                device,
                self.buffer.as_ptr(),
                size,
                ptr::null_mut(),
                &mut *self.state,
            )
        };
        self.started(started)
    }

    /// Starts waiting for a client on a named pipe server handle. Returns
    /// true when a client connected before the call, which completes nothing.
    pub fn start_connect(&mut self) -> io::Result<bool> {
        let pipe = self.device.as_raw_handle();
        if unsafe { ConnectNamedPipe(pipe, &mut *self.state) } == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(ERROR_PIPE_CONNECTED as i32) {
                return Ok(true);
            }
            if error.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
                return Err(error);
            }
        }
        self.pending = true;
        Ok(false)
    }

    fn started(&mut self, result: i32) -> io::Result<()> {
        if result == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
                return Err(error);
            }
        }
        // An immediate completion also posts to the OVERLAPPED block, so the
        // result is always collected through `finish`.
        self.pending = true;
        Ok(())
    }

    /// Waits for the started operation and returns the transferred byte count.
    /// A missed deadline returns `io::ErrorKind::TimedOut` and leaves the
    /// operation pending.
    pub fn finish(&mut self, deadline: Instant) -> io::Result<usize> {
        let timeout = deadline.saturating_duration_since(Instant::now());
        let mut count = 0;
        let completed = unsafe {
            GetOverlappedResultEx(
                self.device.as_raw_handle(),
                &*self.state,
                &mut count,
                milliseconds(Some(timeout)),
                0,
            )
        };
        if completed == 0 {
            let error = io::Error::last_os_error();
            let code = error.raw_os_error();
            if code == Some(WAIT_TIMEOUT as i32) || code == Some(ERROR_IO_INCOMPLETE as i32) {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "USB transfer timed out.",
                ));
            }
            // The drop guard stays armed. Cancelling a request that already
            // failed is harmless, and missing a live one is not.
            return Err(error);
        }
        self.pending = false;
        Ok(count as usize)
    }
}

impl Drop for Operation {
    fn drop(&mut self) {
        if self.pending {
            let device = self.device.as_raw_handle();
            let mut count = 0;
            unsafe {
                CancelIoEx(device, &*self.state);
                GetOverlappedResult(device, &*self.state, &mut count, 1);
            }
        }
    }
}
