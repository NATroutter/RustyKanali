//! User settings, kept as one JSON file in the per-user data folder.
//!
//! Inside the Windows service the data folder resolves to the LocalService
//! profile, so the service and the desktop never share settings. Values that
//! both need, such as the service's display, live in the registry instead.

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::overlay::model::SystemInfo;
use crate::service::ipc::OverlayConfig;

/// The name of the FFmpeg executable.
#[cfg(windows)]
pub const FFMPEG: &str = "ffmpeg.exe";
#[cfg(not(windows))]
pub const FFMPEG: &str = "ffmpeg";

const SETTINGS_FILE: &str = "settings.json";
/// Held while a process reads, changes and writes the settings file.
const LOCK_FILE: &str = "settings.lock";
/// The overlay that the playback service restores after it starts.
const OVERLAY_FILE: &str = "overlay.json";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
struct Settings {
    /// Use the FFmpeg on PATH instead of `ffmpeg_path`.
    automatic_ffmpeg: bool,
    ffmpeg_path: Option<PathBuf>,
    update_checks: bool,
    /// A release that the user chose not to be told about again.
    ignored_release: Option<String>,
    /// Whether the service should resume playback after it starts.
    service_playback: bool,
    /// Interface key of the display that standalone playback uses.
    preferred_display: Option<String>,
    /// Whether closing the window hides it to the tray.
    close_to_tray: bool,
    /// The live system info overlay of the desktop.
    system_info: SystemInfo,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            automatic_ffmpeg: true,
            ffmpeg_path: None,
            update_checks: true,
            ignored_release: None,
            service_playback: false,
            preferred_display: None,
            close_to_tray: true,
            system_info: SystemInfo::default(),
        }
    }
}

/// The per-user data folder that holds the settings and the media cache.
pub fn data_directory() -> io::Result<PathBuf> {
    directory()
}

/// The settings in `directory` as a backup holds them. Settings of older
/// versions are included, and a missing file gives the defaults.
pub fn backup_bytes_at(directory: &Path) -> io::Result<Vec<u8>> {
    let mut contents = serde_json::to_vec_pretty(&load(directory)?)?;
    contents.push(b'\n');
    Ok(contents)
}

/// Settings read from a backup, ready for [`restore_at`].
pub struct BackupSettings(Settings);

/// Reads the settings of a backup. A damaged file is an error here, unlike
/// at start, because a restore must not replace good settings with the
/// defaults.
pub fn parse_backup(bytes: &[u8]) -> Result<BackupSettings, String> {
    serde_json::from_slice(bytes)
        .map(BackupSettings)
        .map_err(|error| format!("The settings in the backup are damaged. {error}"))
}

/// Replaces the settings in `directory` with those of a backup. Values that
/// belong to this PC stay: the chosen display, whether the service resumes
/// playback, and the FFmpeg choice when it works here or the backup's does
/// not.
pub fn restore_at(directory: &Path, backup: BackupSettings) -> io::Result<()> {
    let BackupSettings(mut restored) = backup;
    restored.system_info.sanitize();
    update(directory, |settings| {
        restored.preferred_display = settings.preferred_display.take();
        restored.service_playback = settings.service_playback;
        // Which shapes are painted into the media on this PC's display.
        restored.system_info.baked_hashes = std::mem::take(&mut settings.system_info.baked_hashes);
        // A chosen FFmpeg file that exists here is known to work. Automatic
        // mode depends on PATH, which differs between PCs.
        let works_here = !settings.automatic_ffmpeg
            && settings
                .ffmpeg_path
                .as_ref()
                .is_some_and(|path| path.is_file());
        let usable = match &restored.ffmpeg_path {
            Some(path) => path.is_file(),
            None => restored.automatic_ffmpeg,
        };
        if works_here || !usable {
            restored.ffmpeg_path = settings.ffmpeg_path.take();
            restored.automatic_ffmpeg = settings.automatic_ffmpeg;
        }
        *settings = restored;
    })
}

