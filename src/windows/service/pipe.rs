//! The local named pipe between the desktop and the Windows service.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_NO_DATA, ERROR_PIPE_BUSY, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_READ_ATTRIBUTES,
    FILE_READ_DATA, FILE_WRITE_DATA, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION,
    SECURITY_SQOS_PRESENT, SYNCHRONIZE,
};
use windows_sys::Win32::System::Pipes::{
    CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeServerProcessId, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};

use crate::error::{Context, Error, Result};
use crate::service::ipc::{Message, Request, Response};
use crate::windows::overlapped::{Event, Operation, wait_any};
use crate::windows::security::SecurityDescriptor;
use crate::windows::wide;

/// The version suffix changes whenever the message encoding changes.
pub const PIPE_NAME: &str = r"\\.\pipe\RustyKanali.Playback.v4";
/// Access that interactive users get: enough to exchange bytes, but not to
/// create another pipe instance.
const CLIENT_ACCESS: u32 = SYNCHRONIZE | FILE_READ_DATA | FILE_WRITE_DATA | FILE_READ_ATTRIBUTES;
const OUTPUT_BUFFER: u32 = 64 * 1024;
const INPUT_BUFFER: u32 = 64 * 1024;
const READ_CHUNK: usize = 64 * 1024;
/// Time for a client to send a whole request, media included.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Time for a client to read the reply and acknowledge it.
const REPLY_TIMEOUT: Duration = Duration::from_secs(2);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// The byte a client sends after it has read the whole reply.
const ACKNOWLEDGE: u8 = 0;

fn pipe_sddl() -> String {
    // SYSTEM, LocalService and administrators: full access.
    format!("D:P(A;;GA;;;SY)(A;;GA;;;LS)(A;;GA;;;BA)(A;;{CLIENT_ACCESS:#010x};;;IU)")
}

/// Whether the error means that the client closed its end of the pipe.
fn client_left(error: &io::Error) -> bool {
    [ERROR_BROKEN_PIPE, ERROR_NO_DATA]
        .iter()
        .any(|&code| error.raw_os_error() == Some(code as i32))
}

/// The single server instance of the playback pipe.
pub struct Server {
    pipe: Arc<OwnedHandle>,
}

impl Server {
    pub fn create(name: &str) -> io::Result<Self> {
        let security = SecurityDescriptor::from_sddl(&pipe_sddl())?;
        let attributes = security.attributes();
        // The first-instance flag fails if another process already owns the
        // name, so a client never talks to an impostor started earlier.
        let handle = unsafe {
            CreateNamedPipeW(
                wide(name).as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                OUTPUT_BUFFER,
                INPUT_BUFFER,
                0,
                &attributes,
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            pipe: Arc::new(unsafe { OwnedHandle::from_raw_handle(handle) }),
        })
    }

    /// Waits for a client. `Ok(None)` means `stop` was set first.
    pub fn accept<'a>(&'a self, stop: &'a Event) -> io::Result<Option<Connection<'a>>> {
        loop {
            match self.wait_for_client(stop) {
                Ok(true) => {
                    return Ok(Some(Connection {
                        pipe: &self.pipe,
                        stop,
                        deadline: Instant::now() + REQUEST_TIMEOUT,
                    }));
                }
                Ok(false) => return Ok(None),
                // A client connected and closed again before the server saw
                // it. Reset the instance and wait for the next client.
                Err(error) if client_left(&error) => {
                    unsafe { DisconnectNamedPipe(self.pipe.as_raw_handle()) };
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// Returns false when `stop` was set before a client connected.
    fn wait_for_client(&self, stop: &Event) -> io::Result<bool> {
        let mut connect = Operation::new(&self.pipe, Vec::new())?;
        if connect.start_connect()? {
            return Ok(true);
        }
        match wait_any(&[connect.completion(), stop.handle()], None)? {
            Some(0) => connect.finish(Instant::now()).map(|_| true),
            // Dropping the operation cancels the wait for a client.
            _ => Ok(false),
        }
    }

    /// Answers clients one at a time until `stop` is set. `handle` returns
    /// `None` when the service is stopping and has no reply.
    pub fn serve(
        &self,
        stop: &Event,
        mut handle: impl FnMut(Request) -> Option<Result<Response>>,
    ) -> io::Result<()> {
        while let Some(mut connection) = self.accept(stop)? {
            let reply = match Request::read_from(&mut connection) {
                Ok(Some(request)) => {
                    let name = request.name();
                    log::debug!("Pipe request: {name}.");
                    let reply = handle(request);
                    if let Some(Err(error)) = &reply {
                        log::warn!("Request to {name} failed. {error}");
                    }
                    reply
                }
                Ok(None) => continue,
                Err(error) => {
                    log::warn!("Rejected a pipe request. {error}");
                    Some(Err(error))
                }
            };
            let Some(reply) = reply else { continue };
            connection.deadline = Instant::now() + REPLY_TIMEOUT;
            if Message::Reply(reply).write_to(&mut connection).is_ok() {
                // Disconnecting discards unread output, so wait until the
                // client confirms that it has read the reply.
                let _ = connection.read_exact(&mut [ACKNOWLEDGE]);
            }
        }
        Ok(())
    }
}

/// One connected client. Reads and writes fail once the deadline passes or
/// the stop event is set. Dropping the connection disconnects the client.
pub struct Connection<'a> {
    pipe: &'a Arc<OwnedHandle>,
    stop: &'a Event,
    deadline: Instant,
}

impl Connection<'_> {
    fn complete(&self, operation: &mut Operation) -> io::Result<usize> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        match wait_any(
            &[operation.completion(), self.stop.handle()],
            Some(remaining),
        )? {
            Some(0) => operation.finish(Instant::now()),
            // Not ErrorKind::Interrupted: read_exact and write_all retry that.
            Some(_) => Err(io::Error::other("The playback service is stopping.")),
            None => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "The playback client did not respond in time.",
            )),
        }
    }
}

