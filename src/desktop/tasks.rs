use std::ffi::OsStr;
use std::io::{self, BufRead, BufReader, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Weak};
use std::time::Duration;

use eframe::egui;
use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
use windows_sys::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};

use crate::playback::ffmpeg::DownloadProgress;
use crate::playback::{
    media::Layout,
    render::{self, Preview},
};
use crate::windows::{
    self,
    service::{self, ServiceChange},
    usbprint::{self, PlaybackStop, VerifiedDisplay},
};

use super::{
    cache::{self, Recent},
    crop::Source,
    process_job::ProcessJob,
};

pub enum Event {
    PreviewDone(u64, PathBuf, Result<Preview, String>),
    PlaybackProgress(String, Option<f32>),
    PlaybackDone(Result<Applied, String>),
    PlaybackDeferred(Box<Layout<Choice>>, String),
    StandaloneLink(Result<bool, String>),
    StandaloneExited(bool),
    DisplayDone(Option<u8>, Result<String, String>),
    DisplayListDone(u64, Result<DisplayList, String>),
    DisplaySelected(String, Result<(), String>),
    ShortcutDone(Result<PathBuf, String>),
    UpdateChecked {
        manual: bool,
        result: Result<Option<String>, String>,
    },
    DownloadProgress(DownloadProgress),
    DownloadDone(Result<(), String>),
    FfmpegCheck(Result<(), String>),
    ServiceDone {
        change: ServiceChange,
        result: Result<(), String>,
    },
    ServiceUpgradeStarting,
    ServiceUpgradeDone(Result<bool, String>),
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
    Display(Option<u8>),
    ListDisplays(u64),
    SelectDisplay(String),
}

#[derive(Default)]
pub struct DisplayList {
    pub selected: Option<String>,
    pub active: Option<String>,
    pub verified: Vec<VerifiedDisplay>,
}

impl DisplayList {
    fn parse(list: &str) -> Result<Self, String> {
        let mut fields = list.split('\t');
        let mut selection = || match fields.next() {
            Some("") => Ok(None),
            Some(key) if usbprint::valid_display_key(key) => Ok(Some(key.to_owned())),
            _ => Err("The playback worker returned an invalid display list.".to_owned()),
        };
        let selected = selection()?;
        let active = selection()?;
        let mut verified = Vec::new();
        while let Some(id) = fields.next() {
            let Some(key) = fields.next().filter(|key| usbprint::valid_display_key(key)) else {
                return Err("The playback worker returned an invalid display key.".into());
            };
            if windows::device_format(id).is_none() {
                return Err("The playback worker returned an unrecognized USB identity.".into());
            }
            verified.push(VerifiedDisplay {
                id: id.into(),
                key: key.into(),
            });
        }
        verified.sort_unstable_by(|a, b| (&a.id, &a.key).cmp(&(&b.id, &b.key)));
        Ok(Self {
            selected,
            active,
            verified,
        })
    }

    pub fn current(&self) -> Option<&str> {
        self.selected.as_deref().or(self.active.as_deref())
    }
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

pub fn playback_worker(events: &Events) -> Sender<Work> {
    let (send, receive) = mpsc::channel();
    events.work(move |events| {
        let mut standalone = None;
        while let Ok(work) = receive.recv() {
            match work {
                Work::Apply(layout) => {
                    let result = prepare_and_apply(&layout, &mut standalone, &events);
                    cache::trim();
                    events.send(match result {
                        Err(error)
                            if matches!(
                                error.as_str(),
                                windows::NO_DISPLAY | windows::DESCRIPTOR_FAILURE
                            ) =>
                        {
                            Event::PlaybackDeferred(layout, error)
                        }
                        result => Event::PlaybackDone(result),
                    });
                }
                Work::Display(level) => {
                    let result = display_control(level, &mut standalone, &events);
                    events.send(Event::DisplayDone(level, result));
                }
                Work::ListDisplays(generation) => {
                    events.send(Event::DisplayListDone(
                        generation,
                        display_list(&mut standalone, &events),
                    ));
                }
                Work::SelectDisplay(key) => {
                    let result = select_display(&key, &mut standalone, &events);
                    events.send(Event::DisplaySelected(key, result));
                }
            }
        }
    });
    send
}

fn prepare_and_apply(
    layout: &Layout<Choice>,
    standalone: &mut Option<Standalone>,
    events: &Events,
) -> Result<Applied, String> {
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
        let _ = cache::stage(item, &prepared);
        Ok(prepared)
    })?;
    events.send(Event::PlaybackProgress(
        "Applying media to the display…".into(),
        None,
    ));
    match service::installed_pid()? {
        Some(pid) => {
            PlaybackStop::handoff()?;
            *standalone = None;
            service::apply_layout(pid, &prepared)?;
        }
        None => {
            let mut header = [0; 5];
            header[0] = count as u8;
            header[1..].copy_from_slice(&(prepared.wire_len() as u32).to_le_bytes());
            standalone_request(standalone, events, |input| {
                input.write_all(&header)?;
                prepared.write_wire(input)
            })?;
        }
    }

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