/// Per-user data folder.
#[cfg(windows)]
fn directory() -> io::Result<PathBuf> {
    use windows_sys::Win32::UI::Shell::FOLDERID_LocalAppData;
    Ok(known_folder(&FOLDERID_LocalAppData)?.join("RustyKanali"))
}

/// Per-user data folder. The system service uses the state folder that
/// systemd passes in `STATE_DIRECTORY`.
#[cfg(not(windows))]
fn directory() -> io::Result<PathBuf> {
    let variable = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    if let Some(state) = variable("STATE_DIRECTORY") {
        // systemd separates several folders with colons. The unit has one.
        let state = state
            .to_string_lossy()
            .split(':')
            .next()
            .unwrap_or_default()
            .to_owned();
        return Ok(PathBuf::from(state));
    }
    let data = match variable("XDG_DATA_HOME") {
        Some(data) => PathBuf::from(data),
        None => {
            let home = variable("HOME")
                .ok_or_else(|| io::Error::other("The HOME environment variable is not set."))?;
            PathBuf::from(home).join(".local/share")
        }
    };
    Ok(data.join("rustykanali"))
}

fn current() -> io::Result<Settings> {
    load(&directory()?)
}

fn change(apply: impl FnOnce(&mut Settings)) -> io::Result<()> {
    update(&directory()?, apply)
}

fn load(directory: &Path) -> io::Result<Settings> {
    match fs::read(directory.join(SETTINGS_FILE)) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes).unwrap_or_else(|error| {
            log::warn!("The settings file is damaged and was reset. {error}");
            Settings::default()
        })),
        Err(error) if error.kind() == io::ErrorKind::NotFound => legacy::load(directory),
        Err(error) => Err(error),
    }
}

/// Reads, changes and writes the settings while holding the settings lock,
/// so concurrent processes of the same user do not lose each other's changes.
fn update(directory: &Path, apply: impl FnOnce(&mut Settings)) -> io::Result<()> {
    fs::create_dir_all(directory)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join(LOCK_FILE))?;
    lock.lock()?;
    let mut settings = load(directory)?;
    apply(&mut settings);
    let mut contents = serde_json::to_vec_pretty(&settings)?;
    contents.push(b'\n');
    replace_file(directory, SETTINGS_FILE, &contents)?;
    legacy::remove(directory);
    Ok(())
}

