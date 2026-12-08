//! Blocking HTTPS GET requests on every platform.
//!
//! `get(host, path, accept, timeout)` returns a `Response` with `status()`,
//! `content_length()` and a streaming `Read` body. Redirects are followed.

#[cfg(target_os = "linux")]
pub use crate::linux::http::get;
#[cfg(windows)]
pub use crate::windows::http::get;
