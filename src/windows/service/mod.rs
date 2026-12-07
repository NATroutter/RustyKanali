//! The RustyKanali Windows service.
//!
//! The service holds the USB link to the display without a signed-in
//! desktop, so playback survives sign-out and restarts. The desktop talks to
//! it over a local named pipe.

pub mod host;
pub mod ipc;
pub mod pipe;
pub mod playback;
pub mod registry;
pub mod scm;
pub mod update;

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::PathBuf;

use windows_sys::Win32::System::Services::{SERVICE_START, SERVICE_STOP};

use self::host::{RESTORE_ARGUMENT, START_ARGUMENT};
use self::ipc::Request;
use self::scm::State;
use self::update::UpdateLock;
use crate::error::{Context, Result};
use crate::windows::usbprint::PlaybackStop;

pub use self::host::dispatch;
pub use self::pipe::call;

/// The process ID of the running service. `Ok(None)` means the service is
/// not installed, so the desktop plays media in its own worker. An installed
/// service that is not running is an error, because the user chose it.
pub fn installed_pid() -> Result<Option<u32>> {
    match scm::state()? {
        None => Ok(None),
        Some(State::Running { pid }) => Ok(Some(pid)),
        Some(_) => Err("The RustyKanali Windows service is installed but is not running.".into()),
    }
}

/// Stops playback in the service, or in the desktop's worker process when
/// the service is not installed.
pub fn stop_playback() -> Result<()> {
    match installed_pid()? {
        Some(pid) => call(pid, &Request::Stop)?.into_done(),
        None => PlaybackStop::request_stop(),
    }
}

/// Saves the display for the service to use. Runs elevated when the service
/// is stopped, because only administrators can write its settings then.
pub fn set_stopped_preference(key: &str) -> Result<()> {
    let _lock = lock_service_files(false)?;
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
    let lock = lock_service_files(change == ServiceChange::Install)?;
    let result = match change {
        ServiceChange::Install => install(preferred),
        ServiceChange::Uninstall => uninstall(),
        ServiceChange::Start => start(preferred),
        ServiceChange::Stop => scm::stop(&scm::open_installed(SERVICE_STOP)?),
        ServiceChange::Startup(enabled) => scm::set_automatic_startup(enabled),
    };
    drop(lock);
    if change == ServiceChange::Uninstall && result.is_ok() {
        // Fails harmlessly when something else is left in the folder.
        let _ = fs::remove_dir(service_directory()?);
    }
    match &result {
        Ok(()) => log::info!("{}", change.success()),
        Err(error) => log::error!("Service change {} failed. {error}", change.command()),
    }
    result
}

/// The copy of the executable that the service runs.
pub fn installed_executable() -> Result<PathBuf> {
    Ok(service_directory()?.join("RustyKanali.exe"))
}

fn service_directory() -> Result<PathBuf> {
    Ok(crate::settings::program_files()
        .context("Could not locate Program Files.")?
        .join("RustyKanali"))
}

/// Locks the service files against a concurrent update. `Ok(None)` means
/// there is nothing to lock because the folder does not exist.
fn lock_service_files(create: bool) -> Result<Option<UpdateLock>> {
    let directory = service_directory()?;
    if create {
        fs::create_dir_all(&directory).context("Could not create the service folder.")?;
    } else if !directory
        .try_exists()
        .context("Could not inspect the service folder.")?
    {
        return Ok(None);
    }
    UpdateLock::acquire(&directory)
        .map(Some)
        .context("Could not lock the service files.")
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
    let executable = std::env::current_exe().context("Could not locate the running executable.")?;
    let destination = installed_executable()?;
    if executable != destination {
        fs::copy(&executable, &destination)
            .context("Could not copy RustyKanali to Program Files.")?;
    }
    let service = scm::create(&destination)?;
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
    scm::delete(&service)?;
    drop(service);
    match fs::remove_file(installed_executable()?) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            Err(error).context("The service was removed, but its copy in Program Files was not.")
        }
        _ => Ok(()),
    }
}
