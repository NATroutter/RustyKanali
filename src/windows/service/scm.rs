//! The Windows Service Control Manager.

use std::io;
use std::path::Path;
use std::ptr;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_CANNOT_ACCEPT_CTRL, ERROR_SERVICE_DOES_NOT_EXIST,
    ERROR_SERVICE_NOT_ACTIVE,
};
use windows_sys::Win32::Storage::FileSystem::DELETE;
use windows_sys::Win32::System::Services::{
    ChangeServiceConfig2W, ChangeServiceConfigW, CloseServiceHandle, ControlService,
    CreateServiceW, DeleteService, OpenSCManagerW, OpenServiceW, QUERY_SERVICE_CONFIGW,
    QueryServiceConfig2W, QueryServiceConfigW, QueryServiceStatusEx, SC_ACTION, SC_ACTION_RESTART,
    SC_HANDLE, SC_MANAGER_CONNECT, SC_MANAGER_CREATE_SERVICE, SC_STATUS_PROCESS_INFO,
    SERVICE_AUTO_START, SERVICE_CHANGE_CONFIG, SERVICE_CONFIG_FAILURE_ACTIONS,
    SERVICE_CONFIG_FAILURE_ACTIONS_FLAG, SERVICE_CONTROL_STOP, SERVICE_DEMAND_START,
    SERVICE_ERROR_NORMAL, SERVICE_FAILURE_ACTIONS_FLAG, SERVICE_FAILURE_ACTIONSW,
    SERVICE_NO_CHANGE, SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START,
    SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STATUS_PROCESS, SERVICE_STOP,
    SERVICE_STOP_PENDING, SERVICE_STOPPED, SERVICE_WIN32_OWN_PROCESS, StartServiceW,
};
use windows_sys::core::{PCWSTR, w};

use crate::error::{Context, Result};

pub const SERVICE_NAME: &str = "RustyKanali";
const SERVICE_NAME_WIDE: PCWSTR = w!("RustyKanali");
const DISPLAY_NAME: PCWSTR = w!("RustyKanali Display Playback");
const ACCOUNT: PCWSTR = w!("NT AUTHORITY\\LocalService");
const START_TIMEOUT: Duration = Duration::from_secs(10);
const STOP_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_INTERVAL: Duration = Duration::from_millis(50);
/// Restart delays after the first, second and later failures.
const RESTART_DELAYS_MS: [u32; 3] = [5_000, 15_000, 60_000];
/// Seconds without failures after which Windows resets the failure count.
const FAILURE_RESET_SECONDS: u32 = 3600;
/// Upper bound for variable-size configuration queries.
const MAX_CONFIG_SIZE: u32 = 8192;

/// An open Service Control Manager or service handle.
pub struct ScHandle(SC_HANDLE);

impl Drop for ScHandle {
    fn drop(&mut self) {
        unsafe { CloseServiceHandle(self.0) };
    }
}

fn manager(access: u32) -> Result<ScHandle> {
    let handle = unsafe { OpenSCManagerW(ptr::null(), ptr::null(), access) };
    if handle.is_null() {
        return Err(io::Error::last_os_error())
            .context("Could not open the Windows Service Control Manager.");
    }
    Ok(ScHandle(handle))
}

/// Opens the RustyKanali service. `Ok(None)` means it is not installed.
pub fn open(access: u32) -> Result<Option<ScHandle>> {
    let manager = manager(SC_MANAGER_CONNECT)?;
    let handle = unsafe { OpenServiceW(manager.0, SERVICE_NAME_WIDE, access) };
    if handle.is_null() {
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_SERVICE_DOES_NOT_EXIST as i32) {
            return Ok(None);
        }
        return Err(error).context("Could not open the RustyKanali service.");
    }
    Ok(Some(ScHandle(handle)))
}

pub fn open_installed(access: u32) -> Result<ScHandle> {
    open(access)?.ok_or_else(|| "The RustyKanali service is not installed.".into())
}

pub fn open_for_removal() -> Result<Option<ScHandle>> {
    open(SERVICE_STOP | SERVICE_QUERY_STATUS | DELETE)
}

/// The service state as the desktop presents it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Stopped,
    Starting,
    Stopping,
    Running {
        pid: u32,
    },
    /// Paused or changing pause state. RustyKanali never requests these.
    Other,
}

