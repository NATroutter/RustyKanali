use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    ReplaceFileW,
};
use windows_sys::Win32::System::LibraryLoader::{
    FindResourceW, LOAD_LIBRARY_AS_DATAFILE, LOAD_LIBRARY_AS_IMAGE_RESOURCE, LoadLibraryExW,
    LoadResource, LockResource, SizeofResource,
};
use windows_sys::Win32::System::Services::{
    SERVICE_AUTO_START, SERVICE_DISABLED, SERVICE_RUNNING, SERVICE_START, SERVICE_START_PENDING,
    SERVICE_STATUS_PROCESS, SERVICE_STOP, SERVICE_STOP_PENDING, SERVICE_STOPPED,
};

pub(super) const BUILD_ID: &str = concat!(
    "RustyKanali ",
    env!("CARGO_PKG_VERSION"),
    " ",
    env!("RUSTYKANALI_BUILD_TIME")
);

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Build {
    version: [u32; 3],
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
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

struct Image(HMODULE);

impl Drop for Image {
    fn drop(&mut self) {
        unsafe { FreeLibrary(self.0) };
    }
}

fn read_build(path: &Path) -> io::Result<Option<Build>> {
    // Data/resource mapping reads the PE metadata without running its code.
    let handle = unsafe {
        LoadLibraryExW(
            wide(path).as_ptr(),
            null_mut(),
            LOAD_LIBRARY_AS_DATAFILE | LOAD_LIBRARY_AS_IMAGE_RESOURCE,
        )
    };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    let image = Image(handle);
    // Resource 2 is the RCDATA build marker emitted by build.rs.
    let info = unsafe {
        FindResourceW(
            image.0,
            std::ptr::without_provenance(2),
            std::ptr::without_provenance(10),
        )
    };
    if info.is_null() {
        let error = io::Error::last_os_error();
        return if matches!(error.raw_os_error(), Some(1812..=1815)) {
            Ok(None)
        } else {
            Err(error)
        };
    }
    let size = unsafe { SizeofResource(image.0, info) } as usize;
    let resource = unsafe { LoadResource(image.0, info) };
    if resource.is_null() {
        return Err(io::Error::last_os_error());
    }
    let bytes = unsafe { LockResource(resource) }.cast::<u8>();
    if bytes.is_null() || !(1..=128).contains(&size) {
        return Err(io::Error::other("Invalid service executable build marker."));
    }
    std::str::from_utf8(unsafe { std::slice::from_raw_parts(bytes, size) })
        .ok()
        .and_then(Build::parse)
        .map(Some)
        .ok_or_else(|| io::Error::other("Invalid service executable build marker."))
}

fn managed_image() -> Result<Option<PathBuf>, String> {
    if super::service_state()?.is_none() {
        return Ok(None);
    }
    let path = super::installed_executable()?;
    let expected = format!("\"{}\" service", path.display());
    let command = super::with_service_config(|config| {
        unsafe { windows::core::PCWSTR(config.lpBinaryPathName).to_string() }
            .map_err(|error| error.to_string())
    })?;
    Ok(command.eq_ignore_ascii_case(&expected).then_some(path))
}

fn is_older(path: &Path, current: &Build) -> io::Result<bool> {
    match read_build(path) {
        Ok(Some(installed)) => Ok(installed < *current),
        Ok(None) => Ok(true),
        Err(error) => Err(error),
    }
}

pub fn needed() -> Result<bool, String> {
    let Some(path) = managed_image()? else {
        return Ok(false);
    };
    is_older(
        &path,
        &Build::parse(BUILD_ID).expect("valid application build marker"),
    )
    .map_err(|error| error.to_string())
}

pub(super) struct UpdateLock {
    handle: Option<File>,
    path: PathBuf,
}

impl UpdateLock {
    pub(super) fn acquire(directory: &Path) -> io::Result<Self> {
        let path = directory.join(".service-update.lock");
        let deadline = Instant::now() + Duration::from_secs(45);
        loop {
            match OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(0)
                .open(&path)
            {
                Ok(handle) => {
                    return Ok(Self {
                        handle: Some(handle),
                        path,
                    });
                }
                Err(error) if error.raw_os_error() == Some(32) && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(100))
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
        let mut input = OpenOptions::new().read(true).share_mode(1).open(source)?;
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&stage)?;
        let files = Self {
            stage,
            backup: destination.with_file_name(format!("{tag}.backup")),
        };
        io::copy(&mut input, &mut output)?;
        output.sync_all()?;
        Ok(files)
    }

    fn publish(&self, destination: &Path) -> io::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let ok = unsafe {
                ReplaceFileW(
                    wide(destination).as_ptr(),
                    wide(&self.stage).as_ptr(),
                    wide(&self.backup).as_ptr(),
                    0,
                    null(),
                    null_mut(),
                )
            };
            let result = if ok == 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            };
            match result {
                Err(error)
                    if matches!(error.raw_os_error(), Some(5 | 32))
                        && !self.backup.exists()
                        && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(100));
                }
                result => return result,
            }
        }
    }

    fn rollback(&self, destination: &Path) -> io::Result<()> {
        if self.backup.try_exists()? {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                match move_into_place(&self.backup, destination) {
                    Err(error)
                        if matches!(error.raw_os_error(), Some(5 | 32))
                            && Instant::now() < deadline =>
                    {
                        std::thread::sleep(Duration::from_millis(100))
                    }
                    result => return result,
                }
            }
        }
        Ok(())
    }
}