fn display_control(
    level: Option<u8>,
    standalone: &mut Option<Standalone>,
    events: &Events,
) -> Result<String, String> {
    match service::installed_pid()? {
        Some(pid) => {
            if level.is_some() {
                PlaybackStop::handoff()?;
                *standalone = None;
            }
            service::display_control(pid, level)
        }
        None => {
            let header = level.map_or([3, 0, 0, 0, 0], |level| [4, level, 0, 0, 0]);
            standalone_request(standalone, events, |input| input.write_all(&header))
        }
    }
}

fn display_list(
    standalone: &mut Option<Standalone>,
    events: &Events,
) -> Result<DisplayList, String> {
    let list = match service::service_state()? {
        Some((4, pid)) if pid != 0 => service::display_list(pid),
        None => standalone_request(standalone, events, |input| {
            input.write_all(&[5, 0, 0, 0, 0])
        }),
        Some((1, _)) => offline_display_list(events),
        _ => Err("Wait for the Windows service to finish changing state.".into()),
    }?;
    DisplayList::parse(&list)
}

fn offline_display_list(events: &Events) -> Result<String, String> {
    let mut command = Command::new(std::env::current_exe().map_err(|error| error.to_string())?);
    command
        .creation_flags(0x0800_0000)
        .arg("list-verified-displays")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = events
        .spawn_owned(&mut command)
        .and_then(Child::wait_with_output)
        .map_err(|error| error.to_string())?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout)
            .trim_end_matches(['\r', '\n'])
            .to_owned());
    }
    let error = String::from_utf8_lossy(&output.stderr);
    Err(if error.trim().is_empty() {
        "Could not verify connected displays.".into()
    } else {
        error.trim().into()
    })
}

fn select_display(
    key: &str,
    standalone: &mut Option<Standalone>,
    events: &Events,
) -> Result<(), String> {
    match service::service_state()? {
        Some((4, pid)) if pid != 0 => service::select_display(pid, key)?,
        Some((1, _)) => {
            let list = DisplayList::parse(&offline_display_list(events)?)?;
            if !list.verified.iter().any(|display| display.key == key) {
                return Err("The selected display could not be verified.".into());
            }
            let parameters = quoted_argument("select-service-display", OsStr::new(key));
            elevated_service_change(&parameters)?;
        }
        None => {
            let mut header = [6, 0, 0, 0, 0];
            header[1..].copy_from_slice(&(key.len() as u32).to_le_bytes());
            return standalone_request(standalone, events, |input| {
                input.write_all(&header)?;
                input.write_all(key.as_bytes())
            })
            .map(drop);
        }
        _ => return Err("Wait for the Windows service to finish changing state.".into()),
    }
    crate::settings::set_preferred_display(false, key).map_err(|error| error.to_string())
}

struct Standalone {
    input: ChildStdin,
    replies: Receiver<Result<String, String>>,
    running: Arc<AtomicBool>,
}

