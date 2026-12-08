//! The RustyKanali Windows service.
//!
//! The service holds the USB link to the display without a signed-in
//! desktop, so playback survives sign-out and restarts. The desktop talks to
//! it over a local named pipe.
//!
//! The service runs the executable that the installer puts in Program Files,
//! the same file as the desktop. The installer stops the service before it
//! replaces that file and removes the service when RustyKanali is removed.

pub mod host;
pub mod ipc;
pub mod pipe;
pub mod playback;
pub mod registry;
pub mod scm;

use std::ffi::OsStr;
use std::fs;
use std::path::PathBuf;

use windows_sys::Win32::System::Services::{SERVICE_START, SERVICE_STOP};

use self::host::{RESTORE_ARGUMENT, START_ARGUMENT};
use self::ipc::Request;
use self::scm::State;
use crate::error::{Context, Result};
use crate::windows::usbprint::PlaybackStop;

pub use self::host::dispatch;
pub use self::pipe::call;

/// Why a copy outside the install folder cannot install the service.
pub const NOT_INSTALLED: &str =
    "Install RustyKanali with its installer to use the Windows service.";

/// The process ID of the running service. `Ok(None)` means the service is
/// not installed or is stopped, so the desktop plays media in its own worker.
pub fn running_pid() -> Result<Option<u32>> {
    match scm::state()? {
        None | Some(State::Stopped) => Ok(None),
        Some(State::Running { pid }) => Ok(Some(pid)),
        Some(_) => Err("Wait for the Windows service to finish changing state.".into()),
    }
}

/// Stops playback in the service, or in the desktop's worker process when
/// no service is running.
pub fn stop_playback() -> Result<()> {
    match running_pid()? {
        Some(pid) => call(pid, &Request::Stop)?.into_done(),
        None => PlaybackStop::request_stop(),
    }
}

/// Saves the display for the service to use. Runs elevated when the service
/// is stopped, because only administrators can write its settings then.
pub fn set_stopped_preference(key: &str) -> Result<()> {
    match scm::state()? {
        Some(State::Running { pid }) => call(pid, &Request::SelectDisplay(key.into()))?.into_done(),
        Some(State::Stopped) => {
            registry::ensure_parameters().context("Could not create the service settings.")?;
            registry::save_preferred_display(key).context("Could not save the selected display.")
        }
        _ => Err("The Windows service is unavailable or changing state.".into()),
    }
}

/// An elevated change to the service. The desktop runs these in a separate
/// elevated process with the command name as its argument.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceChange {
    Install,
    Uninstall,
    Start,
    Stop,
    Startup(bool),
}

impl ServiceChange {
    const ALL: [Self; 6] = [
        Self::Install,
        Self::Uninstall,
        Self::Start,
        Self::Stop,
        Self::Startup(true),
        Self::Startup(false),
    ];

    pub fn command(self) -> &'static str {
        match self {
            Self::Install => "install-service",
            Self::Uninstall => "uninstall-service",
            Self::Start => "start-service",
            Self::Stop => "stop-service",
            Self::Startup(true) => "service-startup-on",
            Self::Startup(false) => "service-startup-off",
        }
    }

    pub fn parse(command: &OsStr) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|change| command == change.command())
    }

    /// Whether the command accepts the display to play on.
    pub fn takes_display(self) -> bool {
        matches!(self, Self::Install | Self::Start)
    }

    pub fn success(self) -> &'static str {
        match self {
            Self::Install => "Windows service installed.",
            Self::Uninstall => "Windows service uninstalled.",
            Self::Start => "Windows service started.",
            Self::Stop => "Windows service stopped.",
            Self::Startup(true) => "The service will start with Windows.",
            Self::Startup(false) => "The service is set to manual startup.",
        }
    }
}

/// Applies a service change. Requires administrator rights.
/// `preferred` is the display that the service should play on.
pub fn manage(change: ServiceChange, preferred: Option<&str>) -> Result<()> {
    let result = match change {
        ServiceChange::Install => install(preferred),
        ServiceChange::Uninstall => uninstall(),
        ServiceChange::Start => start(preferred),
        ServiceChange::Stop => scm::stop(&scm::open_installed(SERVICE_STOP)?),
        ServiceChange::Startup(enabled) => scm::set_automatic_startup(enabled),
    };
    match &result {
        Ok(()) => log::info!("{}", change.success()),
        Err(error) => log::error!("Service change {} failed. {error}", change.command()),
    }
    result
}

/// Where the installer puts the executable.
fn installed_executable() -> Result<PathBuf> {
    Ok(crate::settings::program_files()
        .context("Could not locate Program Files.")?
        .join("RustyKanali")
        .join("RustyKanali.exe"))
}

/// Whether this process runs the installed executable. Only that copy may
/// become the service: Program Files is writable by administrators only,
/// while a downloaded copy could be replaced by any program of the user.
pub fn runs_installed_executable() -> bool {
    let canonical = |path: Result<PathBuf>| path.ok().and_then(|path| fs::canonicalize(path).ok());
    let running = canonical(std::env::current_exe().context("Could not locate RustyKanali."));
    running.is_some() && running == canonical(installed_executable())
}

/// Runs before the installer stops the service. Records whether the service
/// was running, so `after_install` can start it again.
pub fn before_install() -> Result<()> {
    if !matches!(scm::state()?, Some(State::Running { .. })) {
        return Ok(());
    }
    registry::ensure_parameters().context("Could not create the service settings.")?;
    registry::set_resume_after_install(true).context("Could not save the service state.")
}

/// Runs after the installer copied the files. The installer stops the service
/// before it replaces the executable. Starts it again when it was running
/// before the installer or starts with Windows.
pub fn after_install() -> Result<()> {
    let Some(state) = scm::state()? else {
        return Ok(());
    };
    let resume = registry::resume_after_install().context("Could not read the service state.")?;
    if state == State::Stopped && (resume || scm::automatic_startup()?) {
        scm::start(&scm::open_installed(SERVICE_START)?, START_ARGUMENT)?;
        log::info!("Service started after installation.");
    }
    if resume {
        registry::set_resume_after_install(false).context("Could not save the service state.")?;
    }
    Ok(())
}

fn configure(preferred: Option<&str>) -> Result<()> {
    registry::ensure_parameters().context("Could not create the service settings.")?;
    scm::ensure_recovery()?;
    if let Some(key) = preferred {
        registry::save_preferred_display(key).context("Could not save the selected display.")?;
    }
    Ok(())
}

fn install(preferred: Option<&str>) -> Result<()> {
    if scm::state()?.is_some() {
        return Err("RustyKanali is already installed as a service.".into());
    }
    if !runs_installed_executable() {
        return Err(NOT_INSTALLED.into());
    }
    let service = scm::create(&installed_executable()?)?;
    configure(preferred)?;
    let pid = scm::start(&service, RESTORE_ARGUMENT)?;
    // The desktop's worker releases the display, then the service resumes
    // the same media.
    PlaybackStop::handoff()?;
    call(pid, &Request::Restore)?.into_done()
}

fn start(preferred: Option<&str>) -> Result<()> {
    let service = scm::open_installed(SERVICE_START)?;
    configure(preferred)?;
    scm::start(&service, START_ARGUMENT)?;
    PlaybackStop::handoff()
}

fn uninstall() -> Result<()> {
    let Some(service) = scm::open_for_removal()? else {
        return Ok(());
    };
    scm::stop(&service)?;
    scm::delete(&service)
}
