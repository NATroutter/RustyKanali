//! Blocking HTTPS GET requests through ureq and rustls.
//!
//! The ring crypto provider and the bundled Mozilla root certificates keep
//! the build free of extra C toolchains, and requests behave the same on
//! Debian, Fedora and every architecture.

use std::io::{self, Read};
use std::time::Duration;

const USER_AGENT: &str = concat!("RustyKanali/", env!("CARGO_PKG_VERSION"));

/// A response whose headers have arrived. Reading it streams the body.
pub struct Response {
    reader: ureq::BodyReader<'static>,
    host: String,
    status: u32,
    length: Option<u64>,
}

/// Sends a GET request to `https://{host}{path}` and waits for the response
/// headers. ureq follows redirects. `timeout` limits each network step,
/// including every read of the body.
pub fn get(host: &str, path: &str, accept: &str, timeout: Duration) -> io::Result<Response> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(crate::web::tls_config(false))
        .user_agent(USER_AGENT)
        .http_status_as_error(false)
        .timeout_connect(Some(timeout))
        .timeout_send_request(Some(timeout))
        .timeout_recv_response(Some(timeout))
        .timeout_per_read(Some(timeout))
        .build()
        .into();
    let response = agent
        .get(&format!("https://{host}{path}"))
        .header("Accept", accept)
        .call()
        .map_err(|error| describe(host, error))?;
    let status = u32::from(response.status().as_u16());
    let body = response.into_body();
    let length = body.content_length();
    Ok(Response {
        reader: body.into_reader(),
        host: host.to_owned(),
        status,
        length,
    })
}

impl Response {
    pub fn status(&self) -> u32 {
        self.status
    }

    /// The body size that the server announced, if any.
    pub fn content_length(&self) -> Option<u64> {
        self.length
    }
}

impl Read for Response {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.reader.read(buffer).map_err(|error| {
            let kind = error.kind();
            match error.into_inner() {
                Some(inner) => match inner.downcast::<ureq::Error>() {
                    Ok(error) => describe(&self.host, *error),
                    Err(inner) => io::Error::new(kind, inner),
                },
                None => io::Error::from(kind),
            }
        })
    }
}

/// Replaces a ureq error with a message for the user.
fn describe(host: &str, error: ureq::Error) -> io::Error {
    match error {
        ureq::Error::Timeout(_) => io::Error::new(
            io::ErrorKind::TimedOut,
            format!("{host} did not respond in time."),
        ),
        ureq::Error::HostNotFound | ureq::Error::ConnectionFailed => io::Error::other(format!(
            "Could not connect to {host}. Check the internet connection."
        )),
        ureq::Error::Tls(_) | ureq::Error::Rustls(_) => {
            io::Error::other(format!("Could not verify the secure connection to {host}."))
        }
        ureq::Error::Io(error) => error,
        error => io::Error::other(format!("The request to {host} failed: {error}.")),
    }
}
