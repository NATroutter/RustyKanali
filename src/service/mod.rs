//! The background playback service.
//!
//! The service holds the USB link to the display without a signed-in
//! desktop, so playback survives sign-out and restarts. On Windows it is a
//! Windows service reached over a named pipe. On Linux it is a systemd system
//! service reached over a Unix socket. Both run the playback loop in
//! [`playback`] and speak the messages in [`ipc`].

pub mod ipc;
mod overlay;
pub mod playback;

use std::ffi::OsStr;

#[cfg(target_os = "linux")]
use crate::linux::service as platform;
#[cfg(windows)]
use crate::windows::service as platform;

use self::ipc::Request;
use crate::device::PlaybackStop;
use crate::error::Result;

pub use self::platform::{
    NOT_INSTALLED, automatic_startup, call, manage, preferred_display, run,
    runs_installed_executable, save_preferred_display, set_stopped_preference, state,
};
#[cfg(windows)]
pub use self::platform::{after_install, before_install, installed_executable};

/// What the platform calls the service in messages.
#[cfg(windows)]
pub const NAME: &str = "Windows service";
#[cfg(target_os = "linux")]
pub const NAME: &str = "system service";

/// The service state as the desktop presents it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Stopped,
    Starting,
    Stopping,
    Running {
        pid: u32,
    },
    /// Paused, failed or changing to a state RustyKanali never requests.
    Other,
}

/// The process ID of the running service. `Ok(None)` means the service is
/// not installed or is stopped, so the desktop plays media in its own worker.
pub fn running_pid() -> Result<Option<u32>> {
    match state()? {
        None | Some(State::Stopped) => Ok(None),
        Some(State::Running { pid }) => Ok(Some(pid)),
        Some(_) => Err(format!("Wait for the {NAME} to finish changing state.").into()),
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

/// A change to the service that needs administrator rights. The desktop runs
/// these in a separate elevated process with the command name as its
/// argument.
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

    #[cfg(windows)]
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

    #[cfg(target_os = "linux")]
    pub fn success(self) -> &'static str {
        match self {
            Self::Install => "System service enabled.",
            Self::Uninstall => "System service disabled.",
            Self::Start => "System service started.",
            Self::Stop => "System service stopped.",
            Self::Startup(true) => "The service will start with the system.",
            Self::Startup(false) => "The service is set to manual startup.",
        }
    }
}