/// Writes a new file next to the old one and renames it over the old one, so
/// readers never see a partly written file.
fn replace_file(directory: &Path, name: &str, contents: &[u8]) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let temporary = directory.join(format!(
        ".{name}.{}.{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        use io::Write;
        let mut file = fs::File::create_new(&temporary)?;
        file.write_all(contents)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, directory.join(name))
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

/// Settings of RustyKanali 0.1, which kept one file per value. They are read
/// until the first change writes the settings file, then removed.
mod legacy {
    use std::fs;
    use std::io;
    use std::path::{Path, PathBuf};

    use super::Settings;

    const FILES: [&str; 6] = [
        "ffmpeg-mode",
        "ffmpeg-path",
        "update-checks",
        "ignored-release",
        "service-playback",
        "preferred-display",
    ];

    pub(super) fn load(directory: &Path) -> io::Result<Settings> {
        let read = |name: &str| match fs::read_to_string(directory.join(name)) {
            Ok(value) if value.is_empty() => Ok(None),
            Ok(value) => Ok(Some(value)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        };
        let ffmpeg_path = read("ffmpeg-path")?.map(PathBuf::from);
        Ok(Settings {
            automatic_ffmpeg: match read("ffmpeg-mode")?.as_deref() {
                Some("auto") => true,
                Some("manual") => false,
                _ => ffmpeg_path.is_none(),
            },
            ffmpeg_path,
            update_checks: read("update-checks")?.as_deref() != Some("off"),
            ignored_release: read("ignored-release")?,
            service_playback: read("service-playback")?.as_deref() == Some("on"),
            preferred_display: read("preferred-display")?,
            ..Settings::default()
        })
    }

    pub(super) fn present(directory: &Path) -> bool {
        FILES.iter().any(|name| directory.join(name).is_file())
    }

    pub(super) fn remove(directory: &Path) {
        for name in FILES {
            match fs::remove_file(directory.join(name)) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => log::warn!("Could not remove the old setting {name}. {error}"),
            }
        }
    }
}

/// Files that older versions left in the data folder and nothing reads.
const OBSOLETE_FILES: [&str; 1] = ["keepalive"];

/// Moves settings of older versions into the settings file and removes files
/// that are no longer used. Runs when the desktop starts.
pub fn tidy() {
    let Ok(directory) = directory() else {
        return;
    };
    tidy_at(&directory);
}

fn tidy_at(directory: &Path) {
    if !directory.join(SETTINGS_FILE).exists()
        && legacy::present(directory)
        && let Err(error) = update(directory, |_| {})
    {
        log::warn!("Could not move the old settings into the settings file. {error}");
    }
    for name in OBSOLETE_FILES {
        match fs::remove_file(directory.join(name)) {
            Ok(()) => log::info!("Removed the unused file {name}."),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => log::warn!("Could not remove the unused file {name}. {error}"),
        }
    }
}

pub fn log_directory() -> io::Result<PathBuf> {
    Ok(directory()?.join("Logs"))
}

pub fn media_cache() -> io::Result<PathBuf> {
    Ok(directory()?.join("MediaCache"))
}

pub fn default_install_folder() -> io::Result<PathBuf> {
    Ok(directory()?.join("FFmpeg"))
}

pub fn ffmpeg() -> io::Result<OsString> {
    let settings = current()?;
    if !settings.automatic_ffmpeg {
        return settings
            .ffmpeg_path
            .map(PathBuf::into_os_string)
            .ok_or_else(|| io::Error::other("Choose an FFmpeg folder in Settings."));
    }
    Ok(std::env::var_os("RUSTYKANALI_FFMPEG").unwrap_or_else(|| FFMPEG.into()))
}

pub fn configured_ffmpeg() -> io::Result<Option<PathBuf>> {
    Ok(current()?.ffmpeg_path)
}

pub fn automatic_ffmpeg() -> io::Result<bool> {
    Ok(current()?.automatic_ffmpeg)
}

pub fn set_automatic_ffmpeg(enabled: bool) -> io::Result<()> {
    change(|settings| settings.automatic_ffmpeg = enabled)
}

pub fn set_ffmpeg(path: &Path) -> io::Result<()> {
    if !path.is_absolute()
        || !path.is_file()
        || !path
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(FFMPEG))
    {
        return Err(io::Error::other(format!(
            "Choose an existing {FFMPEG} file."
        )));
    }
    if path.to_str().is_none() {
        return Err(io::Error::other("Unsupported characters in FFmpeg path"));
    }
    change(|settings| settings.ffmpeg_path = Some(path.to_owned()))
}

pub fn update_checks() -> io::Result<bool> {
    Ok(current()?.update_checks)
}

pub fn set_update_checks(enabled: bool) -> io::Result<()> {
    change(|settings| settings.update_checks = enabled)
}

pub fn close_to_tray() -> io::Result<bool> {
    Ok(current()?.close_to_tray)
}

pub fn set_close_to_tray(enabled: bool) -> io::Result<()> {
    change(|settings| settings.close_to_tray = enabled)
}

pub fn ignored_release() -> io::Result<Option<String>> {
    Ok(current()?.ignored_release)
}

pub fn ignore_release(version: &str) -> io::Result<()> {
    change(|settings| settings.ignored_release = Some(version.to_owned()))
}

pub fn service_playback() -> io::Result<bool> {
    Ok(current()?.service_playback)
}

pub fn set_service_playback(enabled: bool) -> io::Result<()> {
    change(|settings| settings.service_playback = enabled)
}

