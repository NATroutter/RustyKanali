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
use crate::windows::{service, usbprint::PlaybackStop};

use super::{
    cache::{self, Recent},
    crop::Source,
    process_job::ProcessJob,
};

pub enum Event {
    PreviewDone(u64, PathBuf, Result<Preview, String>),
    PlaybackProgress(String, Option<f32>),
    PlaybackDone(Result<Applied, String>),
    StandaloneLink(Result<bool, String>),
    StandaloneExited(bool),
    DisplayDone(Option<u8>, Result<String, String>),
    ShortcutDone(Result<PathBuf, String>),
    UpdateChecked {
        manual: bool,
        result: Result<Option<String>, String>,
    },
    DownloadProgress(DownloadProgress),
    DownloadDone(Result<(), String>),
    FfmpegCheck(Result<(), String>),
    ServiceDone {
        install: bool,
        result: Result<(), String>,
    },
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
                    let result = prepare_and_apply(*layout, &mut standalone, &events);
                    cache::trim();
                    events.send(Event::PlaybackDone(result));
                }
                Work::Display(level) => {
                    let result = display_control(level, &mut standalone, &events);
                    events.send(Event::DisplayDone(level, result));
                }
            }
        }
    });
    send
}

fn prepare_and_apply(
    layout: Layout<Choice>,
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

pub fn manage_service(install: bool) -> Result<(), String> {
    let action = OsStr::new(if install {
        "install-service"
    } else {
        "uninstall-service"
    });
    match run_elevated(action) {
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
    use std::os::windows::ffi::OsStringExt;

    let folder: Vec<u16> = directory.as_os_str().encode_wide().collect();
    // Windows paths cannot contain quotes. Double any trailing backslashes
    // so the command-line parser treats the closing quote as a delimiter.
    let slashes = folder
        .iter()
        .rev()
        .take_while(|&&unit| unit == b'\\' as u16)
        .count();
    let mut args: Vec<u16> = "create-shortcut \"".encode_utf16().collect();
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
