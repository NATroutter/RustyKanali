//! The RustyKanali systemd system service.
//!
//! The package installs `rustykanali.service`, disabled. The service runs as
//! the `rustykanali` system user, keeps its settings in its state folder and
//! listens on a Unix socket in its runtime folder. Changes to the unit run as
//! root through pkexec.

use std::fs;
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::time::{Duration, Instant};

use crate::device::PlaybackStop;
use crate::error::{Context, Error, Result};
use crate::service::ipc::{Message, Request, Response};
use crate::service::playback::{self, Host, Job};
use crate::service::{ServiceChange, State};

const UNIT: &str = "rustykanali.service";
/// The account that the unit runs as.
const SERVICE_USER: &str = "rustykanali";
/// Where the package installs the executable.
const INSTALLED_EXECUTABLE: &str = "/usr/bin/rustykanali";
/// The state folder that systemd creates for the unit.
const STATE_DIRECTORY: &str = "/var/lib/rustykanali";
/// The version suffix changes whenever the message encoding changes.
const SOCKET: &str = "/run/rustykanali/playback.v4.sock";
/// Time for a client to send a whole request, media included.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Time for a client to read the reply and acknowledge it.
const REPLY_TIMEOUT: Duration = Duration::from_secs(2);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// How often waiting threads check whether the service is stopping.
const STOP_POLL: Duration = Duration::from_millis(200);
/// The byte a client sends after it has read the whole reply.
const ACKNOWLEDGE: u8 = 0;

/// Why a copy outside the package cannot use the service.
pub const NOT_INSTALLED: &str = "Install the RustyKanali package to use the system service.";

static STOPPING: AtomicBool = AtomicBool::new(false);

fn stopping() -> bool {
    STOPPING.load(Ordering::Acquire)
}

extern "C" fn request_stop(_: libc::c_int) {
    STOPPING.store(true, Ordering::Release);
}

/// The unit properties that RustyKanali reads.
#[derive(Debug, Default, PartialEq, Eq)]
struct Unit {
    loaded: bool,
    enabled: bool,
    active: String,
    pid: u32,
}

fn parse_unit(text: &str) -> Unit {
    let mut unit = Unit::default();
    for line in text.lines() {
        match line.split_once('=') {
            Some(("LoadState", value)) => unit.loaded = value == "loaded",
            Some(("UnitFileState", value)) => unit.enabled = value.starts_with("enabled"),
            Some(("ActiveState", value)) => unit.active = value.to_owned(),
            Some(("MainPID", value)) => unit.pid = value.parse().unwrap_or(0),
            _ => {}
        }
    }
    unit
}

/// The service is installed while it is enabled or running. A disabled,
/// stopped unit counts as not installed, so the desktop offers to enable it.
fn state_of(unit: &Unit) -> Option<State> {
    if !unit.loaded || (!unit.enabled && unit.active == "inactive") {
        return None;
    }
    Some(match unit.active.as_str() {
        "active" | "reloading" if unit.pid != 0 => State::Running { pid: unit.pid },
        "active" | "reloading" | "activating" => State::Starting,
        "deactivating" => State::Stopping,
        "inactive" | "failed" => State::Stopped,
        _ => State::Other,
    })
}

fn unit() -> Result<Option<Unit>> {
    let output = match Command::new("systemctl")
        .args(["show", UNIT, "--no-pager"])
        .args(["--property=LoadState,UnitFileState,ActiveState,MainPID"])
        .output()
    {
        Ok(output) => output,
        // A system without systemd has no service.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(Error::from(error).context("Could not run systemctl.")),
    };
    if !output.status.success() {
        return Ok(None);
    }
    Ok(Some(parse_unit(&String::from_utf8_lossy(&output.stdout))))
}

/// The service state. `Ok(None)` means the service is not installed.
pub fn state() -> Result<Option<State>> {
    Ok(unit()?.as_ref().and_then(state_of))
}

pub fn automatic_startup() -> Result<bool> {
    Ok(unit()?.is_some_and(|unit| unit.enabled))
}