impl Standalone {
    fn start(events: &Events) -> io::Result<Self> {
        let mut command = Command::new(std::env::current_exe()?);
        command
            .creation_flags(0x0800_0000)
            .arg("desktop-playback")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = events.spawn_owned(&mut command)?;
        let input = child.stdin.take().expect("piped playback stdin");
        let output = child.stdout.take().expect("piped playback stdout");
        let (send, replies) = mpsc::channel();
        let running = Arc::new(AtomicBool::new(true));
        let alive = running.clone();
        let events = events.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                if let Some(reply) = line.strip_prefix("desktop-result ") {
                    let result = match reply.strip_prefix("OK ") {
                        Some(body) => Ok(body.to_string()),
                        None => Err(reply.to_string()),
                    };
                    if send.send(result).is_err() {
                        break;
                    }
                } else if let Some(state) = line.strip_prefix("desktop-link ")
                    && let Some(link) = match state {
                        "ready" => Some(Ok(true)),
                        "idle" => Some(Ok(false)),
                        _ => state
                            .strip_prefix("retry ")
                            .map(|error| Err(error.to_owned())),
                    }
                {
                    events.send(Event::StandaloneLink(link));
                }
            }
            let unexpected = !child.wait().is_ok_and(|status| status.success());
            alive.store(false, Ordering::Release);
            events.send(Event::StandaloneExited(unexpected));
        });
        Ok(Self {
            input,
            replies,
            running,
        })
    }
}

fn standalone_request(
    worker: &mut Option<Standalone>,
    events: &Events,
    send: impl FnOnce(&mut ChildStdin) -> io::Result<()>,
) -> Result<String, String> {
    if worker
        .as_ref()
        .is_none_or(|connection| !connection.running.load(Ordering::Acquire))
    {
        *worker = Some(Standalone::start(events).map_err(|error| error.to_string())?);
    }
    let connection = worker.as_mut().expect("started worker");
    if let Err(error) = send(&mut connection.input) {
        let connection = worker.take().expect("started worker");
        drop(connection.input);
        return connection
            .replies
            .recv_timeout(Duration::from_millis(250))
            .unwrap_or_else(|_| {
                Err(format!(
                    "The background playback worker disconnected. {error}"
                ))
            });
    }
    match connection.replies.recv() {
        Ok(result) => result,
        Err(_) => {
            *worker = None;
            Err("The background playback worker exited.".into())
        }
    }
}
pub fn check_for_update(events: &Events) -> Result<Option<String>, String> {
    let system = PathBuf::from(
        std::env::var_os("SystemRoot").ok_or("Could not locate Windows PowerShell.")?,
    );
    let mut command = Command::new(system.join("System32/WindowsPowerShell/v1.0/powershell.exe"));
    // The latest endpoint returns only published, stable releases.
    let script = r"$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    $release = Invoke-RestMethod -Uri 'https://api.github.com/repos/NATroutter/RustyKanali/releases/latest' -UseBasicParsing -UserAgent 'RustyKanali' -TimeoutSec 12
    [Console]::WriteLine($release.tag_name)
} catch {
    if ([int]$_.Exception.Response.StatusCode -eq 404) { exit 0 }
    exit 1
}";
    command
        .creation_flags(0x0800_0000)
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let output = events
        .spawn_owned(&mut command)
        .and_then(Child::wait_with_output)
        .map_err(|error| format!("Could not check for updates. {error}"))?;
    if !output.status.success() {
        return Err("Could not check GitHub for updates. Try again in a moment.".into());
    }
    let tag = String::from_utf8_lossy(&output.stdout);
    Ok(newer_release(tag.trim(), env!("CARGO_PKG_VERSION")))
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

pub fn manage_service(change: ServiceChange) -> Result<(), String> {
    let command = change.command();
    let mut parameters = std::ffi::OsString::from(command);
    if change == ServiceChange::Install
        && let Some(key) =
            crate::settings::preferred_display(false).map_err(|error| error.to_string())?
        && usbprint::valid_display_key(&key)
    {
        parameters = quoted_argument(command, OsStr::new(&key));
    }
    elevated_service_change(&parameters)
}

