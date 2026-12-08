//! Linux platform code: USB access, the systemd service and HTTPS.

pub mod http;
pub mod service;
pub mod usb;

use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::PathBuf;

/// The per-user runtime folder that holds the playback lock.
///
/// Root running through pkexec acts for the user who asked, so it uses that
/// user's folder. Otherwise the folder comes from `XDG_RUNTIME_DIR`, with
/// `/run/user/<uid>` and then a private folder under the temporary folder as
/// fallbacks.
pub fn runtime_directory() -> io::Result<PathBuf> {
    // SAFETY: geteuid and getuid cannot fail.
    let (effective, real) = unsafe { (libc::geteuid(), libc::getuid()) };
    if effective == 0
        && let Some(uid) = std::env::var("PKEXEC_UID")
            .ok()
            .and_then(|uid| uid.parse::<u32>().ok())
    {
        return Ok(PathBuf::from(format!("/run/user/{uid}")));
    }
    if let Some(directory) = std::env::var_os("XDG_RUNTIME_DIR").filter(|value| !value.is_empty()) {
        return Ok(PathBuf::from(directory));
    }
    let directory = PathBuf::from(format!("/run/user/{real}"));
    if directory.is_dir() {
        return Ok(directory);
    }
    let directory = std::env::temp_dir().join(format!("rustykanali-{real}"));
    match fs::DirBuilder::new().mode(0o700).create(&directory) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    // Another user could have made the folder first in the shared folder.
    let metadata = fs::symlink_metadata(&directory)?;
    if !metadata.is_dir() || metadata.uid() != real || metadata.mode() & 0o077 != 0 {
        return Err(io::Error::other(format!(
            "{} belongs to another user.",
            directory.display()
        )));
    }
    Ok(directory)
}