/// Whether this process runs the executable from the package. Only that copy
/// may drive the service, which runs the packaged file.
pub fn runs_installed_executable() -> bool {
    let running = std::env::current_exe().and_then(fs::canonicalize).ok();
    running.is_some() && running == fs::canonicalize(INSTALLED_EXECUTABLE).ok()
}

fn systemctl(arguments: &[&str]) -> Result<()> {
    let status = Command::new("systemctl")
        .args(arguments)
        .arg(UNIT)
        .status()
        .context("Could not run systemctl.")?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("systemctl {} failed ({status}).", arguments.join(" ")).into())
    }
}

/// Applies a service change. Runs as root.
pub fn manage(change: ServiceChange, preferred: Option<&str>) -> Result<()> {
    let result = (|| {
        if let Some(key) = preferred {
            save_preferred_display(key).context("Could not save the selected display.")?;
        }
        match change {
            ServiceChange::Install => {
                if !runs_installed_executable() {
                    return Err(NOT_INSTALLED.into());
                }
                systemctl(&["enable", "--now"])?;
                // The desktop's worker releases the display, then the
                // service resumes the same media.
                PlaybackStop::handoff()?;
                let pid = wait_until_running()?;
                call(pid, &Request::Restore)?.into_done()
            }
            ServiceChange::Uninstall => systemctl(&["disable", "--now"]),
            ServiceChange::Start => {
                systemctl(&["start"])?;
                PlaybackStop::handoff()
            }
            ServiceChange::Stop => systemctl(&["stop"]),
            ServiceChange::Startup(true) => systemctl(&["enable"]),
            ServiceChange::Startup(false) => systemctl(&["disable"]),
        }
    })();
    match &result {
        Ok(()) => log::info!("{}", change.success()),
        Err(error) => log::error!("Service change {} failed. {error}", change.command()),
    }
    result
}

