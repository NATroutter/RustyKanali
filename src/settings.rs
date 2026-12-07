use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

fn directory() -> io::Result<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(|path| PathBuf::from(path).join("RustyKanali"))
        .ok_or_else(|| io::Error::other("LOCALAPPDATA is unavailable"))
}

fn read(name: &str) -> io::Result<Option<String>> {
    read_path(&directory()?.join(name))
}

fn read_path(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(value) if value.is_empty() => Ok(None),
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn save(name: &str, value: &str) -> io::Result<()> {
    save_at(&directory()?, name, value)
}

fn save_at(directory: &Path, name: &str, value: &str) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    fs::create_dir_all(directory)?;
    let temporary = directory.join(format!(
        ".{name}.{}.{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        use io::Write;
        let mut file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temporary)?;
        file.write_all(value.as_bytes())?;
        drop(file);
        fs::rename(&temporary, directory.join(name))
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

pub fn ffmpeg() -> io::Result<OsString> {
    if !automatic_ffmpeg()? {
        return configured_ffmpeg()?
            .map(PathBuf::into_os_string)
            .ok_or_else(|| io::Error::other("Choose an FFmpeg folder in Settings."));
    }
    Ok(std::env::var_os("RUSTYKANALI_FFMPEG").unwrap_or_else(|| "ffmpeg.exe".into()))
}

pub fn configured_ffmpeg() -> io::Result<Option<PathBuf>> {
    Ok(read("ffmpeg-path")?.map(PathBuf::from))
}

pub fn automatic_ffmpeg() -> io::Result<bool> {
    match read("ffmpeg-mode")?.as_deref() {
        Some("auto") => Ok(true),
        Some("manual") => Ok(false),
        _ => Ok(configured_ffmpeg()?.is_none()),
    }
}

pub fn set_automatic_ffmpeg(enabled: bool) -> io::Result<()> {
    save("ffmpeg-mode", if enabled { "auto" } else { "manual" })
}

pub fn set_ffmpeg(path: &Path) -> io::Result<()> {
    if !path.is_absolute()
        || !path.is_file()
        || !path
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("ffmpeg.exe"))
    {
        return Err(io::Error::other("Choose an existing ffmpeg.exe file."));
    }
    let path = path
        .to_str()
        .ok_or_else(|| io::Error::other("Unsupported characters in FFmpeg path"))?;
    save("ffmpeg-path", path)
}

pub fn default_install_folder() -> io::Result<PathBuf> {
    Ok(directory()?.join("FFmpeg"))
}

pub fn update_checks() -> io::Result<bool> {
    Ok(read("update-checks")?.as_deref() != Some("off"))
}

pub fn set_update_checks(enabled: bool) -> io::Result<()> {
    save("update-checks", if enabled { "on" } else { "off" })
}

pub fn ignored_release() -> io::Result<Option<String>> {
    read("ignored-release")
}

pub fn ignore_release(version: &str) -> io::Result<()> {
    save("ignored-release", version)
}

pub fn media_cache() -> io::Result<PathBuf> {
    Ok(directory()?.join("MediaCache"))
}

pub fn service_playback() -> io::Result<bool> {
    Ok(read_path(&service_directory()?.join("service-playback"))?.as_deref() == Some("on"))
}

pub fn preferred_display(service: bool) -> io::Result<Option<String>> {
    if service {
        crate::windows::service::preferred_display()
    } else {
        read("preferred-display")
    }
}

pub fn set_preferred_display(service: bool, key: &str) -> io::Result<()> {
    if service {
        crate::windows::service::save_preferred_display(key)
    } else {
        save("preferred-display", key)
    }
}

pub fn set_service_playback(enabled: bool) -> io::Result<()> {
    save_at(
        &service_directory()?,
        "service-playback",
        if enabled { "on" } else { "off" },
    )
}

#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);

fn service_directory() -> io::Result<PathBuf> {
    const LOCAL_APP_DATA: Guid = Guid(
        0xf1b32785,
        0x6fba,
        0x4fcf,
        [0x9d, 0x55, 0x7b, 0x8e, 0x7f, 0x15, 0x70, 0x91],
    );
    Ok(known_folder(&LOCAL_APP_DATA)?.join("RustyKanali"))
}

pub fn program_files() -> io::Result<PathBuf> {
    const PROGRAM_FILES: Guid = Guid(
        0x905e63b6,
        0xc1bf,
        0x494e,
        [0xb2, 0x9c, 0x65, 0xb7, 0x32, 0xd3, 0xd2, 0x1a],
    );
    known_folder(&PROGRAM_FILES)
}

fn known_folder(id: &Guid) -> io::Result<PathBuf> {
    use std::{ffi::c_void, os::windows::ffi::OsStringExt, ptr::null_mut};

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHGetKnownFolderPath(
            id: *const Guid,
            flags: u32,
            token: *mut c_void,
            path: *mut *mut u16,
        ) -> i32;
    }

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoTaskMemFree(memory: *mut c_void);
    }

    let mut path = null_mut();
    let result = unsafe { SHGetKnownFolderPath(id, 0x4000, null_mut(), &mut path) };
    if result < 0 || path.is_null() {
        unsafe {
            CoTaskMemFree(path.cast());
        }
        return Err(io::Error::other(format!(
            "Could not locate Windows folder ({result:#x})"
        )));
    }
    let mut length = 0;
    let folder = unsafe {
        while *path.add(length) != 0 {
            length += 1;
        }
        let folder = OsString::from_wide(std::slice::from_raw_parts(path, length));
        CoTaskMemFree(path.cast());
        folder
    };
    Ok(PathBuf::from(folder))
}
