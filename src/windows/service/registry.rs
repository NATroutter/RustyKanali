//! Service settings in the registry.
//!
//! The installer runs elevated, but the service runs as LocalService, so the
//! display preference lives in the service's Parameters key with an ACL that
//! lets LocalService write it and interactive users read it.

use std::io;
use std::ptr;

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_SET_VALUE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
    RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW,
    RegOpenKeyExW, RegSetValueExW,
};
use windows_sys::core::{PCWSTR, w};

use crate::device::{self, MAX_DISPLAY_KEY};
use crate::windows::security::SecurityDescriptor;

const PARAMETERS: PCWSTR = w!(r"SYSTEM\CurrentControlSet\Services\RustyKanali\Parameters");
const PREFERRED_DISPLAY: PCWSTR = w!("PreferredDisplay");
const RESUME_AFTER_INSTALL: PCWSTR = w!("ResumeAfterInstall");
/// SYSTEM and administrators: full access. LocalService: read and write.
/// Interactive users: read.
const PARAMETERS_SDDL: &str = "D:P(A;;KA;;;SY)(A;;KA;;;BA)(A;;KRKW;;;LS)(A;;KR;;;IU)";

struct RegistryKey(HKEY);

impl Drop for RegistryKey {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

fn status(code: u32) -> io::Result<()> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}

fn invalid_preference() -> io::Error {
    io::Error::other("Invalid service display preference.")
}

/// Creates the Parameters key with its ACL. Runs elevated during install,
/// start and when the display of a stopped service changes. An existing key
/// keeps its ACL.
pub fn ensure_parameters() -> io::Result<()> {
    let security = SecurityDescriptor::from_sddl(PARAMETERS_SDDL)?;
    let attributes = security.attributes();
    let mut key = ptr::null_mut();
    status(unsafe {
        RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            PARAMETERS,
            0,
            ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            &attributes,
            &mut key,
            ptr::null_mut(),
        )
    })?;
    drop(RegistryKey(key));
    Ok(())
}

pub fn preferred_display() -> io::Result<Option<String>> {
    let mut value = [0_u16; MAX_DISPLAY_KEY + 1];
    let mut bytes = size_of_val(&value) as u32;
    let code = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PARAMETERS,
            PREFERRED_DISPLAY,
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            value.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if code == ERROR_FILE_NOT_FOUND || code == ERROR_PATH_NOT_FOUND {
        return Ok(None);
    }
    status(code)?;
    let length = value
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(value.len());
    let key = String::from_utf16(&value[..length]).map_err(|_| invalid_preference())?;
    if !device::valid_display_key(&key) {
        return Err(invalid_preference());
    }
    Ok(Some(key))
}

/// Remembers across an installer run that the service was running before the
/// installer stopped it.
pub fn set_resume_after_install(resume: bool) -> io::Result<()> {
    let handle = open_for_writing()?;
    if resume {
        let value = 1_u32.to_le_bytes();
        status(unsafe {
            RegSetValueExW(
                handle.0,
                RESUME_AFTER_INSTALL,
                0,
                REG_DWORD,
                value.as_ptr(),
                value.len() as u32,
            )
        })
    } else {
        match unsafe { RegDeleteValueW(handle.0, RESUME_AFTER_INSTALL) } {
            ERROR_FILE_NOT_FOUND => Ok(()),
            code => status(code),
        }
    }
}

pub fn resume_after_install() -> io::Result<bool> {
    let mut value = 0_u32;
    let mut bytes = size_of_val(&value) as u32;
    let code = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PARAMETERS,
            RESUME_AFTER_INSTALL,
            RRF_RT_REG_DWORD,
            ptr::null_mut(),
            (&raw mut value).cast(),
            &mut bytes,
        )
    };
    if code == ERROR_FILE_NOT_FOUND || code == ERROR_PATH_NOT_FOUND {
        return Ok(false);
    }
    status(code)?;
    Ok(value != 0)
}

/// Whether the installer was told to make a Start menu shortcut. The
/// installer writes the value only then.
pub fn start_menu_shortcut_wanted() -> io::Result<bool> {
    let code = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!(r"SOFTWARE\RustyKanali"),
            w!("StartMenuShortcut"),
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
        )
    };
    if code == ERROR_FILE_NOT_FOUND || code == ERROR_PATH_NOT_FOUND {
        return Ok(false);
    }
    status(code)?;
    Ok(true)
}

fn open_for_writing() -> io::Result<RegistryKey> {
    let mut handle = ptr::null_mut();
    status(unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PARAMETERS,
            0,
            KEY_SET_VALUE,
            &mut handle,
        )
    })?;
    Ok(RegistryKey(handle))
}

pub fn save_preferred_display(key: &str) -> io::Result<()> {
    if !device::valid_display_key(key) {
        return Err(invalid_preference());
    }
    let handle = open_for_writing()?;
    let value: Vec<u16> = key.encode_utf16().chain([0]).collect();
    status(unsafe {
        RegSetValueExW(
            handle.0,
            PREFERRED_DISPLAY,
            0,
            REG_SZ,
            value.as_ptr().cast(),
            (value.len() * size_of::<u16>()) as u32,
        )
    })
}
