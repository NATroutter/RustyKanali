//! Helpers for child processes on every platform.

use std::process::Command;

pub trait CommandExt {
    /// Keeps a console program from opening a window. Only Windows opens
    /// one, so elsewhere this changes nothing.
    fn no_window(&mut self) -> &mut Self;
}

impl CommandExt for Command {
    #[cfg(windows)]
    fn no_window(&mut self) -> &mut Self {
        use std::os::windows::process::CommandExt as _;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        self.creation_flags(CREATE_NO_WINDOW)
    }

    #[cfg(not(windows))]
    fn no_window(&mut self) -> &mut Self {
        self
    }
}