impl Read for Connection<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        let mut operation = Operation::new(self.pipe, vec![0; buffer.len().min(READ_CHUNK)])?;
        let read = operation
            .start_read()
            .and_then(|()| self.complete(&mut operation));
        match read {
            Ok(count) => {
                buffer[..count].copy_from_slice(&operation.buffer[..count]);
                Ok(count)
            }
            // The client closed its end: the end of the input.
            Err(error) if client_left(&error) => Ok(0),
            Err(error) => Err(error),
        }
    }
}

impl Write for Connection<'_> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let mut operation = Operation::new(self.pipe, buffer.to_vec())?;
        operation.start_write()?;
        self.complete(&mut operation)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Connection<'_> {
    fn drop(&mut self) {
        unsafe { DisconnectNamedPipe(self.pipe.as_raw_handle()) };
    }
}

/// Sends a request to the service with process ID `pid`.
pub fn call(pid: u32, request: &Request) -> Result<Response> {
    call_pipe(PIPE_NAME, pid, request)
}

pub(super) fn call_pipe(name: &str, pid: u32, request: &Request) -> Result<Response> {
    let mut pipe = connect(name, pid)?;
    request
        .write_to(&mut pipe)
        .context("Could not send the request to the playback service.")?;
    let reply = match Message::read_from(&mut pipe).context("The playback service disconnected.")? {
        Some(Message::Reply(reply)) => reply,
        Some(Message::Link(_)) | None => {
            return Err("The playback service closed the connection without a reply.".into());
        }
    };
    // The reply is complete either way. The server only waits for this byte
    // before it disconnects.
    let _ = pipe.write_all(&[ACKNOWLEDGE]);
    reply
}

fn connect(name: &str, pid: u32) -> Result<File> {
    let name = wide(name);
    let deadline = Instant::now() + CONNECT_TIMEOUT;
    let pipe = loop {
        // Identification level: the service can check who connected but can
        // never act as the desktop user.
        let handle = unsafe {
            CreateFileW(
                name.as_ptr(),
                CLIENT_ACCESS,
                0,
                ptr::null(),
                OPEN_EXISTING,
                SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                ptr::null_mut(),
            )
        };
        if handle != INVALID_HANDLE_VALUE {
            break unsafe { File::from_raw_handle(handle) };
        }
        let error = io::Error::last_os_error();
        // The server is between clients, or has not created the pipe yet.
        let transient = [ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY]
            .iter()
            .any(|&code| error.raw_os_error() == Some(code as i32));
        if !transient || Instant::now() >= deadline {
            return Err(Error::from(error).context(
                "Could not connect to the RustyKanali service. If RustyKanali was just updated, \
                 relaunch it and approve the Windows service update.",
            ));
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    let mut server = 0;
    if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut server) } == 0
        || server != pid
    {
        return Err("The playback pipe is not owned by the RustyKanali service.".into());
    }
    Ok(pipe)
}

#[cfg(test)]
#[path = "../../../tests/unit/pipe.rs"]
mod tests;
