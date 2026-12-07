//! Blocking HTTPS GET requests through WinHTTP.
//!
//! WinHTTP uses the Windows certificate store, TLS stack and proxy settings,
//! so requests behave like those of other Windows software on the machine.

use std::ffi::c_void;
use std::io::{self, Read};
use std::ptr::{null, null_mut};
use std::time::Duration;

use windows_sys::Win32::Networking::WinHttp::{
    ERROR_WINHTTP_CANNOT_CONNECT, ERROR_WINHTTP_CONNECTION_ERROR, ERROR_WINHTTP_NAME_NOT_RESOLVED,
    ERROR_WINHTTP_SECURE_CERT_CN_INVALID, ERROR_WINHTTP_SECURE_CERT_DATE_INVALID,
    ERROR_WINHTTP_SECURE_CERT_REV_FAILED, ERROR_WINHTTP_SECURE_CERT_REVOKED,
    ERROR_WINHTTP_SECURE_CERT_WRONG_USAGE, ERROR_WINHTTP_SECURE_CHANNEL_ERROR,
    ERROR_WINHTTP_SECURE_FAILURE, ERROR_WINHTTP_SECURE_INVALID_CA,
    ERROR_WINHTTP_SECURE_INVALID_CERT, ERROR_WINHTTP_TIMEOUT, INTERNET_DEFAULT_HTTPS_PORT,
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ERROR_BASE, WINHTTP_ERROR_LAST,
    WINHTTP_FLAG_SECURE, WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_FLAG_NUMBER64, WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect,
    WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetTimeouts,
};

use super::wide;

const USER_AGENT: &str = concat!("RustyKanali/", env!("CARGO_PKG_VERSION"));

/// An open WinHTTP handle.
struct Handle(*mut c_void);

impl Handle {
    fn new(raw: *mut c_void) -> io::Result<Self> {
        if raw.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(raw))
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

// WinHTTP handles are not tied to the thread that opened them.
unsafe impl Send for Handle {}

/// A response whose headers have arrived. Reading it streams the body.
pub struct Response {
    // Fields drop in order, so the request closes before its connection and
    // the connection before its session.
    request: Handle,
    _connection: Handle,
    _session: Handle,
    host: String,
    status: u32,
}

/// Sends a GET request to `https://{host}{path}` and waits for the response
/// headers. WinHTTP follows redirects. `timeout` limits each network step,
/// including every read of the body.
pub fn get(host: &str, path: &str, accept: &str, timeout: Duration) -> io::Result<Response> {
    request(host, path, accept, timeout).map_err(|error| describe(host, error))
}

fn request(host: &str, path: &str, accept: &str, timeout: Duration) -> io::Result<Response> {
    let milliseconds = i32::try_from(timeout.as_millis()).unwrap_or(i32::MAX);
    let session = Handle::new(unsafe {
        WinHttpOpen(
            wide(USER_AGENT).as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        )
    })?;
    if unsafe {
        WinHttpSetTimeouts(
            session.0,
            milliseconds,
            milliseconds,
            milliseconds,
            milliseconds,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let connection = Handle::new(unsafe {
        WinHttpConnect(
            session.0,
            wide(host).as_ptr(),
            INTERNET_DEFAULT_HTTPS_PORT,
            0,
        )
    })?;
    let accept = wide(accept);
    let accept_types = [accept.as_ptr(), null()];
    let request = Handle::new(unsafe {
        WinHttpOpenRequest(
            connection.0,
            wide("GET").as_ptr(),
            wide(path).as_ptr(),
            null(),
            null(),
            accept_types.as_ptr(),
            WINHTTP_FLAG_SECURE,
        )
    })?;
    let sent = unsafe { WinHttpSendRequest(request.0, null(), 0, null(), 0, 0, 0) };
    if sent == 0 || unsafe { WinHttpReceiveResponse(request.0, null_mut()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut status = 0u32;
    query_number(
        &request,
        WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
        &mut status,
    )?;
    Ok(Response {
        request,
        _connection: connection,
        _session: session,
        host: host.to_owned(),
        status,
    })
}

fn query_number<T>(request: &Handle, query: u32, value: &mut T) -> io::Result<()> {
    let mut size = size_of::<T>() as u32;
    let queried = unsafe {
        WinHttpQueryHeaders(
            request.0,
            query,
            null(),
            (value as *mut T).cast(),
            &mut size,
            null_mut(),
        )
    };
    if queried == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

impl Response {
    pub fn status(&self) -> u32 {
        self.status
    }

    /// The body size that the server announced, if any.
    pub fn content_length(&self) -> Option<u64> {
        let mut length = 0u64;
        query_number(
            &self.request,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER64,
            &mut length,
        )
        .ok()
        .map(|()| length)
    }
}

impl Read for Response {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let wanted = u32::try_from(buffer.len()).unwrap_or(u32::MAX);
        let mut read = 0u32;
        if unsafe {
            WinHttpReadData(
                self.request.0,
                buffer.as_mut_ptr().cast(),
                wanted,
                &mut read,
            )
        } == 0
        {
            return Err(describe(&self.host, io::Error::last_os_error()));
        }
        Ok(read as usize)
    }
}

/// Replaces a WinHTTP error code with a message for the user. Windows has no
/// system text for these codes.
fn describe(host: &str, error: io::Error) -> io::Error {
    let Some(code) = error
        .raw_os_error()
        .and_then(|code| u32::try_from(code).ok())
    else {
        return error;
    };
    match code {
        ERROR_WINHTTP_TIMEOUT => io::Error::new(
            io::ErrorKind::TimedOut,
            format!("{host} did not respond in time."),
        ),
        ERROR_WINHTTP_NAME_NOT_RESOLVED
        | ERROR_WINHTTP_CANNOT_CONNECT
        | ERROR_WINHTTP_CONNECTION_ERROR => io::Error::other(format!(
            "Could not connect to {host}. Check the internet connection."
        )),
        ERROR_WINHTTP_SECURE_CERT_CN_INVALID
        | ERROR_WINHTTP_SECURE_CERT_DATE_INVALID
        | ERROR_WINHTTP_SECURE_CERT_REV_FAILED
        | ERROR_WINHTTP_SECURE_CERT_REVOKED
        | ERROR_WINHTTP_SECURE_CERT_WRONG_USAGE
        | ERROR_WINHTTP_SECURE_CHANNEL_ERROR
        | ERROR_WINHTTP_SECURE_FAILURE
        | ERROR_WINHTTP_SECURE_INVALID_CA
        | ERROR_WINHTTP_SECURE_INVALID_CERT => {
            io::Error::other(format!("Could not verify the secure connection to {host}."))
        }
        WINHTTP_ERROR_BASE..=WINHTTP_ERROR_LAST => io::Error::other(format!(
            "The request to {host} failed with WinHTTP error {code}."
        )),
        _ => error,
    }
}

#[cfg(test)]
#[path = "../../tests/unit/http.rs"]
mod tests;
