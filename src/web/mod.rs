//! Requests of web sources. Runs on Windows and Linux through ureq and
//! rustls, with the ring provider and the bundled Mozilla root certificates.
//!
//! Error texts name the host only. The path, the query and header values can
//! hold keys, so they never reach a message or a log.

use std::io::Read;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

use crate::overlay::model::{MAX_RESPONSE, Method, WebSource};

const USER_AGENT: &str = concat!("RustyKanali/", env!("CARGO_PKG_VERSION"));
const MAX_REDIRECTS: u32 = 5;

/// A good response of a web source.
#[derive(Clone, Debug, PartialEq)]
pub struct Fetched {
    pub body: serde_json::Value,
    pub status: u16,
    /// The size of the body as received, after decompression.
    pub bytes: usize,
    pub elapsed: Duration,
}

/// The TLS settings for every request. The provider is built once.
pub fn tls_config(skip_verification: bool) -> TlsConfig {
    static PROVIDER: OnceLock<Arc<rustls::crypto::CryptoProvider>> = OnceLock::new();
    // ring lacks post-quantum key exchange, which these requests do not need.
    // It builds on every target without CMake or extra C libraries.
    #[allow(deprecated)]
    let provider = PROVIDER
        .get_or_init(|| Arc::new(rustls::crypto::ring::default_provider()))
        .clone();
    TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .root_certs(RootCerts::WebPki)
        .unversioned_rustls_crypto_provider(provider)
        .disable_verification(skip_verification)
        .build()
}

/// Sends the request of `source` and parses its JSON response. Blocks for at
/// most the source's timeout.
pub fn fetch(source: &WebSource) -> Result<Fetched, String> {
    let url = source.url.trim();
    let host = host(url);
    let seconds = source.timeout_seconds.max(1);
    let timeout = Some(Duration::from_secs(u64::from(seconds)));
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(tls_config(source.skip_certificate_check))
        .user_agent(USER_AGENT)
        .http_status_as_error(false)
        .max_redirects(MAX_REDIRECTS)
        .timeout_global(timeout)
        .timeout_connect(timeout)
        .timeout_send_request(timeout)
        .timeout_send_body(timeout)
        .timeout_recv_response(timeout)
        .timeout_recv_body(timeout)
        .build()
        .into();
    let started = Instant::now();
    let has_header = |name: &str| {
        source
            .headers
            .iter()
            .any(|header| header.name.eq_ignore_ascii_case(name))
    };
    let accept = (!has_header("accept")).then_some("application/json");
    let response = if source.method.has_body() {
        let mut request = match source.method {
            Method::Put => agent.put(url),
            Method::Patch => agent.patch(url),
            _ => agent.post(url),
        };
        if let Some(accept) = accept {
            request = request.header("Accept", accept);
        }
        if !source.body.is_empty() && !has_header("content-type") {
            request = request.header("Content-Type", "application/json");
        }
        for header in &source.headers {
            request = request.header(header.name.as_str(), header.value.as_str());
        }
        request.send(source.body.as_str())
    } else {
        let mut request = match source.method {
            Method::Delete => agent.delete(url),
            _ => agent.get(url),
        };
        if let Some(accept) = accept {
            request = request.header("Accept", accept);
        }
        for header in &source.headers {
            request = request.header(header.name.as_str(), header.value.as_str());
        }
        request.call()
    }
    .map_err(|error| describe(&host, seconds, error))?;
    let status = response.status();
    if !status.is_success() {
        return Err(match status.canonical_reason() {
            Some(reason) => format!("HTTP {} {reason}", status.as_u16()),
            None => format!("HTTP {}", status.as_u16()),
        });
    }
    let mut bytes = Vec::new();
    response
        .into_body()
        .into_reader()
        .take(MAX_RESPONSE as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| read_error(&host, seconds, error))?;
    if bytes.len() > MAX_RESPONSE {
        return Err(format!(
            "The response is larger than {} MB.",
            MAX_RESPONSE / (1024 * 1024)
        ));
    }
    let body =
        serde_json::from_slice(&bytes).map_err(|_| "The response is not valid JSON.".to_owned())?;
    Ok(Fetched {
        body,
        status: status.as_u16(),
        bytes: bytes.len(),
        elapsed: started.elapsed(),
    })
}

/// The host of `url`, without user info, port, path or query.
fn host(url: &str) -> String {
    url.parse::<ureq::http::Uri>()
        .ok()
        .and_then(|uri| uri.host().map(str::to_owned))
        .unwrap_or_else(|| "the server".into())
}

/// A message for the user. Holds the host and nothing else of the request.
fn describe(host: &str, seconds: u16, error: ureq::Error) -> String {
    match error {
        ureq::Error::Timeout(_) => timed_out(seconds),
        ureq::Error::HostNotFound | ureq::Error::ConnectionFailed => connect_failed(host),
        ureq::Error::Tls(_) | ureq::Error::Rustls(_) => format!(
            "Could not verify the secure connection to {host}. Turn on Skip certificate check for a self-signed server."
        ),
        ureq::Error::Io(error) => io_error(host, seconds, &error),
        ureq::Error::TooManyRedirects => format!("{host} redirected too many times."),
        ureq::Error::BadUri(_) | ureq::Error::Http(_) => {
            "The address or a header is not valid.".into()
        }
        _ => format!("The request to {host} failed."),
    }
}

