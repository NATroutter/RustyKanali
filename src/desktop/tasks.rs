use std::ffi::OsStr;
#[cfg(windows)]
use std::ffi::OsString;
use std::io::{self, BufReader, Read};
#[cfg(windows)]
use std::os::windows::ffi::{OsStrExt, OsStringExt};
#[cfg(all(windows, test))]
use std::path::Path;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Weak};
use std::time::Duration;

use eframe::egui;

use crate::device::{self, DisplayList, PlaybackStop};
use crate::download::DownloadProgress;
use crate::error::{Context, Error, ErrorKind, Result};
use crate::net;
use crate::playback::media::{DisplayStatus, Layout};
use crate::playback::render::{self, Preview};
use crate::process::CommandExt;
use crate::service::ipc::{Link, Message, Request, Response};
use crate::service::{self, ServiceChange, State};

use super::{
    cache::{self, Recent},
    crop::Source,
    process_job::ProcessJob,
    update,
};

/// How long to wait for the worker's explanation after it stopped reading.
const WORKER_EXIT_REPLY: Duration = Duration::from_millis(250);

pub enum Event {
    PreviewDone(u64, PathBuf, Result<Preview, String>),
    PlaybackProgress(String, Option<f32>),
    PlaybackDone(Result<Applied>),
    /// The display is unavailable. The desktop retries when it returns.
    PlaybackDeferred(Box<Layout<Choice>>, Error),
    StandaloneLink(Link),
    StandaloneExited {
        unexpected: bool,
    },
    DisplayRead(Result<DisplayStatus>),
    BrightnessSet(Result<u8>),
    DisplayListDone(u64, Result<DisplayList>),
    DisplaySelected(String, Result<()>),
    #[cfg_attr(not(windows), allow(dead_code))]
    ShortcutDone(Result<PathBuf>),
    UpdateChecked {
        manual: bool,
        result: Result<Option<update::Release>>,
    },
    UpdateProgress(DownloadProgress),
    /// The verified installer of an update, ready to run.
    UpdateDownloaded(Result<PathBuf>),
    #[cfg_attr(not(windows), allow(dead_code))]
    DownloadProgress(DownloadProgress),
    #[cfg_attr(not(windows), allow(dead_code))]
    DownloadDone(Result<()>),
    FfmpegCheck(Result<()>),
    ServiceDone {
        change: ServiceChange,
        result: Result<()>,
    },
    Tray(super::tray::Action),
}

#[derive(Clone)]
pub enum Choice {
    Source(Source),
    Cached(Recent),
}

impl Choice {
    pub fn recent(&self) -> &Recent {
        match self {
            Self::Source(source) => &source.recent,
            Self::Cached(recent) => recent,
        }
    }
}

pub struct Applied {
    pub layout: Layout<Recent>,
    pub cache_error: Option<String>,
}

pub enum Work {
    Apply(Box<Layout<Choice>>),
    ReadDisplay,
    SetBrightness(u8),
    ListDisplays(u64),
    SelectDisplay(String),
}

#[derive(Clone)]
pub struct Events {
    pub sender: Sender<Event>,
    pub context: egui::Context,
    pub child_processes: Weak<ProcessJob>,
}

impl Events {
    pub(super) fn spawn_owned(&self, command: &mut Command) -> io::Result<Child> {
        self.child_processes
            .upgrade()
            .ok_or_else(|| io::Error::other("RustyKanali is closing."))?
            .spawn(command)
    }

    pub fn send(&self, event: Event) {
        if self.sender.send(event).is_ok() {
            self.context.request_repaint();
        }
    }

    pub fn work(&self, work: impl FnOnce(Self) + Send + 'static) {
        let events = self.clone();
        std::thread::spawn(move || work(events));
    }
}

