//! Upgrades the installed service executable to the running build.
//!
//! The service runs a copy of the executable in Program Files. When the
//! desktop starts a newer build, it replaces that copy and restarts the
//! service. Every build embeds its version and build time as a resource, so
//! the desktop can compare builds without running the installed file.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::ptr;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_RESOURCE_DATA_NOT_FOUND, ERROR_RESOURCE_LANG_NOT_FOUND,
    ERROR_RESOURCE_NAME_NOT_FOUND, ERROR_RESOURCE_TYPE_NOT_FOUND, ERROR_SHARING_VIOLATION,
    FreeLibrary, HMODULE,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_SHARE_READ, MOVEFILE_REPLACE_EXISTING,
    MOVEFILE_WRITE_THROUGH, MoveFileExW, ReplaceFileW,
};
use windows_sys::Win32::System::LibraryLoader::{
    FindResourceW, LOAD_LIBRARY_AS_DATAFILE, LOAD_LIBRARY_AS_IMAGE_RESOURCE, LoadLibraryExW,
    LoadResource, LockResource, SizeofResource,
};
use windows_sys::Win32::System::Services::{
    SERVICE_AUTO_START, SERVICE_DISABLED, SERVICE_RUNNING, SERVICE_START, SERVICE_START_PENDING,
    SERVICE_STATUS_PROCESS, SERVICE_STOP, SERVICE_STOP_PENDING, SERVICE_STOPPED,
};

use super::host::START_ARGUMENT;
use super::ipc::Request;
use super::{pipe, registry, scm};
use crate::error::{Context, Error, Result};
use crate::windows::wide;

/// The build marker of the running executable. build.rs embeds the same
/// text as a resource.
pub const BUILD_ID: &str = concat!(
    "RustyKanali ",
    env!("CARGO_PKG_VERSION"),
    " ",
    env!("RUSTYKANALI_BUILD_TIME")
);
/// Resource ID of the build marker in build.rs.
const BUILD_RESOURCE: usize = 2;
/// The RT_RCDATA resource type, the integer that MAKEINTRESOURCE wraps.
const RAW_DATA_RESOURCE: usize = 10;
const MAX_BUILD_MARKER: usize = 128;
/// How long to wait for another desktop that updates the service.
const LOCK_TIMEOUT: Duration = Duration::from_secs(45);
/// How long to retry while antivirus or indexing holds the executable.
const REPLACE_TIMEOUT: Duration = Duration::from_secs(5);
const STABLE_STATE_TIMEOUT: Duration = Duration::from_secs(30);
const RETRY_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Build {
    version: [u32; 3],
    /// A release sorts after its pre-releases.
    stable: bool,
    built_at: u128,
}

impl Build {
    fn parse(value: &str) -> Option<Self> {
        let (version, built_at) = value
            .trim_end_matches('\0')
            .strip_prefix("RustyKanali ")?
            .split_once(' ')?;
        let version = version.split('+').next()?;
        let (numbers, stable) = version
            .split_once('-')
            .map_or((version, true), |(numbers, _)| (numbers, false));
        let mut parts = numbers.split('.');
        let version = [
            parts.next()?.parse().ok()?,
            parts.next()?.parse().ok()?,
            parts.next()?.parse().ok()?,
        ];
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            version,
            stable,
            built_at: built_at.parse().ok()?,
        })
    }

    fn current() -> Self {
        Self::parse(BUILD_ID).expect("build.rs writes a valid build marker")
    }
}

fn is_retryable(error: &io::Error) -> bool {
    [ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION]
        .iter()
        .any(|&code| error.raw_os_error() == Some(code as i32))
}

struct Image(HMODULE);

impl Drop for Image {
    fn drop(&mut self) {
        unsafe { FreeLibrary(self.0) };
    }
}

