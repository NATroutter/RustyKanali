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
    pub media_processes: Weak<ProcessJob>,
}

impl Events {
    pub(super) fn spawn_media(&self, command: &mut Command) -> io::Result<Child> {
        self.media_processes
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
            |command| events.spawn_media(command),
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
        let mut child = events.spawn_media(&mut command)?;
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
pub fn manage_service(install: bool) -> Result<(), String> {
    fn wide(text: &OsStr) -> Vec<u16> {
        text.encode_wide().chain([0]).collect()
    }
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let exe = wide(exe.as_os_str());
    let runas = wide(OsStr::new("runas"));
    let action = wide(OsStr::new(if install {
        "install-service"
    } else {
        "uninstall-service"
    }));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: runas.as_ptr(),
        lpFile: exe.as_ptr(),
        lpParameters: action.as_ptr(),
        hwnd: ptr::null_mut(),
        ..unsafe { std::mem::zeroed() }
    };
    if unsafe { ShellExecuteExW(&mut info) } == 0 || info.hProcess.is_null() {
        let error = io::Error::last_os_error();
        return Err(if error.raw_os_error() == Some(1223) {
            "Service change canceled.".into()
        } else {
            error.to_string()
        });
    }
    let handle = unsafe { OwnedHandle::from_raw_handle(info.hProcess) };
    let mut exit = 1;
    unsafe {
        WaitForSingleObject(handle.as_raw_handle(), u32::MAX);
        GetExitCodeProcess(handle.as_raw_handle(), &mut exit);
    }
    if exit == 0 {
        Ok(())
    } else {
        Err("The service change did not complete. Check Windows Services for details.".into())
    }
}