/// Runs display work in order on one thread. Returns the queue.
pub fn playback_worker(events: &Events) -> Sender<Work> {
    let (send, receive) = mpsc::channel();
    events.work(move |events| {
        let mut host = Host::default();
        while let Ok(work) = receive.recv() {
            let event = match work {
                Work::Apply(layout) => {
                    let result = prepare_and_apply(&layout, &mut host, &events);
                    cache::trim();
                    match result {
                        Err(error) if error.kind().display_unavailable() => {
                            Event::PlaybackDeferred(layout, error)
                        }
                        result => Event::PlaybackDone(result),
                    }
                }
                Work::ReadDisplay => Event::DisplayRead(
                    host.request(Request::ReadDisplay, &events)
                        .and_then(Response::into_display),
                ),
                Work::SetBrightness(level) => Event::BrightnessSet(
                    host.request(Request::SetBrightness(level), &events)
                        .and_then(Response::into_brightness),
                ),
                Work::ListDisplays(generation) => {
                    Event::DisplayListDone(generation, host.display_list(&events))
                }
                Work::SelectDisplay(key) => {
                    let result = host.select_display(&key, &events);
                    Event::DisplaySelected(key, result)
                }
            };
            events.send(event);
        }
    });
    send
}

fn prepare_and_apply(layout: &Layout<Choice>, host: &mut Host, events: &Events) -> Result<Applied> {
    let count = layout.items().count();
    let mut index = 0;
    let prepared = layout.as_ref().try_map(|choice| {
        let item = choice.recent();
        let start = 0.85 * index as f32 / count as f32;
        index += 1;
        if let Ok(prepared) = cache::load(item) {
            events.send(Event::PlaybackProgress(
                format!("Loading {} from cache…", item.name),
                Some(start),
            ));
            return Ok(prepared);
        }
        let Choice::Source(source) = choice else {
            return cache::load(item);
        };
        let label = format!("Encoding {}…", item.name);
        events.send(Event::PlaybackProgress(
            label.clone(),
            source.clip.length().map(|_| start),
        ));
        let prepared = render::encode(
            &source.path,
            false,
            item.target,
            source.framing,
            source.clip,
            |command| events.spawn_owned(command),
            |fraction| {
                let progress = start + 0.85 * fraction / count as f32;
                events.send(Event::PlaybackProgress(label.clone(), Some(progress)));
            },
        )
        .map(|prepared| prepared.with_id(item.id))?;
        if let Err(error) = cache::stage(item, &prepared) {
            log::warn!("Could not stage {} in the media cache. {error}", item.name);
        }
        Ok(prepared)
    })?;
    events.send(Event::PlaybackProgress(
        "Applying media to the display…".into(),
        None,
    ));
    let prepared = Arc::new(prepared);
    host.request(
        Request::Apply {
            layout: Arc::clone(&prepared),
            keep: true,
        },
        events,
    )?
    .into_done()?;

    let mut cache_error = None;
    for (choice, prepared) in layout.items().zip(prepared.items()) {
        if let Err(error) = cache::remember(choice.recent(), prepared) {
            cache_error = Some(format!(
                "Media applied. Could not update the media cache. {error}"
            ));
        }
    }
    let layout = match layout {
        Layout::Full(choice) => Layout::Full(choice.recent().clone()),
        Layout::Split(left, right) => Layout::Split(left.recent().clone(), right.recent().clone()),
    };
    if cache_error.is_none()
        && let Layout::Split(left, right) = &layout
        && let Err(error) = cache::remember_split(left.id, right.id)
    {
        cache_error = Some(format!(
            "Media applied. Could not save the split profile. {error}"
        ));
    }
    Ok(Applied {
        layout,
        cache_error,
    })
}

/// Reaches the process that drives the display: the Windows service when it
/// is installed, otherwise a worker process that the desktop starts itself.
#[derive(Default)]
struct Host {
    standalone: Option<Standalone>,
}

impl Host {
    fn request(&mut self, request: Request, events: &Events) -> Result<Response> {
        let Some(pid) = service::running_pid()? else {
            return self.standalone_request(&request, events);
        };
        if matches!(request, Request::Apply { .. } | Request::SetBrightness(_)) {
            // A worker started before the service was installed must release
            // the display before the service can write to it.
            PlaybackStop::handoff()?;
            self.standalone = None;
        }
        service::call(pid, &request)
    }