/// Reads the build marker of an executable. `Ok(None)` means the file has
/// none, which only builds before the marker existed lack.
fn read_build(path: &Path) -> io::Result<Option<Build>> {
    let invalid = || io::Error::other("Invalid service executable build marker.");
    // Mapping the file as data reads its resources without running its code.
    let handle = unsafe {
        LoadLibraryExW(
            wide(path).as_ptr(),
            ptr::null_mut(),
            LOAD_LIBRARY_AS_DATAFILE | LOAD_LIBRARY_AS_IMAGE_RESOURCE,
        )
    };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    let image = Image(handle);
    let info = unsafe {
        FindResourceW(
            image.0,
            ptr::without_provenance(BUILD_RESOURCE),
            ptr::without_provenance(RAW_DATA_RESOURCE),
        )
    };
    if info.is_null() {
        let error = io::Error::last_os_error();
        let missing = [
            ERROR_RESOURCE_DATA_NOT_FOUND,
            ERROR_RESOURCE_TYPE_NOT_FOUND,
            ERROR_RESOURCE_NAME_NOT_FOUND,
            ERROR_RESOURCE_LANG_NOT_FOUND,
        ]
        .iter()
        .any(|&code| error.raw_os_error() == Some(code as i32));
        return if missing { Ok(None) } else { Err(error) };
    }
    let size = unsafe { SizeofResource(image.0, info) } as usize;
    let resource = unsafe { LoadResource(image.0, info) };
    if resource.is_null() {
        return Err(io::Error::last_os_error());
    }
    let bytes = unsafe { LockResource(resource) }.cast::<u8>();
    if bytes.is_null() || !(1..=MAX_BUILD_MARKER).contains(&size) {
        return Err(invalid());
    }
    let marker = unsafe { std::slice::from_raw_parts(bytes, size) };
    std::str::from_utf8(marker)
        .ok()
        .and_then(Build::parse)
        .map(Some)
        .ok_or_else(invalid)
}

/// The installed service executable, if the service runs the copy that
/// RustyKanali manages. A service registered with another command line is
/// left alone.
fn managed_image() -> Result<Option<PathBuf>> {
    if scm::state()?.is_none() {
        return Ok(None);
    }
    let path = super::installed_executable()?;
    let command = scm::with_config(|config| {
        unsafe { crate::windows::string_from_wide(config.lpBinaryPathName) }
            .ok_or_else(|| "The service command line is not valid text.".into())
    })?;
    Ok(command
        .eq_ignore_ascii_case(&scm::command_line(&path))
        .then_some(path))
}

fn is_older(path: &Path, current: &Build) -> Result<bool> {
    let installed = read_build(path).context("Could not read the installed service build.")?;
    Ok(installed.is_none_or(|installed| installed < *current))
}

/// Whether the installed service runs an older build than this one.
pub fn needed() -> Result<bool> {
    match managed_image()? {
        Some(path) => is_older(&path, &Build::current()),
        None => Ok(false),
    }
}

/// Serializes changes to the installed service files between processes.
pub(super) struct UpdateLock {
    handle: Option<File>,
    path: PathBuf,
}

impl UpdateLock {
    pub(super) fn acquire(directory: &Path) -> io::Result<Self> {
        let path = directory.join(".service-update.lock");
        let deadline = Instant::now() + LOCK_TIMEOUT;
        loop {
            // No sharing: a second process fails to open until this one ends.
            let opened = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(0)
                .open(&path);
            match opened {
                Ok(handle) => {
                    return Ok(Self {
                        handle: Some(handle),
                        path,
                    });
                }
                Err(error)
                    if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32)
                        && Instant::now() < deadline =>
                {
                    std::thread::sleep(RETRY_INTERVAL);
                }
                Err(error) => return Err(error),
            }
        }
    }
}

impl Drop for UpdateLock {
    fn drop(&mut self) {
        drop(self.handle.take());
        let _ = fs::remove_file(&self.path);
    }
}

/// A staged copy of the new executable and the backup of the old one.
struct Replacement {
    stage: PathBuf,
    backup: PathBuf,
}

impl Replacement {
    fn stage(source: &Path, destination: &Path) -> io::Result<Self> {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_nanos();
        let tag = format!(".rustykanali-upgrade-{}-{stamp}", std::process::id());
        let stage = destination.with_file_name(format!("{tag}.exe"));
        let mut input = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(source)?;
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&stage)?;
        // Created before the copy, so a failed copy still removes the stage.
        let files = Self {
            stage,
            backup: destination.with_file_name(format!("{tag}.backup")),
        };
        io::copy(&mut input, &mut output)?;
        output.sync_all()?;
        Ok(files)
    }

    fn publish(&self, destination: &Path) -> io::Result<()> {
        let deadline = Instant::now() + REPLACE_TIMEOUT;
        loop {
            let replaced = unsafe {
                ReplaceFileW(
                    wide(destination).as_ptr(),
                    wide(&self.stage).as_ptr(),
                    wide(&self.backup).as_ptr(),
                    0,
                    ptr::null(),
                    ptr::null_mut(),
                )
            };
            if replaced != 0 {
                return Ok(());
            }
            let error = io::Error::last_os_error();
            // Once the backup exists, the destination has moved, and a retry
            // would replace the wrong file.
            if !is_retryable(&error) || self.backup.exists() || Instant::now() >= deadline {
                return Err(error);
            }
            std::thread::sleep(RETRY_INTERVAL);
        }
    }

    fn rollback(&self, destination: &Path) -> io::Result<()> {
        if !self.backup.try_exists()? {
            return Ok(());
        }
        let deadline = Instant::now() + REPLACE_TIMEOUT;
        loop {
            match move_into_place(&self.backup, destination) {
                Err(error) if is_retryable(&error) && Instant::now() < deadline => {
                    std::thread::sleep(RETRY_INTERVAL);
                }
                result => return result,
            }
        }
    }
}

