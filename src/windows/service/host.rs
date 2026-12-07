//! The Windows service process: Service Control Manager registration,
//! status reports and the request server.

use std::ffi::c_void;
use std::io;
use std::ptr;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::time::Duration;

use windows_sys::Win32::Foundation::{ERROR_CALL_NOT_IMPLEMENTED, ERROR_GEN_FAILURE, NO_ERROR};
use windows_sys::Win32::System::Services::{
    RegisterServiceCtrlHandlerExW, SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP,
    SERVICE_CONTROL_INTERROGATE, SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_RUNNING,
    SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STOP_PENDING, SERVICE_STOPPED,
    SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS, SetServiceStatus, StartServiceCtrlDispatcherW,
};
use windows_sys::core::{PWSTR, w};

use super::ipc::{Request, Response};
use super::pipe::{PIPE_NAME, Server};
use super::playback::{self, Host, Job};
use super::update::BUILD_ID;
use crate::error::{Context, Result};
use crate::windows::overlapped::Event;

/// The argument the installer starts the service with to resume the media
/// that the desktop's own worker was playing.
pub const RESTORE_ARGUMENT: &str = "restore";
/// The argument for every other start.
pub const START_ARGUMENT: &str = "start";

/// Time the Service Control Manager waits between pending status reports.
const WAIT_HINT_MS: u32 = 8000;
/// How often a waiting thread checks whether the service is stopping.
const STOP_POLL: Duration = Duration::from_millis(200);
/// Interval of stop-pending reports while the playback thread finishes.
const STOP_PROGRESS: Duration = Duration::from_secs(1);

static STOPPING: AtomicBool = AtomicBool::new(false);
/// Set together with `STOPPING` so the pipe server wakes at once.
static STOP: OnceLock<Event> = OnceLock::new();
static STATUS: AtomicPtr<c_void> = AtomicPtr::new(ptr::null_mut());

/// Hands the process to the Service Control Manager. Returns when the
/// service has stopped.
pub fn dispatch() -> Result<()> {
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: w!("RustyKanali").cast_mut(),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW {
            lpServiceName: ptr::null_mut(),
            lpServiceProc: None,
        },
    ];
    if unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } == 0 {
        return Err(io::Error::last_os_error())
            .context("Could not connect to the Windows Service Control Manager.");
    }
    Ok(())
}

fn stopping() -> bool {
    STOPPING.load(Ordering::Acquire)
}

unsafe extern "system" fn control(
    control: u32,
    _event: u32,
    _data: *mut c_void,
    _context: *mut c_void,
) -> u32 {
    match control {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            log::info!("Service stop requested.");
            STOPPING.store(true, Ordering::Release);
            if let Some(stop) = STOP.get() {
                stop.set();
            }
            NO_ERROR
        }
        SERVICE_CONTROL_INTERROGATE => NO_ERROR,
        _ => ERROR_CALL_NOT_IMPLEMENTED,
    }
}

fn report(state: u32, exit_code: u32, checkpoint: u32) {
    let handle = STATUS.load(Ordering::Acquire);
    if handle.is_null() {
        return;
    }
    let pending = matches!(state, SERVICE_START_PENDING | SERVICE_STOP_PENDING);
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: if state == SERVICE_RUNNING {
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN
        } else {
            0
        },
        dwWin32ExitCode: exit_code,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: checkpoint,
        dwWaitHint: if pending { WAIT_HINT_MS } else { 0 },
    };
    if unsafe { SetServiceStatus(handle, &status) } == 0 {
        log::warn!(
            "Could not report the service state. {}",
            io::Error::last_os_error()
        );
    }
}

/// Called by the USB watchdog before it ends the process. A driver call that
/// hangs while the service stops must not count as a service failure, or
/// Windows would restart the service that the user just stopped.
pub(crate) fn report_stopped_if_stopping() {
    if stopping() {
        report(SERVICE_STOPPED, NO_ERROR, 0);
    }
}

unsafe extern "system" fn service_main(argument_count: u32, arguments: *mut PWSTR) {
    let stop = match Event::new() {
        Ok(event) => STOP.get_or_init(|| event),
        Err(error) => {
            log::error!("Could not create the service stop event. {error}");
            return;
        }
    };
    let handle =
        unsafe { RegisterServiceCtrlHandlerExW(w!("RustyKanali"), Some(control), ptr::null()) };
    if handle.is_null() {
        log::error!(
            "Could not register the service control handler. {}",
            io::Error::last_os_error()
        );
        return;
    }
    STATUS.store(handle, Ordering::Release);
    report(SERVICE_START_PENDING, NO_ERROR, 1);

    // The first argument is the service name. The rest come from StartServiceW.
    let restore_on_install = (1..argument_count as usize).any(|index| {
        let argument = unsafe { *arguments.add(index) };
        unsafe { crate::windows::string_from_wide(argument) }.as_deref() == Some(RESTORE_ARGUMENT)
    });
    log::info!("Service starting (restore on install: {restore_on_install}).");
    let exit_code = match serve(stop, restore_on_install) {
        Ok(()) => {
            log::info!("Service stopped.");
            NO_ERROR
        }
        Err(error) => {
            log::error!("Service failed. {error}");
            // A nonzero exit code makes Windows apply the recovery actions.
            error
                .raw_os_error()
                .and_then(|code| u32::try_from(code).ok())
                .filter(|&code| code != NO_ERROR)
                .unwrap_or(ERROR_GEN_FAILURE)
        }
    };
    report(SERVICE_STOPPED, exit_code, 0);
}

fn serve(stop: &Event, restore_on_install: bool) -> io::Result<()> {
    let server = Server::create(PIPE_NAME)?;
    let (jobs, receive) = mpsc::sync_channel::<Job>(1);
    // The thread drops `finished` when it ends, which wakes the wait below.
    let (finished, worker_done) = mpsc::channel::<()>();
    let worker = std::thread::Builder::new()
        .name("playback".into())
        .spawn(move || {
            let _finished = finished;
            playback::run(
                receive,
                Host::Service { restore_on_install },
                stopping,
                |_| {},
            );
        })?;
    report(SERVICE_RUNNING, NO_ERROR, 0);

    let result = server.serve(stop, |request| match request {
        // Answered here so an upgrade can confirm the build while the
        // playback thread is busy with the display.
        Request::BuildId => Some(Ok(Response::Build(BUILD_ID.into()))),
        request => forward(&jobs, request),
    });
    if let Err(error) = &result {
        log::error!("The service pipe failed. {error}");
    }

    // Dropping the sender also ends the playback loop if the pipe failed.
    drop(jobs);
    let mut checkpoint = 1;
    while worker_done.recv_timeout(STOP_PROGRESS) == Err(RecvTimeoutError::Timeout) {
        report(SERVICE_STOP_PENDING, NO_ERROR, checkpoint);
        checkpoint += 1;
    }
    worker
        .join()
        .map_err(|_| io::Error::other("The playback thread panicked."))?;
    result
}

/// Passes a request to the playback thread and waits for the reply.
/// Returns `None` when the service stops first.
fn forward(jobs: &SyncSender<Job>, request: Request) -> Option<Result<Response>> {
    let (reply, response) = mpsc::sync_channel(1);
    if jobs.send((request, reply)).is_err() {
        return Some(Err("The playback thread is not running.".into()));
    }
    while !stopping() {
        match response.recv_timeout(STOP_POLL) {
            Ok(result) => return Some(result),
            Err(RecvTimeoutError::Disconnected) => {
                return Some(Err("The playback thread stopped.".into()));
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
    None
}
