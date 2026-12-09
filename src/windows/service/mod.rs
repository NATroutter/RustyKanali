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
pub mod pipe;
pub mod registry;
pub mod scm;

use std::fs;
use std::path::PathBuf;

use windows_sys::Win32::System::Services::{SERVICE_START, SERVICE_STOP};

use self::host::{RESTORE_ARGUMENT, START_ARGUMENT};
use crate::device::PlaybackStop;
use crate::error::{Context, Result};
use crate::service::ipc::Request;
use crate::service::{ServiceChange, State};

pub use self::host::dispatch as run;
pub use self::pipe::call;
pub use self::registry::{preferred_display, save_preferred_display};
pub use self::scm::{automatic_startup, state};

/// Why a copy outside the install folder cannot install the service.
pub const NOT_INSTALLED: &str =
    "Install RustyKanali with its installer to use the Windows service.";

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
pub fn installed_executable() -> Result<PathBuf> {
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
    restore_start_menu_shortcut();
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

/// Versions up to 0.2.0 made an advertised Start menu shortcut of the same
/// name. Removing such a version after an upgrade deletes the new shortcut
/// too. This runs after that removal, so it makes the shortcut again when
/// the user asked for one and it is gone.
fn restore_start_menu_shortcut() {
    match registry::start_menu_shortcut_wanted() {
        Ok(true) => {}
        Ok(false) => return,
        Err(error) => {
            log::warn!("Could not read the shortcut choice. {error}");
            return;
        }
    }
    let programs = match crate::settings::common_programs() {
        Ok(programs) => programs,
        Err(error) => {
            log::warn!("Could not locate the Start menu. {error}");
            return;
        }
    };
    if programs.join("RustyKanali.lnk").exists() {
        return;
    }
    match crate::windows::shortcut::create(&programs) {
        Ok(path) => log::info!("Made the Start menu shortcut again at {}.", path.display()),
        Err(error) => log::warn!("Could not make the Start menu shortcut. {error}"),
    }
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
