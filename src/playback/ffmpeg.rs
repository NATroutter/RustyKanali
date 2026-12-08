use std::io;
use std::path::Path;
use std::process::Command;

#[cfg(windows)]
pub use self::install::download;
use crate::error::{Context, Result};
use crate::process::CommandExt;

#[cfg(windows)]
mod install {
    use std::fs::{self, File, OpenOptions};
    use std::io::{self, Seek};
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
    use windows_sys::Win32::Storage::FileSystem::{DELETE, FILE_FLAG_DELETE_ON_CLOSE};

    use super::folder_is_empty;
    use crate::download::DownloadProgress;
    use crate::download::{self, Limits};
    use crate::error::{Context, Result};

    /// The pinned FFmpeg build and the SHA-256 that Gyan.dev publishes for its
    /// archive. Nothing is downloaded until the user selects Download in Settings.
    const PACKAGE: &str = "ffmpeg-9.0.2-essentials_build";
    const PACKAGE_SHA256: &str = "60f467265b1e312373dbcd92200c2618a74850f98d3d078e94296bb3fa2047ba";
    const DOWNLOAD_HOST: &str = "www.gyan.dev";
    const LIMITS: Limits = Limits {
        // The archive is about 100 MB.
        size: 160 * 1024 * 1024,
        deadline: Duration::from_secs(5 * 60),
        timeout: Duration::from_secs(30),
    };

    /// Downloads the pinned FFmpeg build, verifies it and installs `ffmpeg.exe`
    /// into the empty `folder`. Returns the installed executable.
    pub fn download(folder: &Path, mut progress: impl FnMut(DownloadProgress)) -> Result<PathBuf> {
        if !folder.is_absolute() || !folder_is_empty(folder) {
            return Err("Choose an empty install folder.".into());
        }
        let mut archive = temporary_archive().context("Could not create a temporary file.")?;
        let digest = download::fetch(
            DOWNLOAD_HOST,
            &format!("/ffmpeg/builds/packages/{PACKAGE}.zip"),
            "application/zip",
            LIMITS,
            &mut archive,
            &mut progress,
        )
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
}

pub fn folder_is_empty(folder: &Path) -> bool {
    match folder.read_dir() {
        Ok(mut entries) => entries.next().is_none(),
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    }
}

pub fn check() -> Result<()> {
    let executable = crate::settings::ffmpeg()?;
    let output = Command::new(executable)
        .no_window()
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
        // Fedora's default ffmpeg-free package leaves libx264 out.
        return Err(if cfg!(target_os = "linux") {
            "This FFmpeg build does not provide libx264. On Fedora, install ffmpeg from RPM Fusion."
        } else {
            "This FFmpeg build does not provide libx264."
        }
        .into());
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../tests/unit/ffmpeg.rs"]
mod tests;