impl State {
    fn from_status(status: &SERVICE_STATUS_PROCESS) -> Self {
        match status.dwCurrentState {
            SERVICE_STOPPED => Self::Stopped,
            SERVICE_START_PENDING => Self::Starting,
            SERVICE_STOP_PENDING => Self::Stopping,
            // The process ID is set once the service process exists.
            SERVICE_RUNNING if status.dwProcessId != 0 => Self::Running {
                pid: status.dwProcessId,
            },
            SERVICE_RUNNING => Self::Starting,
            _ => Self::Other,
        }
    }
}

/// The raw service status. `Ok(None)` means the service is not installed.
pub fn status() -> Result<Option<SERVICE_STATUS_PROCESS>> {
    let Some(service) = open(SERVICE_QUERY_STATUS)? else {
        return Ok(None);
    };
    let mut status = SERVICE_STATUS_PROCESS::default();
    let mut needed = 0;
    let queried = unsafe {
        QueryServiceStatusEx(
            service.0,
            SC_STATUS_PROCESS_INFO,
            ptr::from_mut(&mut status).cast(),
            size_of::<SERVICE_STATUS_PROCESS>() as u32,
            &mut needed,
        )
    };
    if queried == 0 {
        return Err(io::Error::last_os_error()).context("Could not query the service status.");
    }
    Ok(Some(status))
}

/// The service state. `Ok(None)` means the service is not installed.
pub fn state() -> Result<Option<State>> {
    Ok(status()?.as_ref().map(State::from_status))
}

/// Reads the service configuration.
pub fn with_config<T>(read: impl FnOnce(&QUERY_SERVICE_CONFIGW) -> Result<T>) -> Result<T> {
    let service = open_installed(SERVICE_QUERY_CONFIG)?;
    let mut needed = 0;
    unsafe { QueryServiceConfigW(service.0, ptr::null_mut(), 0, &mut needed) };
    if !(size_of::<QUERY_SERVICE_CONFIGW>() as u32..=MAX_CONFIG_SIZE).contains(&needed) {
        return Err(io::Error::last_os_error())
            .context("Could not size the service configuration.");
    }
    // usize elements keep the buffer aligned for the pointer fields.
    let mut buffer = vec![0_usize; (needed as usize).div_ceil(size_of::<usize>())];
    let config = buffer.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>();
    if unsafe { QueryServiceConfigW(service.0, config, needed, &mut needed) } == 0 {
        return Err(io::Error::last_os_error())
            .context("Could not read the service configuration.");
    }
    read(unsafe { &*config })
}

pub fn automatic_startup() -> Result<bool> {
    with_config(|config| Ok(config.dwStartType == SERVICE_AUTO_START))
}

