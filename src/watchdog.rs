//! A last-resort guard against hung USB driver calls.
//!
//! Transfers already time out on their own. Some driver calls, such as
//! opening a device or cancelling a request, are synchronous and can block
//! forever when the display firmware hangs. No thread can interrupt them, so
//! when a guarded call overruns its deadline the process exits. The system
//! then closes the device handle, and the service manager restarts the
//! service.

use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::Duration;

/// Runs `work` and ends the process if it takes longer than `seconds`.
pub fn deadline<T>(seconds: u64, work: impl FnOnce() -> T) -> T {
    watched(seconds, |_| work())
}

/// Runs `work` and ends the process if `seconds` pass without a heartbeat.
/// `work` sends `()` on the given sender to report progress.
pub fn watched<T>(seconds: u64, work: impl FnOnce(&Sender<()>) -> T) -> T {
    let (heartbeat, beats) = mpsc::channel::<()>();
    let guard = std::thread::spawn(move || {
        loop {
            match beats.recv_timeout(Duration::from_secs(seconds)) {
                Ok(()) => {}
                Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {
                    log::error!(
                        "A USB driver call exceeded its {seconds}-second deadline. \
                         Exiting so the system can release the device."
                    );
                    eprintln!("The USB driver exceeded the {seconds}-second deadline.");
                    #[cfg(windows)]
                    crate::windows::service::host::report_stopped_if_stopping();
                    std::process::exit(1);
                }
            }
        }
    });
    let result = work(&heartbeat);
    drop(heartbeat);
    // The guard only panics if logging panics, and then the process is
    // already failing.
    let _ = guard.join();
    result
}