impl Drop for Replacement {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.stage);
        // The backup stays when the rollback failed, so it can be recovered.
    }
}

fn move_into_place(from: &Path, to: &Path) -> io::Result<()> {
    let moved = unsafe {
        MoveFileExW(
            wide(from).as_ptr(),
            wide(to).as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if moved == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Replaces an older installed service with this build and restarts it if
/// it was running. A failed update is rolled back.
pub fn apply() -> Result<()> {
    let Some(destination) = managed_image()? else {
        return Ok(());
    };
    let current = Build::current();
    if !is_older(&destination, &current)? {
        return Ok(());
    }
    let directory = destination
        .parent()
        .ok_or("The installed service path has no folder.")?;
    for path in [directory, &destination] {
        let info = fs::symlink_metadata(path).context("Could not inspect the service folder.")?;
        if info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err("The installed service location is redirected.".into());
        }
    }
    let _lock = UpdateLock::acquire(directory).context("Could not lock the service files.")?;
    // Another desktop may have finished the same update while this one waited.
    if managed_image()?.as_ref() != Some(&destination) || !is_older(&destination, &current)? {
        return Ok(());
    }
    let source = std::env::current_exe().context("Could not locate the running executable.")?;
    let files = Replacement::stage(&source, &destination)
        .context("Could not copy the new service executable.")?;
    if read_build(&files.stage).context("Could not read the staged service build.")?
        != Some(current)
    {
        return Err("The staged service executable does not match the running app.".into());
    }
    registry::ensure_parameters().context("Could not create the service settings.")?;
    scm::ensure_recovery()?;
    let service = scm::open_installed(SERVICE_START | SERVICE_STOP)?;
    let status = stable_status()?;
    let startup = scm::with_config(|config| Ok(config.dwStartType))?;
    let was_running = status.dwCurrentState == SERVICE_RUNNING;
    let start_after_update = should_start_after_update(&status, startup);
    if was_running {
        if startup == SERVICE_DISABLED {
            return Err(
                "The running service is disabled in Windows and could not restart after the update."
                    .into(),
            );
        }
        scm::stop(&service)?;
    }

    let mut published = false;
    let result = (|| {
        files
            .publish(&destination)
            .context("Could not replace the service executable.")?;
        published = true;
        if start_after_update {
            let pid = scm::start(&service, START_ARGUMENT)?;
            if pipe::call(pid, &Request::BuildId)?.into_build()? != BUILD_ID {
                return Err(Error::from("Windows started an unexpected service build."));
            }
        }
        Ok(())
    })();
    let Err(error) = result else {
        let _ = fs::remove_file(&files.backup);
        log::info!("Service updated to {BUILD_ID}.");
        return Ok(());
    };

    log::error!("Service update failed. {error}");
    let recovered = (|| {
        if published && start_after_update {
            scm::stop(&service)?;
        }
        if published && !files.backup.exists() {
            return Err(Error::from(
                "The previous Windows service executable could not be found.",
            ));
        }
        files
            .rollback(&destination)
            .context("Could not restore the previous service executable.")?;
        if was_running {
            scm::start(&service, START_ARGUMENT)?;
        }
        Ok(())
    })();
    match recovered {
        Ok(()) => Err(error.context("The service update failed and was rolled back.")),
        Err(recovery) => Err(Error::from(format!(
            "The service update failed. {error} Recovery failed: {recovery}"
        ))),
    }
}

/// Starts the updated service if it was running, or if Windows should run
/// it but it had stopped with an error.
fn should_start_after_update(status: &SERVICE_STATUS_PROCESS, startup: u32) -> bool {
    status.dwCurrentState == SERVICE_RUNNING
        || (status.dwCurrentState == SERVICE_STOPPED
            && status.dwWin32ExitCode != 0
            && startup == SERVICE_AUTO_START)
}

fn stable_status() -> Result<SERVICE_STATUS_PROCESS> {
    let deadline = Instant::now() + STABLE_STATE_TIMEOUT;
    loop {
        match scm::status()? {
            Some(status) if matches!(status.dwCurrentState, SERVICE_RUNNING | SERVICE_STOPPED) => {
                return Ok(status);
            }
            Some(status)
                if matches!(
                    status.dwCurrentState,
                    SERVICE_START_PENDING | SERVICE_STOP_PENDING
                ) && Instant::now() < deadline =>
            {
                std::thread::sleep(RETRY_INTERVAL);
            }
            _ => return Err("The service did not reach a stable state for the update.".into()),
        }
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/service_update.rs"]
mod tests;