pub fn set_automatic_startup(enabled: bool) -> Result<()> {
    let service = open_installed(SERVICE_CHANGE_CONFIG)?;
    let start = if enabled {
        SERVICE_AUTO_START
    } else {
        SERVICE_DEMAND_START
    };
    let changed = unsafe {
        ChangeServiceConfigW(
            service.0,
            SERVICE_NO_CHANGE,
            start,
            SERVICE_NO_CHANGE,
            ptr::null(),
            ptr::null(),
            ptr::null_mut(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
        )
    };
    if changed == 0 {
        return Err(io::Error::last_os_error()).context("Could not change the service startup.");
    }
    Ok(())
}

/// Makes Windows restart the service after failures, unless recovery
/// actions are already configured.
pub fn ensure_recovery() -> Result<()> {
    let service = open_installed(SERVICE_QUERY_CONFIG | SERVICE_CHANGE_CONFIG | SERVICE_START)?;
    let mut needed = 0;
    unsafe {
        QueryServiceConfig2W(
            service.0,
            SERVICE_CONFIG_FAILURE_ACTIONS,
            ptr::null_mut(),
            0,
            &mut needed,
        )
    };
    if !(size_of::<SERVICE_FAILURE_ACTIONSW>() as u32..=MAX_CONFIG_SIZE).contains(&needed) {
        return Err(io::Error::last_os_error())
            .context("Could not size the service recovery settings.");
    }
    let mut buffer = vec![0_usize; (needed as usize).div_ceil(size_of::<usize>())];
    let current = buffer.as_mut_ptr().cast::<SERVICE_FAILURE_ACTIONSW>();
    let queried = unsafe {
        QueryServiceConfig2W(
            service.0,
            SERVICE_CONFIG_FAILURE_ACTIONS,
            current.cast(),
            needed,
            &mut needed,
        )
    };
    if queried == 0 {
        return Err(io::Error::last_os_error())
            .context("Could not read the service recovery settings.");
    }
    if unsafe { (*current).cActions } != 0 {
        return Ok(());
    }

    // Also recover when the service stops itself with an error, for example
    // after the USB watchdog ends a hung driver call.
    let flag = SERVICE_FAILURE_ACTIONS_FLAG {
        fFailureActionsOnNonCrashFailures: 1,
    };
    let mut actions = RESTART_DELAYS_MS.map(|delay| SC_ACTION {
        Type: SC_ACTION_RESTART,
        Delay: delay,
    });
    let recovery = SERVICE_FAILURE_ACTIONSW {
        dwResetPeriod: FAILURE_RESET_SECONDS,
        lpRebootMsg: ptr::null_mut(),
        lpCommand: ptr::null_mut(),
        cActions: actions.len() as u32,
        lpsaActions: actions.as_mut_ptr(),
    };
    let configured = unsafe {
        ChangeServiceConfig2W(
            service.0,
            SERVICE_CONFIG_FAILURE_ACTIONS_FLAG,
            ptr::from_ref(&flag).cast(),
        ) != 0
            && ChangeServiceConfig2W(
                service.0,
                SERVICE_CONFIG_FAILURE_ACTIONS,
                ptr::from_ref(&recovery).cast(),
            ) != 0
    };
    if !configured {
        return Err(io::Error::last_os_error()).context("Could not configure service recovery.");
    }
    Ok(())
}

/// The command line that the service is registered with.
pub fn command_line(executable: &Path) -> String {
    format!("\"{}\" service", executable.display())
}

/// Registers the service with manual startup under LocalService.
pub fn create(executable: &Path) -> Result<ScHandle> {
    let manager = manager(SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE)?;
    let command: Vec<u16> = command_line(executable).encode_utf16().chain([0]).collect();
    let handle = unsafe {
        CreateServiceW(
            manager.0,
            SERVICE_NAME_WIDE,
            DISPLAY_NAME,
            SERVICE_START | DELETE,
            SERVICE_WIN32_OWN_PROCESS,
            SERVICE_DEMAND_START,
            SERVICE_ERROR_NORMAL,
            command.as_ptr(),
            ptr::null(),
            ptr::null_mut(),
            ptr::null(),
            ACCOUNT,
            ptr::null(),
        )
    };
    if handle.is_null() {
        return Err(io::Error::last_os_error()).context("Could not register the service.");
    }
    Ok(ScHandle(handle))
}

pub fn delete(service: &ScHandle) -> Result<()> {
    if unsafe { DeleteService(service.0) } == 0 {
        return Err(io::Error::last_os_error()).context("Could not remove the service.");
    }
    Ok(())
}

/// Starts the service with one argument and waits until it runs.
/// Returns the service process ID.
pub fn start(service: &ScHandle, argument: &str) -> Result<u32> {
    let name: Vec<u16> = SERVICE_NAME.encode_utf16().chain([0]).collect();
    let argument: Vec<u16> = argument.encode_utf16().chain([0]).collect();
    let arguments = [name.as_ptr(), argument.as_ptr()];
    if unsafe { StartServiceW(service.0, arguments.len() as u32, arguments.as_ptr()) } == 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_SERVICE_ALREADY_RUNNING as i32) {
            return Err(error).context("The service could not start.");
        }
    }
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        match state()? {
            Some(State::Running { pid }) => return Ok(pid),
            Some(State::Starting) if Instant::now() < deadline => {
                std::thread::sleep(POLL_INTERVAL);
            }
            _ => return Err("The service did not reach the running state.".into()),
        }
    }
}

/// Asks the service to stop and waits until it has.
pub fn stop(service: &ScHandle) -> Result<()> {
    let mut status = SERVICE_STATUS::default();
    if unsafe { ControlService(service.0, SERVICE_CONTROL_STOP, &mut status) } == 0 {
        let error = io::Error::last_os_error();
        let already_stopping = [ERROR_SERVICE_NOT_ACTIVE, ERROR_SERVICE_CANNOT_ACCEPT_CTRL]
            .iter()
            .any(|&code| error.raw_os_error() == Some(code as i32));
        if !already_stopping {
            return Err(error).context("The service could not stop.");
        }
    }
    let deadline = Instant::now() + STOP_TIMEOUT;
    while !matches!(state()?, None | Some(State::Stopped)) {
        if Instant::now() >= deadline {
            return Err("The service is still stopping. Try again after playback finishes.".into());
        }
        std::thread::sleep(POLL_INTERVAL);
    }
    Ok(())
}
