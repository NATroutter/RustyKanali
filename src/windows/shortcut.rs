use std::fs::{self, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS};
use windows::Win32::Storage::FileSystem::MoveFileW;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize, IPersistFile,
};
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
use windows::core::{HRESULT, Interface, PCWSTR, w};

pub fn create(directory: &Path) -> io::Result<PathBuf> {
    if !directory.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Choose an absolute shortcut folder.",
        ));
    }
    let exe = std::env::current_exe()?;
    let working_directory = exe
        .parent()
        .ok_or_else(|| io::Error::other("Could not locate the RustyKanali folder."))?;
    let _apartment = ComApartment::initialize().map_err(shell_error)?;
    // The COM objects and all their calls stay on this initialized thread.
    let persist = (|| unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(PCWSTR(wide(&exe).as_ptr()))?;
        link.SetWorkingDirectory(PCWSTR(wide(working_directory).as_ptr()))?;
        link.SetIconLocation(PCWSTR(wide(&exe).as_ptr()), 0)?;
        link.SetDescription(w!("Open RustyKanali"))?;
        link.cast::<IPersistFile>()
    })();
    let persist = persist.map_err(shell_error)?;

    static NEXT: AtomicU64 = AtomicU64::new(0);
    let temporary = loop {
        let candidate = directory.join(format!(
            ".rustykanali-shortcut-{}-{}.lnk",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(_) => break candidate,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    };
    let source = wide(&temporary);
    let result = unsafe { persist.Save(PCWSTR(source.as_ptr()), false) }
        .and_then(|()| publish(directory, &source));
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result.map_err(shell_error)
}

fn shell_error(error: windows::core::Error) -> io::Error {
    if error.code() == HRESULT::from_win32(ERROR_ACCESS_DENIED.0) {
        io::Error::from_raw_os_error(ERROR_ACCESS_DENIED.0 as i32)
    } else {
        io::Error::other(error)
    }
}

fn publish(directory: &Path, source: &[u16]) -> windows::core::Result<PathBuf> {
    // MoveFileW keeps any existing shortcut intact, even if another create races us.
    for index in 1_u64.. {
        let name = if index == 1 {
            "RustyKanali.lnk".into()
        } else {
            format!("RustyKanali ({index}).lnk")
        };
        let destination = directory.join(name);
        match unsafe { MoveFileW(PCWSTR(source.as_ptr()), PCWSTR(wide(&destination).as_ptr())) } {
            Ok(()) => return Ok(destination),
            Err(error)
                if [ERROR_FILE_EXISTS, ERROR_ALREADY_EXISTS]
                    .into_iter()
                    .any(|code| error.code() == HRESULT::from_win32(code.0)) => {}
            Err(error) => return Err(error),
        }
    }
    unreachable!()
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

struct ComApartment;

impl ComApartment {
    fn initialize() -> windows::core::Result<Self> {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
        Ok(Self)
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

#[cfg(test)]
#[path = "../../tests/unit/shortcut.rs"]
mod tests;