impl Drop for Replacement {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.stage);
        // The backup is intentionally retained when rollback itself fails.
    }
}

fn move_into_place(from: &Path, to: &Path) -> io::Result<()> {
    let ok = unsafe {
        MoveFileExW(
            wide(from).as_ptr(),
            wide(to).as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

pub fn apply() -> Result<(), String> {
    let Some(destination) = managed_image()? else {
        return Ok(());
    };
    let current = Build::parse(BUILD_ID).expect("valid application build marker");
    if !is_older(&destination, &current).map_err(|error| error.to_string())? {
        return Ok(());
    }
    let directory = destination.parent().expect("installed service directory");
    for path in [directory, &destination] {
        let info = fs::symlink_metadata(path).map_err(|error| error.to_string())?;
        if info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err("The installed service location is redirected.".into());
        }
    }
    let _lock = UpdateLock::acquire(directory).map_err(|error| error.to_string())?;
    if managed_image()?.as_ref() != Some(&destination)
        || !is_older(&destination, &current).map_err(|error| error.to_string())?
    {
        return Ok(());
    }
    let source = std::env::current_exe().map_err(|error| error.to_string())?;
    let files = Replacement::stage(&source, &destination).map_err(|error| error.to_string())?;
    if read_build(&files.stage).map_err(|error| error.to_string())? != Some(current) {
        return Err("The staged service executable does not match the running app.".into());
    }
    super::ensure_service_settings().map_err(|error| error.to_string())?;
    super::ensure_service_recovery()?;
    let service = super::open_installed(SERVICE_START | SERVICE_STOP)?;
    let status = stable_status()?;
    let startup = super::with_service_config(|config| Ok(config.dwStartType))?;
    let was_running = status.dwCurrentState == SERVICE_RUNNING;
    let start_after_update = should_start_after_update(&status, startup);
    if was_running {
        if startup == SERVICE_DISABLED {
            return Err("The running service is disabled in Windows and could not be restarted after updating.".into());
        }
        super::stop_service(&service)?;
    }
    let mut published = false;
    let result: Result<(), String> = (|| {
        files
            .publish(&destination)
            .map_err(|error| error.to_string())?;
        published = true;
        if start_after_update {
            let pid = super::start_service(&service, false)?;
            let build = super::request(pid, 12, 0, false, &[])?;
            if build != BUILD_ID {
                return Err("Windows started an unexpected service build.".into());
            }
        }
        Ok(())
    })();
    if let Err(error) = result {
        let recovered = (|| {
            if published && start_after_update {
                super::stop_service(&service)?;
            }
            if published && !files.backup.exists() {
                return Err("The previous Windows service executable could not be found.".into());
            }
            files
                .rollback(&destination)
                .map_err(|error| error.to_string())?;
            if was_running {
                super::start_service(&service, false)?;
            }
            Ok::<(), String>(())
        })();
        return match recovered {
            Ok(()) => Err(format!(
                "The service update failed and was rolled back. {error}"
            )),
            Err(recovery) => Err(format!(
                "The service update failed. {error} Recovery failed: {recovery}"
            )),
        };
    }
    let _ = fs::remove_file(&files.backup);
    Ok(())
}

fn should_start_after_update(status: &SERVICE_STATUS_PROCESS, startup: u32) -> bool {
    status.dwCurrentState == SERVICE_RUNNING
        || (status.dwCurrentState == SERVICE_STOPPED
            && status.dwWin32ExitCode != 0
            && startup == SERVICE_AUTO_START)
}

fn stable_status() -> Result<SERVICE_STATUS_PROCESS, String> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match super::service_status()? {
            Some(status) if matches!(status.dwCurrentState, SERVICE_RUNNING | SERVICE_STOPPED) => {
                return Ok(status);
            }
            Some(status)
                if matches!(
                    status.dwCurrentState,
                    SERVICE_START_PENDING | SERVICE_STOP_PENDING
                ) && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(100))
            }
            _ => return Err("The service did not reach a stable state for the update.".into()),
        }
    }
}

#[cfg(test)]
#[path = "../../tests/unit/service_update.rs"]
mod tests;