pub fn upgrade_service(events: &Events) -> Result<bool, String> {
    if !service::update::needed()? {
        return Ok(false);
    }
    events.send(Event::ServiceUpgradeStarting);
    let result = elevated_service_change(OsStr::new("upgrade-service"));
    match result {
        Err(error) if error == "Service change canceled." => {
            return Err("Windows service update canceled.".into());
        }
        Err(_) => {
            return Err("The Windows service could not be updated. Check its status in Settings and try opening RustyKanali again.".into());
        }
        Ok(()) => {}
    }
    if service::update::needed()? {
        return Err("Windows still reports an older RustyKanali service executable.".into());
    }
    Ok(true)
}

fn elevated_service_change(parameters: &OsStr) -> Result<(), String> {
    match run_elevated(parameters) {
        Ok(0) => Ok(()),
        Ok(_) => {
            Err("The service change did not complete. Check Windows Services for details.".into())
        }
        Err(error) if error.raw_os_error() == Some(1223) => Err("Service change canceled.".into()),
        Err(error) => Err(error.to_string()),
    }
}

pub fn create_shortcut(directory: PathBuf) -> Result<PathBuf, String> {
    let error = match crate::windows::shortcut::create(&directory) {
        Ok(_) => return Ok(directory),
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            match run_elevated(&shortcut_parameters(&directory)) {
                Ok(0) => return Ok(directory),
                Ok(_) => io::Error::other(
                    "Windows could not save the shortcut with administrator access.",
                ),
                Err(error) if error.raw_os_error() == Some(1223) => {
                    return Err("Shortcut creation canceled.".into());
                }
                Err(error) => error,
            }
        }
        Err(error) => error,
    };
    Err(format!(
        "Could not create a shortcut in {}. {error}",
        directory.display()
    ))
}

fn shortcut_parameters(directory: &std::path::Path) -> std::ffi::OsString {
    quoted_argument("create-shortcut", directory.as_os_str())
}

fn quoted_argument(command: &str, value: &OsStr) -> std::ffi::OsString {
    use std::os::windows::ffi::OsStringExt;

    let folder: Vec<u16> = value.encode_wide().collect();
    // Windows paths cannot contain quotes. Double any trailing backslashes
    // so the command-line parser treats the closing quote as a delimiter.
    let slashes = folder
        .iter()
        .rev()
        .take_while(|&&unit| unit == b'\\' as u16)
        .count();
    let mut args: Vec<u16> = command
        .encode_utf16()
        .chain([b' ' as u16, b'"' as u16])
        .collect();
    args.extend(folder);
    args.extend(std::iter::repeat_n(b'\\' as u16, slashes));
    args.push(b'"' as u16);
    std::ffi::OsString::from_wide(&args)
}

fn run_elevated(parameters: &OsStr) -> io::Result<u32> {
    fn wide(text: &OsStr) -> Vec<u16> {
        text.encode_wide().chain([0]).collect()
    }
    let exe = std::env::current_exe()?;
    let exe = wide(exe.as_os_str());
    let runas = wide(OsStr::new("runas"));
    let parameters = wide(parameters);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: runas.as_ptr(),
        lpFile: exe.as_ptr(),
        lpParameters: parameters.as_ptr(),
        hwnd: ptr::null_mut(),
        ..unsafe { std::mem::zeroed() }
    };
    if unsafe { ShellExecuteExW(&mut info) } == 0 || info.hProcess.is_null() {
        return Err(io::Error::last_os_error());
    }
    let handle = unsafe { OwnedHandle::from_raw_handle(info.hProcess) };
    let mut exit = 1;
    unsafe {
        WaitForSingleObject(handle.as_raw_handle(), u32::MAX);
        if GetExitCodeProcess(handle.as_raw_handle(), &mut exit) == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(exit)
}

#[cfg(test)]
#[path = "../../tests/desktop/tasks.rs"]
mod tests;