    fn standalone_request(&mut self, request: &Request, events: &Events) -> Result<Response> {
        let worker = match self.standalone.take() {
            Some(worker) if worker.running.load(Ordering::Acquire) => {
                self.standalone.insert(worker)
            }
            _ => self
                .standalone
                .insert(Standalone::start(events).context("Could not start the playback worker.")?),
        };
        if let Err(error) = request.write_to(&mut worker.input) {
            // The worker stops reading after a failure and replies with the cause.
            let reply = worker.replies.recv_timeout(WORKER_EXIT_REPLY);
            self.standalone = None;
            return reply.unwrap_or_else(|_| {
                Err(Error::from(error).context("The playback worker disconnected."))
            });
        }
        match worker.replies.recv() {
            Ok(reply) => reply,
            Err(_) => {
                self.standalone = None;
                Err("The playback worker exited.".into())
            }
        }
    }

    fn display_list(&mut self, events: &Events) -> Result<DisplayList> {
        match service::state()? {
            Some(State::Running { pid }) => service::call(pid, &Request::ListDisplays)?,
            None => self.standalone_request(&Request::ListDisplays, events)?,
            Some(State::Stopped) => return offline_display_list(events),
            Some(_) => {
                return Err(
                    format!("Wait for the {} to finish changing state.", service::NAME).into(),
                );
            }
        }
        .into_displays()
    }

    fn select_display(&mut self, key: &str, events: &Events) -> Result<()> {
        let request = Request::SelectDisplay(key.into());
        match service::state()? {
            Some(State::Running { pid }) => service::call(pid, &request)?.into_done()?,
            // The worker saves the choice in the desktop settings itself.
            None => return self.standalone_request(&request, events)?.into_done(),
            Some(State::Stopped) => {
                let list = offline_display_list(events)?;
                if !list.verified.iter().any(|display| display.key == key) {
                    return Err("The selected display could not be verified.".into());
                }
                elevated_service_change("select-service-display", Some(OsStr::new(key)))?;
            }
            Some(_) => {
                return Err(
                    format!("Wait for the {} to finish changing state.", service::NAME).into(),
                );
            }
        }
        crate::settings::set_preferred_display(false, key)
            .context("Could not save the selected display.")
    }
}

/// Lists the displays while the service is stopped. A separate process
/// probes them, so a hung driver call cannot freeze the desktop.
fn offline_display_list(events: &Events) -> Result<DisplayList> {
    let mut command =
        Command::new(std::env::current_exe().context("Could not locate RustyKanali.")?);
    command
        .no_window()
        .arg("list-verified-displays")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let output = events
        .spawn_owned(&mut command)
        .and_then(Child::wait_with_output)
        .context("Could not verify the connected displays.")?;
    match Message::read_from(output.stdout.as_slice())? {
        Some(Message::Reply(reply)) => reply?.into_displays(),
        _ => Err("Could not verify the connected displays.".into()),
    }
}

/// The desktop's own playback worker process. It runs the same playback
/// loop as the service and speaks the same messages over its standard
/// input and output.
struct Standalone {
    input: ChildStdin,
    replies: Receiver<Result<Response>>,
    running: Arc<AtomicBool>,
}