fn read_error(host: &str, seconds: u16, error: std::io::Error) -> String {
    let kind = error.kind();
    match error
        .into_inner()
        .map(|inner| inner.downcast::<ureq::Error>())
    {
        Some(Ok(error)) => describe(host, seconds, *error),
        _ => io_error(host, seconds, &std::io::Error::from(kind)),
    }
}

fn io_error(host: &str, seconds: u16, error: &std::io::Error) -> String {
    use std::io::ErrorKind;
    match error.kind() {
        ErrorKind::TimedOut | ErrorKind::WouldBlock => timed_out(seconds),
        ErrorKind::ConnectionRefused
        | ErrorKind::ConnectionReset
        | ErrorKind::ConnectionAborted
        | ErrorKind::NotConnected
        | ErrorKind::AddrNotAvailable
        | ErrorKind::HostUnreachable
        | ErrorKind::NetworkUnreachable => connect_failed(host),
        kind => format!("The request to {host} failed ({kind})."),
    }
}

fn timed_out(seconds: u16) -> String {
    format!("Timed out after {seconds} s.")
}

fn connect_failed(host: &str) -> String {
    format!("Could not connect to {host}.")
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    use super::*;
    use crate::overlay::model::{Header, MAX_RESPONSE, Method, WebSource};

    /// Serves `response` to one request. The handle gives the request text.
    fn serve(response: Vec<u8>) -> (String, JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/data?x=1", listener.local_addr().unwrap());
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = Vec::new();
            let mut buffer = [0; 4096];
            let head_end = loop {
                let read = stream.read(&mut buffer).unwrap();
                assert!(read > 0, "connection closed early");
                request.extend_from_slice(&buffer[..read]);
                if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                    break end + 4;
                }
            };
            let head = String::from_utf8_lossy(&request[..head_end]).to_lowercase();
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .map_or(0, |value| value.trim().parse::<usize>().unwrap());
            while request.len() < head_end + length {
                let read = stream.read(&mut buffer).unwrap();
                request.extend_from_slice(&buffer[..read]);
            }
            let _ = stream.write_all(&response);
            let _ = stream.flush();
            String::from_utf8_lossy(&request).into_owned()
        });
        (url, handle)
    }

    fn reply(status: &str, body: &[u8]) -> Vec<u8> {
        let mut bytes = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        bytes.extend_from_slice(body);
        bytes
    }

    fn source(url: &str) -> WebSource {
        WebSource {
            name: "test".into(),
            url: url.into(),
            timeout_seconds: 5,
            ..WebSource::default()
        }
    }

    #[test]
    fn get_sends_headers_and_parses_json() {
        let (url, server) = serve(reply("200 OK", br#"{"a":1}"#));
        let mut source = source(&url);
        source.headers.push(Header {
            name: "X-Key".into(),
            value: "abc".into(),
            secret: true,
        });
        let fetched = fetch(&source).unwrap();
        assert_eq!(fetched.body["a"], 1);
        assert_eq!(fetched.status, 200);
        assert_eq!(fetched.bytes, 7);
        let request = server.join().unwrap();
        assert!(request.starts_with("GET /data?x=1 "), "{request}");
        assert!(request.to_lowercase().contains("x-key: abc"), "{request}");
    }

    #[test]
    fn post_sends_the_body() {
        let (url, server) = serve(reply("200 OK", b"{}"));
        let mut source = source(&url);
        source.method = Method::Post;
        source.body = r#"{"q":1}"#.into();
        fetch(&source).unwrap();
        let request = server.join().unwrap();
        assert!(request.starts_with("POST "), "{request}");
        assert!(request.ends_with(r#"{"q":1}"#), "{request}");
    }

    #[test]
    fn server_error_is_reported_with_status() {
        let (url, _server) = serve(reply("500 Internal Server Error", b"{}"));
        assert_eq!(
            fetch(&source(&url)).unwrap_err(),
            "HTTP 500 Internal Server Error"
        );
    }

    #[test]
    fn invalid_json_is_reported() {
        let (url, _server) = serve(reply("200 OK", b"hello"));
        assert_eq!(
            fetch(&source(&url)).unwrap_err(),
            "The response is not valid JSON."
        );
    }

    #[test]
    fn large_body_is_rejected() {
        let mut body = b"[1".to_vec();
        while body.len() < MAX_RESPONSE + 10 {
            body.extend_from_slice(b",1");
        }
        let (url, _server) = serve(reply("200 OK", &body));
        assert_eq!(
            fetch(&source(&url)).unwrap_err(),
            "The response is larger than 1 MB."
        );
    }

    #[test]
    fn timeout_is_reported() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let _server = thread::spawn(move || {
            let (_stream, _) = listener.accept().unwrap();
            thread::sleep(Duration::from_secs(4));
        });
        let mut source = source(&url);
        source.timeout_seconds = 1;
        assert_eq!(fetch(&source).unwrap_err(), "Timed out after 1 s.");
    }

    #[test]
    fn errors_never_show_the_query() {
        let error = fetch(&source("http://127.0.0.1:1/x?key=SECRET")).unwrap_err();
        assert!(!error.contains("SECRET"), "{error}");
        assert!(!error.contains("/x"), "{error}");
        assert_eq!(error, "Could not connect to 127.0.0.1.");
    }
}