fn wait_until_running() -> Result<u32> {
    let deadline = Instant::now() + CONNECT_TIMEOUT;
    loop {
        if let Some(State::Running { pid }) = state()? {
            return Ok(pid);
        }
        if Instant::now() >= deadline {
            return Err("The system service did not start.".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Saves the display for the service while it is stopped. Runs as root.
pub fn set_stopped_preference(key: &str) -> Result<()> {
    match state()? {
        Some(State::Running { pid }) => call(pid, &Request::SelectDisplay(key.into()))?.into_done(),
        Some(State::Stopped) | None => {
            save_preferred_display(key).context("Could not save the selected display.")
        }
        _ => Err("The system service is changing state.".into()),
    }
}

/// The settings folder of the service.
fn service_directory() -> PathBuf {
    PathBuf::from(STATE_DIRECTORY)
}

/// The display that the service plays on.
pub fn preferred_display() -> io::Result<Option<String>> {
    crate::settings::preferred_display_at(&service_directory())
}

/// Saves the display that the service plays on. Root hands the settings to
/// the service account, so the service can change them later.
pub fn save_preferred_display(key: &str) -> io::Result<()> {
    let directory = service_directory();
    crate::settings::set_preferred_display_at(&directory, key)?;
    if unsafe { libc::geteuid() } == 0 {
        give_to_service(&directory)?;
    }
    Ok(())
}

fn give_to_service(directory: &Path) -> io::Result<()> {
    let name = std::ffi::CString::new(SERVICE_USER)?;
    // SAFETY: getpwnam reads a static record. It is copied at once.
    let account = unsafe { libc::getpwnam(name.as_ptr()) };
    if account.is_null() {
        return Err(io::Error::other(
            "The rustykanali account is missing. Reinstall the RustyKanali package.",
        ));
    }
    let (uid, gid) = unsafe { ((*account).pw_uid, (*account).pw_gid) };
    std::os::unix::fs::chown(directory, Some(uid), Some(gid))?;
    for entry in fs::read_dir(directory)? {
        std::os::unix::fs::chown(entry?.path(), Some(uid), Some(gid))?;
    }
    Ok(())
}

/// Runs the service until systemd stops it.
pub fn run() -> Result<()> {
    // SAFETY: the handler only stores to an atomic.
    unsafe {
        libc::signal(
            libc::SIGTERM,
            request_stop as extern "C" fn(libc::c_int) as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGINT,
            request_stop as extern "C" fn(libc::c_int) as libc::sighandler_t,
        );
    }
    log::info!("Service starting.");
    let listener = listen().context("Could not open the service socket.")?;
    let (jobs, receive) = mpsc::sync_channel::<Job>(1);
    let worker = std::thread::Builder::new()
        .name("playback".into())
        .spawn(move || {
            playback::run(
                receive,
                Host::Service {
                    restore_on_install: false,
                },
                stopping,
                |_| {},
            );
        })
        .context("Could not start the playback thread.")?;
    let result = serve(&listener, |request| forward(&jobs, request));
    drop(jobs);
    let _ = fs::remove_file(SOCKET);
    worker.join().map_err(|_| "The playback thread panicked.")?;
    log::info!("Service stopped.");
    result
}

fn listen() -> io::Result<UnixListener> {
    match fs::remove_file(SOCKET) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let listener = UnixListener::bind(SOCKET)?;
    // Every local user may ask for playback, as on Windows.
    fs::set_permissions(SOCKET, fs::Permissions::from_mode(0o666))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

fn serve(
    listener: &UnixListener,
    mut handle: impl FnMut(Request) -> Option<Result<Response>>,
) -> Result<()> {
    while !stopping() {
        let mut connection = match listener.accept() {
            Ok((connection, _)) => connection,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(STOP_POLL);
                continue;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(Error::from(error).context("The service socket failed.")),
        };
        if connection.set_nonblocking(false).is_err()
            || connection.set_read_timeout(Some(REQUEST_TIMEOUT)).is_err()
            || connection.set_write_timeout(Some(REQUEST_TIMEOUT)).is_err()
        {
            continue;
        }
        let reply = match Request::read_from(&mut connection) {
            Ok(Some(request)) => {
                let name = request.name();
                log::debug!("Socket request: {name}.");
                let reply = handle(request);
                if let Some(Err(error)) = &reply {
                    log::warn!("Request to {name} failed. {error}");
                }
                reply
            }
            Ok(None) => continue,
            Err(error) => {
                log::warn!("Rejected a socket request. {error}");
                Some(Err(error))
            }
        };
        let Some(reply) = reply else { continue };
        let _ = connection.set_read_timeout(Some(REPLY_TIMEOUT));
        let _ = connection.set_write_timeout(Some(REPLY_TIMEOUT));
        if Message::Reply(reply).write_to(&mut connection).is_ok() {
            let _ = connection.read_exact(&mut [ACKNOWLEDGE]);
        }
    }
    Ok(())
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

/// Sends a request to the service with process ID `pid`.
pub fn call(pid: u32, request: &Request) -> Result<Response> {
    let mut socket = connect(pid)?;
    request
        .write_to(&mut socket)
        .context("Could not send the request to the playback service.")?;
    let reply =
        match Message::read_from(&mut socket).context("The playback service disconnected.")? {
            Some(Message::Reply(reply)) => reply,
            Some(Message::Link(_)) | None => {
                return Err("The playback service closed the connection without a reply.".into());
            }
        };
    let _ = socket.write_all(&[ACKNOWLEDGE]);
    reply
}

fn connect(pid: u32) -> Result<UnixStream> {
    let deadline = Instant::now() + CONNECT_TIMEOUT;
    let socket = loop {
        match UnixStream::connect(SOCKET) {
            Ok(socket) => break socket,
            // The service has not opened the socket yet.
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(error) => {
                return Err(
                    Error::from(error).context("Could not connect to the RustyKanali service.")
                );
            }
        }
    };
    if peer_pid(&socket)? != pid {
        return Err("The playback socket is not owned by the RustyKanali service.".into());
    }
    Ok(socket)
}

fn peer_pid(socket: &UnixStream) -> Result<u32> {
    let mut credentials = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut size = size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: the buffer is a ucred of the size passed.
    let result = unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut credentials).cast(),
            &mut size,
        )
    };
    if result != 0 {
        return Err(Error::from(io::Error::last_os_error())
            .context("Could not identify the playback service."));
    }
    u32::try_from(credentials.pid).map_err(|_| "Could not identify the playback service.".into())
}

#[cfg(test)]
#[path = "../../tests/unit/service_linux.rs"]
mod tests;