impl Standalone {
    fn start(events: &Events) -> io::Result<Self> {
        let mut command = Command::new(std::env::current_exe()?);
        command
            .no_window()
            .arg("desktop-playback")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = events.spawn_owned(&mut command)?;
        let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            return Err(io::Error::other(
                "The playback worker has no message pipes.",
            ));
        };
        let (send, replies) = mpsc::channel();
        let running = Arc::new(AtomicBool::new(true));
        let alive = Arc::clone(&running);
        let events = events.clone();
        std::thread::spawn(move || {
            let mut output = BufReader::new(output);
            loop {
                match Message::read_from(&mut output) {
                    Ok(Some(Message::Reply(reply))) => {
                        if send.send(reply).is_err() {
                            break;
                        }
                    }
                    Ok(Some(Message::Link(link))) => events.send(Event::StandaloneLink(link)),
                    Ok(None) => break,
                    Err(error) => {
                        log::error!("The playback worker sent an invalid message. {error}");
                        let _ = child.kill();
                        break;
                    }
                }
            }
            let unexpected = !child.wait().is_ok_and(|status| status.success());
            alive.store(false, Ordering::Release);
            events.send(Event::StandaloneExited { unexpected });
        });
        Ok(Self {
            input,
            replies,
            running,
        })
    }
}

/// Asks GitHub for the latest release. Returns it when it is newer than this
/// build.
pub fn check_for_update() -> Result<Option<update::Release>> {
    /// GitHub release metadata is a few kilobytes.
    const RESPONSE_LIMIT: u64 = 1 << 20;
    #[derive(serde::Deserialize)]
    struct Latest {
        tag_name: String,
        #[serde(default)]
        assets: Vec<update::Asset>,
    }

    let failed = "Could not check GitHub for updates.";
    // The latest endpoint returns only published, stable releases.
    let response = net::get(
        "api.github.com",
        "/repos/NATroutter/RustyKanali/releases/latest",
        "application/vnd.github+json",
        Duration::from_secs(12),
    )
    .context(failed)?;
    match response.status() {
        200 => {}
        // A repository without releases.
        404 => return Ok(None),
        status => return Err(format!("{failed} GitHub answered with HTTP {status}.").into()),
    }
    let latest: Latest = serde_json::from_reader(response.take(RESPONSE_LIMIT))
        .map_err(|error| format!("{failed} The reply was not understood. {error}"))?;
    Ok(
        newer_release(&latest.tag_name, env!("CARGO_PKG_VERSION")).map(|version| update::Release {
            installer: update::find_installer(&version, &latest.assets),
            version,
        }),
    )
}

fn newer_release(tag: &str, current: &str) -> Option<String> {
    fn version(text: &str) -> Option<[u64; 3]> {
        let mut parts = text.strip_prefix('v').unwrap_or(text).split('.');
        let version = [
            parts.next()?.parse().ok()?,
            parts.next()?.parse().ok()?,
            parts.next()?.parse().ok()?,
        ];
        parts.next().is_none().then_some(version)
    }

    let latest = version(tag)?;
    if latest <= version(current)? {
        return None;
    }
    Some(format!("{}.{}.{}", latest[0], latest[1], latest[2]))
}

pub fn manage_service(change: ServiceChange) -> Result<()> {
    // A new service plays on the display that the desktop uses.
    let key = if change == ServiceChange::Install {
        crate::settings::preferred_display(false)
            .context("Could not read the selected display.")?
            .filter(|key| device::valid_display_key(key))
    } else {
        None
    };
    elevated_service_change(change.command(), key.as_deref().map(OsStr::new))
}

fn elevated_service_change(command: &str, value: Option<&OsStr>) -> Result<()> {
    match run_elevated(command, value) {
        Ok(Elevated::Exited(0)) => Ok(()),
        Ok(Elevated::Exited(code)) => Err(format!(
            "The service change did not complete (exit code {code}). See the RustyKanali log for details."
        )
        .into()),
        Ok(Elevated::Canceled) => Err(Error::new(ErrorKind::Canceled, "Service change canceled.")),
        Err(error) => Err(error.into()),
    }
}

/// How an elevated run of this executable ended.
enum Elevated {
    Exited(u32),
    /// The user declined the elevation prompt.
    Canceled,
}

