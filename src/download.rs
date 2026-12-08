//! HTTPS downloads that stream to a file, hash the bytes and report progress.

use std::io::{Read, Write};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::error::Result;
use crate::net;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownloadProgress {
    Transfer { received: u64, total: Option<u64> },
    Verifying,
}

/// Bounds for one download.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Largest accepted body in bytes.
    pub size: u64,
    /// Longest time for the whole download.
    pub deadline: Duration,
    /// Longest wait for any single network step.
    pub timeout: Duration,
}

const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);

/// Splits `https://host/path` into its host and path.
pub fn split_url(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("https://")?;
    let slash = rest.find('/')?;
    let (host, path) = rest.split_at(slash);
    (!host.is_empty() && !host.contains(['@', ':'])).then_some((host, path))
}

/// Downloads `https://{host}{path}` into `out`. Returns the SHA-256 of the
/// body in lowercase hex.
pub fn fetch(
    host: &str,
    path: &str,
    accept: &str,
    limits: Limits,
    out: &mut impl Write,
    progress: &mut impl FnMut(DownloadProgress),
) -> Result<String> {
    let mut response = net::get(host, path, accept, limits.timeout)?;
    if response.status() != 200 {
        return Err(format!("The server answered with HTTP {}.", response.status()).into());
    }
    let total = response.content_length().filter(|&length| length != 0);
    if total.is_some_and(|length| length > limits.size) {
        return Err("The download is larger than expected.".into());
    }
    let started = Instant::now();
    let mut reported: Option<Instant> = None;
    let mut hasher = Sha256::new();
    let mut received = 0u64;
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let count = response.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        received += count as u64;
        if received > limits.size || started.elapsed() > limits.deadline {
            return Err("The download exceeded its size or time limit.".into());
        }
        hasher.update(&buffer[..count]);
        out.write_all(&buffer[..count])?;
        if reported.is_none_or(|time| time.elapsed() >= PROGRESS_INTERVAL) {
            progress(DownloadProgress::Transfer { received, total });
            reported = Some(Instant::now());
        }
    }
    progress(DownloadProgress::Transfer { received, total });
    if total.is_some_and(|length| length != received) {
        return Err("The connection closed before the download finished.".into());
    }
    Ok(hex(&hasher.finalize()))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
#[path = "../tests/unit/download.rs"]
mod tests;
