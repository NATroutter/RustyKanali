use std::ffi::{OsStr, OsString};
use std::io::{self, BufReader, Read};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Weak};
use std::time::Duration;

use eframe::egui;
use windows_sys::Win32::Foundation::ERROR_CANCELLED;
use windows_sys::Win32::Networking::WinHttp::{HTTP_STATUS_NOT_FOUND, HTTP_STATUS_OK};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, GetExitCodeProcess, INFINITE, WaitForSingleObject,
};
use windows_sys::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};

use crate::error::{Context, Error, ErrorKind, Result};
use crate::playback::ffmpeg::DownloadProgress;
use crate::playback::media::{DisplayStatus, Layout};
use crate::playback::render::{self, Preview};
use crate::windows::service::ipc::{Link, Message, Request, Response};
use crate::windows::service::scm::{self, State};
use crate::windows::service::{self, ServiceChange};
use crate::windows::usbprint::{self, DisplayList, PlaybackStop};
use crate::windows::{http, wide};

use super::{
    cache::{self, Recent},
    crop::Source,
    process_job::ProcessJob,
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
    ShortcutDone(Result<PathBuf>),
    UpdateChecked {
        manual: bool,
        result: Result<Option<String>>,
    },
    DownloadProgress(DownloadProgress),
    DownloadDone(Result<()>),
    FfmpegCheck(Result<()>),
    ServiceDone {
        change: ServiceChange,
        result: Result<()>,
    },
    ServiceUpgradeStarting,
    ServiceUpgradeDone(Result<bool>),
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
        let duration = source.duration;
        events.send(Event::PlaybackProgress(
            label.clone(),
            duration.map(|_| start),
        ));
        let prepared = render::encode(
            &source.path,
            false,
            item.target,
            source.crop,
            duration,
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
        let Some(pid) = service::installed_pid()? else {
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
        match scm::state()? {
            Some(State::Running { pid }) => service::call(pid, &Request::ListDisplays)?,
            None => self.standalone_request(&Request::ListDisplays, events)?,
            Some(State::Stopped) => return offline_display_list(events),
            Some(_) => return Err("Wait for the Windows service to finish changing state.".into()),
        }
        .into_displays()
    }

    fn select_display(&mut self, key: &str, events: &Events) -> Result<()> {
        let request = Request::SelectDisplay(key.into());
        match scm::state()? {
            Some(State::Running { pid }) => service::call(pid, &request)?.into_done()?,
            // The worker saves the choice in the desktop settings itself.
            None => return self.standalone_request(&request, events)?.into_done(),
            Some(State::Stopped) => {
                let list = offline_display_list(events)?;
                if !list.verified.iter().any(|display| display.key == key) {
                    return Err("The selected display could not be verified.".into());
                }
                let parameters = quoted_argument("select-service-display", OsStr::new(key));
                elevated_service_change(&parameters)?;
            }
            Some(_) => return Err("Wait for the Windows service to finish changing state.".into()),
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
        .creation_flags(CREATE_NO_WINDOW)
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
            .creation_flags(CREATE_NO_WINDOW)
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

/// Asks GitHub for the latest release. Returns its version when it is newer
/// than this build.
pub fn check_for_update() -> Result<Option<String>> {
    /// GitHub release metadata is a few kilobytes.
    const RESPONSE_LIMIT: u64 = 1 << 20;
    #[derive(serde::Deserialize)]
    struct Release {
        tag_name: String,
    }

    let failed = "Could not check GitHub for updates.";
    // The latest endpoint returns only published, stable releases.
    let response = http::get(
        "api.github.com",
        "/repos/NATroutter/RustyKanali/releases/latest",
        "application/vnd.github+json",
        Duration::from_secs(12),
    )
    .context(failed)?;
    match response.status() {
        HTTP_STATUS_OK => {}
        // A repository without releases.
        HTTP_STATUS_NOT_FOUND => return Ok(None),
        status => return Err(format!("{failed} GitHub answered with HTTP {status}.").into()),
    }
    let release: Release = serde_json::from_reader(response.take(RESPONSE_LIMIT))
        .map_err(|error| format!("{failed} The reply was not understood. {error}"))?;
    Ok(newer_release(&release.tag_name, env!("CARGO_PKG_VERSION")))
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
    let command = change.command();
    let mut parameters = OsString::from(command);
    // A new service plays on the display that the desktop uses.
    if change == ServiceChange::Install
        && let Some(key) = crate::settings::preferred_display(false)
            .context("Could not read the selected display.")?
        && usbprint::valid_display_key(&key)
    {
        parameters = quoted_argument(command, OsStr::new(&key));
    }
    elevated_service_change(&parameters)
}

/// Updates an older installed service to this build. Returns whether an
/// update ran.
pub fn upgrade_service(events: &Events) -> Result<bool> {
    if !service::update::needed()? {
        return Ok(false);
    }
    events.send(Event::ServiceUpgradeStarting);
    match elevated_service_change(OsStr::new("upgrade-service")) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::Canceled => {
            return Err(Error::new(
                ErrorKind::Canceled,
                "Windows service update canceled.",
            ));
        }
        Err(error) => {
            log::error!("Service update failed. {error}");
            return Err(
                "The Windows service could not be updated. Check its status in Settings and try opening RustyKanali again."
                    .into(),
            );
        }
    }
    if service::update::needed()? {
        return Err("Windows still reports an older RustyKanali service executable.".into());
    }
    Ok(true)
}

fn elevated_service_change(parameters: &OsStr) -> Result<()> {
    match run_elevated(parameters) {
        Ok(0) => Ok(()),
        Ok(code) => Err(format!(
            "The service change did not complete (exit code {code}). See the RustyKanali log for details."
        )
        .into()),
        Err(error) if is_canceled(&error) => {
            Err(Error::new(ErrorKind::Canceled, "Service change canceled."))
        }
        Err(error) => Err(error.into()),
    }
}

pub fn create_shortcut(directory: PathBuf) -> Result<PathBuf> {
    let error = match crate::windows::shortcut::create(&directory) {
        Ok(_) => return Ok(directory),
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            match run_elevated(&shortcut_parameters(&directory)) {
                Ok(0) => return Ok(directory),
                Ok(_) => io::Error::other(
                    "Windows could not save the shortcut with administrator access.",
                ),
                Err(error) if is_canceled(&error) => {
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

/// Whether the user declined the Windows elevation prompt.
fn is_canceled(error: &io::Error) -> bool {
    error.raw_os_error() == Some(ERROR_CANCELLED as i32)
}

fn shortcut_parameters(directory: &Path) -> OsString {
    quoted_argument("create-shortcut", directory.as_os_str())
}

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

/// Runs this executable elevated with `parameters` and returns its exit code.
fn run_elevated(parameters: &OsStr) -> io::Result<u32> {
    let executable = wide(std::env::current_exe()?.as_os_str());
    let verb = wide(OsStr::new("runas"));
    let parameters = wide(parameters);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: verb.as_ptr(),
        lpFile: executable.as_ptr(),
        lpParameters: parameters.as_ptr(),
        hwnd: ptr::null_mut(),
        ..Default::default()
    };
    if unsafe { ShellExecuteExW(&mut info) } == 0 || info.hProcess.is_null() {
        return Err(io::Error::last_os_error());
    }
    let process = unsafe { OwnedHandle::from_raw_handle(info.hProcess) };
    let mut exit_code = 1;
    unsafe {
        WaitForSingleObject(process.as_raw_handle(), INFINITE);
        if GetExitCodeProcess(process.as_raw_handle(), &mut exit_code) == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(exit_code)
}

#[cfg(test)]
#[path = "../../tests/desktop/tasks.rs"]
mod tests;