#[cfg(windows)]
pub fn create_shortcut(directory: PathBuf) -> Result<PathBuf> {
    let error = match crate::windows::shortcut::create(&directory) {
        Ok(_) => return Ok(directory),
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            match run_elevated("create-shortcut", Some(directory.as_os_str())) {
                Ok(Elevated::Exited(0)) => return Ok(directory),
                Ok(Elevated::Exited(_)) => io::Error::other(
                    "Windows could not save the shortcut with administrator access.",
                ),
                Ok(Elevated::Canceled) => {
                    return Err(Error::new(
                        ErrorKind::Canceled,
                        "Shortcut creation canceled.",
                    ));
                }
                Err(error) => error,
            }
        }
        Err(error) => error,
    };
    Err(Error::from(error).context(format_args!(
        "Could not create a shortcut in {}.",
        directory.display()
    )))
}

#[cfg(all(windows, test))]
fn shortcut_parameters(directory: &Path) -> OsString {
    quoted_argument("create-shortcut", directory.as_os_str())
}

#[cfg(windows)]
fn quoted_argument(command: &str, value: &OsStr) -> OsString {
    let value: Vec<u16> = value.encode_wide().collect();
    // Windows paths cannot contain quotes. Double any trailing backslashes
    // so the command-line parser treats the closing quote as a delimiter.
    let slashes = value
        .iter()
        .rev()
        .take_while(|&&unit| unit == u16::from(b'\\'))
        .count();
    let mut arguments: Vec<u16> = command
        .encode_utf16()
        .chain([u16::from(b' '), u16::from(b'"')])
        .collect();
    arguments.extend(value);
    arguments.extend(std::iter::repeat_n(u16::from(b'\\'), slashes));
    arguments.push(u16::from(b'"'));
    OsString::from_wide(&arguments)
}

/// Runs this executable as administrator with `command` and an optional
/// `value`, through the Windows elevation prompt.
#[cfg(windows)]
fn run_elevated(command: &str, value: Option<&OsStr>) -> io::Result<Elevated> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::ERROR_CANCELLED;
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, INFINITE, WaitForSingleObject,
    };
    use windows_sys::Win32::UI::Shell::{
        SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
    };

    use crate::windows::wide;

    let parameters = match value {
        Some(value) => quoted_argument(command, value),
        None => OsString::from(command),
    };
    let executable = wide(std::env::current_exe()?.as_os_str());
    let verb = wide(OsStr::new("runas"));
    let parameters = wide(&parameters);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: verb.as_ptr(),
        lpFile: executable.as_ptr(),
        lpParameters: parameters.as_ptr(),
        hwnd: std::ptr::null_mut(),
        ..Default::default()
    };
    if unsafe { ShellExecuteExW(&mut info) } == 0 || info.hProcess.is_null() {
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_CANCELLED as i32) {
            return Ok(Elevated::Canceled);
        }
        return Err(error);
    }
    let process = unsafe { OwnedHandle::from_raw_handle(info.hProcess) };
    let mut exit_code = 1;
    unsafe {
        WaitForSingleObject(process.as_raw_handle(), INFINITE);
        if GetExitCodeProcess(process.as_raw_handle(), &mut exit_code) == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(Elevated::Exited(exit_code))
}

/// Runs this executable as root with `command` and an optional `value`,
/// through pkexec and the desktop's polkit prompt.
#[cfg(target_os = "linux")]
fn run_elevated(command: &str, value: Option<&OsStr>) -> io::Result<Elevated> {
    /// pkexec exits with this code when the user dismisses the prompt or
    /// is not authorized.
    const NOT_AUTHORIZED: i32 = 126;
    let status = Command::new("pkexec")
        .arg(std::env::current_exe()?)
        .arg(command)
        .args(value)
        .stdin(Stdio::null())
        .status()
        .map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => {
                io::Error::other("pkexec is missing. Install polkit to change the system service.")
            }
            _ => error,
        })?;
    Ok(match status.code() {
        Some(NOT_AUTHORIZED) => Elevated::Canceled,
        Some(code) => Elevated::Exited(u32::try_from(code).unwrap_or(1)),
        None => Elevated::Exited(1),
    })
}

#[cfg(test)]
#[path = "../../tests/desktop/tasks.rs"]
mod tests;