pub fn system_info() -> io::Result<SystemInfo> {
    let mut value = current()?.system_info;
    value.sanitize();
    Ok(value)
}

pub fn set_system_info(value: &SystemInfo) -> io::Result<()> {
    change(|settings| settings.system_info = value.clone())
}

/// The overlay that the playback host keeps, from the host's own data
/// folder. `None` when there is none or the file is damaged.
pub fn overlay() -> io::Result<Option<OverlayConfig>> {
    overlay_at(&directory()?)
}

pub fn set_overlay(config: &OverlayConfig) -> io::Result<()> {
    set_overlay_at(&directory()?, config)
}

fn overlay_at(directory: &Path) -> io::Result<Option<OverlayConfig>> {
    let bytes = match fs::read(directory.join(OVERLAY_FILE)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let config = serde_json::from_slice::<OverlayConfig>(&bytes)
        .map_err(|error| error.to_string())
        .and_then(OverlayConfig::checked);
    match config {
        Ok(config) => Ok(Some(config)),
        Err(error) => {
            log::warn!("The saved overlay is damaged and was ignored. {error}");
            Ok(None)
        }
    }
}

fn set_overlay_at(directory: &Path, config: &OverlayConfig) -> io::Result<()> {
    fs::create_dir_all(directory)?;
    let mut contents = serde_json::to_vec_pretty(config)?;
    contents.push(b'\n');
    replace_file(directory, OVERLAY_FILE, &contents)
}

/// The display chosen for playback. The service runs under another account
/// than the desktop, so it keeps its choice elsewhere: in the registry on
/// Windows and in its state folder on Linux.
pub fn preferred_display(service: bool) -> io::Result<Option<String>> {
    if service {
        crate::service::preferred_display()
    } else {
        Ok(current()?.preferred_display)
    }
}

pub fn set_preferred_display(service: bool, key: &str) -> io::Result<()> {
    if service {
        crate::service::save_preferred_display(key)
    } else {
        change(|settings| settings.preferred_display = Some(key.to_owned()))
    }
}

/// The display saved in the settings in `directory`. The Linux service and
/// root, acting for it through pkexec, read the service's folder this way.
#[cfg(not(windows))]
pub fn preferred_display_at(directory: &Path) -> io::Result<Option<String>> {
    Ok(load(directory)?.preferred_display)
}

#[cfg(not(windows))]
pub fn set_preferred_display_at(directory: &Path, key: &str) -> io::Result<()> {
    update(directory, |settings| {
        settings.preferred_display = Some(key.to_owned());
    })
}

/// The Start menu programs folder of every user.
#[cfg(windows)]
pub fn common_programs() -> io::Result<PathBuf> {
    use windows_sys::Win32::UI::Shell::FOLDERID_CommonPrograms;
    known_folder(&FOLDERID_CommonPrograms)
}

#[cfg(windows)]
pub fn program_files() -> io::Result<PathBuf> {
    use windows_sys::Win32::UI::Shell::FOLDERID_ProgramFiles;
    known_folder(&FOLDERID_ProgramFiles)
}

#[cfg(windows)]
fn known_folder(id: &windows_sys::core::GUID) -> io::Result<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use std::ptr::null_mut;
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath};

    let mut path = null_mut();
    // DONT_VERIFY: the folder may not exist yet for a fresh service profile.
    let result =
        unsafe { SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY as u32, null_mut(), &mut path) };
    // The shell allocates the buffer even on failure, and the caller frees it.
    let folder = (!path.is_null()).then(|| {
        let folder = unsafe {
            let length = (0..).take_while(|&index| *path.add(index) != 0).count();
            OsString::from_wide(std::slice::from_raw_parts(path, length))
        };
        unsafe { CoTaskMemFree(path.cast()) };
        folder
    });
    match folder {
        Some(folder) if result >= 0 => Ok(PathBuf::from(folder)),
        _ => Err(io::Error::from_raw_os_error(result)),
    }
}

#[cfg(test)]
#[path = "../tests/unit/settings.rs"]
mod tests;
