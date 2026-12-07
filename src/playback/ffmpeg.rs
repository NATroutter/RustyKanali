use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
use windows_sys::Win32::Networking::WinHttp::HTTP_STATUS_OK;
use windows_sys::Win32::Storage::FileSystem::{DELETE, FILE_FLAG_DELETE_ON_CLOSE};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

use crate::error::{Context, Result};
use crate::windows::http;

#[derive(Clone, Copy)]
pub enum DownloadProgress {
    Transfer { received: u64, total: Option<u64> },
    Verifying,
}

/// The pinned FFmpeg build and the SHA-256 that Gyan.dev publishes for its
/// archive. Nothing is downloaded until the user selects Download in Settings.
const PACKAGE: &str = "ffmpeg-9.0.2-essentials_build";
const PACKAGE_SHA256: &str = "60f467265b1e312373dbcd92200c2618a74850f98d3d078e94296bb3fa2047ba";
const DOWNLOAD_HOST: &str = "www.gyan.dev";
/// The archive is about 100 MB.
const ARCHIVE_LIMIT: u64 = 160 * 1024 * 1024;
const DOWNLOAD_DEADLINE: Duration = Duration::from_secs(5 * 60);
/// Longest wait for any single network step.
const NETWORK_TIMEOUT: Duration = Duration::from_secs(30);
const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);

pub fn folder_is_empty(folder: &Path) -> bool {
    match folder.read_dir() {
        Ok(mut entries) => entries.next().is_none(),
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    }
}

/// Downloads the pinned FFmpeg build, verifies it and installs `ffmpeg.exe`
/// into the empty `folder`. Returns the installed executable.
pub fn download(folder: &Path, mut progress: impl FnMut(DownloadProgress)) -> Result<PathBuf> {
    if !folder.is_absolute() || !folder_is_empty(folder) {
        return Err("Choose an empty install folder.".into());
    }
    let mut archive = temporary_archive().context("Could not create a temporary file.")?;
    let digest = fetch(&mut archive, &mut progress)
        .context(format!("Could not download FFmpeg from {DOWNLOAD_HOST}."))?;
    progress(DownloadProgress::Verifying);
    if digest != PACKAGE_SHA256 {
        return Err("The FFmpeg archive checksum did not match.".into());
    }
    install(archive, folder)
}

/// Opens a new temporary file. Windows deletes it when the handle closes,
/// also when the process ends early.
fn temporary_archive() -> io::Result<File> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = format!(
        "rustykanali-{}-{}.zip",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    OpenOptions::new()
        .access_mode(GENERIC_READ | GENERIC_WRITE | DELETE)
        .create_new(true)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
        .open(std::env::temp_dir().join(name))
}

/// Streams the archive into `archive`. Returns its SHA-256 in lowercase hex.
fn fetch(archive: &mut File, progress: &mut impl FnMut(DownloadProgress)) -> Result<String> {
    let mut response = http::get(
        DOWNLOAD_HOST,
        &format!("/ffmpeg/builds/packages/{PACKAGE}.zip"),
        "application/zip",
        NETWORK_TIMEOUT,
    )?;
    if response.status() != HTTP_STATUS_OK {
        return Err(format!("The server answered with HTTP {}.", response.status()).into());
    }
    let total = response.content_length().filter(|&length| length != 0);
    if total.is_some_and(|length| length > ARCHIVE_LIMIT) {
        return Err("The archive is larger than expected.".into());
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
        if received > ARCHIVE_LIMIT || started.elapsed() > DOWNLOAD_DEADLINE {
            return Err("The download exceeded its size or time limit.".into());
        }
        hasher.update(&buffer[..count]);
        archive.write_all(&buffer[..count])?;
        if reported.is_none_or(|time| time.elapsed() >= PROGRESS_INTERVAL) {
            progress(DownloadProgress::Transfer { received, total });
            reported = Some(Instant::now());
        }
    }
    progress(DownloadProgress::Transfer { received, total });
    if total.is_some_and(|length| length != received) {
        return Err("The connection closed before the download finished.".into());
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// Extracts `ffmpeg.exe` from the verified archive into `folder`.
fn install(mut archive: File, folder: &Path) -> Result<PathBuf> {
    archive.rewind()?;
    let mut zip = zip::ZipArchive::new(archive)
        .map_err(|error| format!("Could not open the FFmpeg archive. {error}"))?;
    let mut entry = zip
        .by_name(&format!("{PACKAGE}/bin/ffmpeg.exe"))
        .map_err(|_| "Could not find ffmpeg.exe in the verified archive.")?;
    fs::create_dir_all(folder)?;
    if !folder_is_empty(folder) {
        return Err("The install folder is no longer empty.".into());
    }
    let staged = folder.join(".ffmpeg.exe.partial");
    let executable = folder.join("ffmpeg.exe");
    let result = (|| {
        let mut file = File::create_new(&staged)?;
        io::copy(&mut entry, &mut file)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&staged, &executable)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&staged);
    }
    result.context("Could not install ffmpeg.exe.")?;
    Ok(executable)
}

pub fn check() -> Result<()> {
    let executable = crate::settings::ffmpeg()?;
    let output = Command::new(executable)
        .creation_flags(CREATE_NO_WINDOW)
        .args(["-hide_banner", "-encoders"])
        .output()
        .context("Could not start FFmpeg.")?;
    if !output.status.success() {
        return Err("FFmpeg could not list its encoders.".into());
    }
    if !String::from_utf8_lossy(&output.stdout)
        .lines()
        .any(|line| line.split_whitespace().nth(1) == Some("libx264"))
    {
        return Err("This FFmpeg build does not provide libx264.".into());
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../tests/unit/ffmpeg.rs"]
mod tests;
