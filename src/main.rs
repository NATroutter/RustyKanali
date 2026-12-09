use std::process::ExitCode;

#[cfg(any(windows, target_os = "linux"))]
mod desktop;
#[cfg(any(windows, target_os = "linux"))]
mod device;
#[cfg(any(windows, target_os = "linux"))]
mod download;
#[cfg(any(windows, target_os = "linux"))]
mod error;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(any(windows, target_os = "linux"))]
mod logging;
#[cfg(any(windows, target_os = "linux"))]
mod net;
#[cfg(any(windows, target_os = "linux"))]
mod overlay;
#[cfg(any(windows, target_os = "linux", test))]
mod playback;
#[cfg(any(windows, target_os = "linux"))]
mod process;
#[cfg(any(windows, target_os = "linux"))]
mod sensors;
#[cfg(any(windows, target_os = "linux"))]
mod service;
#[cfg(any(windows, target_os = "linux"))]
mod settings;
#[cfg(any(windows, target_os = "linux"))]
mod watchdog;
#[cfg(any(windows, target_os = "linux"))]
mod web;
#[cfg(windows)]
mod windows;

const HELP: &str = "RustyKanali\n\nUsage: RustyKanali [probe|devices|inspect|show-image|show|gui|stop]\n\n  probe     Discover connected TRYX display USB interfaces\n  devices   List connected TRYX printer-class displays\n  inspect   Read DeviceInfo and FileList from one connected cooler\n  show-image PATH [SECONDS [PAUSE_SECONDS] | --keepalive]   Upload and Apply a still image\n  show PATH [SECONDS|--keepalive]         Upload and Apply an image, GIF or video\n  gui                                    Open the playback window\n  stop                                   End background playback";

#[cfg(not(any(windows, target_os = "linux")))]
fn main() -> ExitCode {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [arg] if arg == "--help" || arg == "-h" => {
            println!("{HELP}");
            ExitCode::SUCCESS
        }
        [arg] if arg == "--version" || arg == "-V" => {
            println!("RustyKanali {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("RustyKanali requires Windows or Linux.");
            ExitCode::from(2)
        }
    }
}

#[cfg(any(windows, target_os = "linux"))]
fn main() -> ExitCode {
    cli::run()
}

#[cfg(any(windows, target_os = "linux"))]
mod cli {
    use std::ffi::{OsStr, OsString};
    use std::io;
    use std::path::Path;
    use std::process::ExitCode;
    use std::sync::Arc;

    use super::HELP;
    use crate::device::{self, PlaybackStop, Session};
    use crate::error::{Context, Result};
    use crate::logging::{self, Role};
    use crate::playback::media::{self, Layout};
    use crate::service::ipc::{Message, Request, Response};
    use crate::service::{self, ServiceChange};
    use crate::settings;
    use crate::watchdog;

    /// Seconds for a command that probes the displays.
    const DISCOVERY_DEADLINE: u64 = 12;
    /// Seconds for reading a display's identity and file list.
    const INSPECT_DEADLINE: u64 = 14;
    /// Seconds without a keepalive heartbeat before the watchdog ends the process.
    const KEEPALIVE_DEADLINE: u64 = 8;
    /// Longest timed keepalive for `show` and `show-image`, in seconds.
    const MAX_KEEPALIVE_SECONDS: u32 = 3600;

    pub fn run() -> ExitCode {
        let args: Vec<OsString> = std::env::args_os().skip(1).collect();
        logging::init(match args.first().and_then(|arg| arg.to_str()) {
            None | Some("gui") => Role::Desktop,
            Some("desktop-playback") => Role::PlaybackWorker,
            Some("service") => Role::Service,
            Some(_) => Role::Command,
        });
        let args: Vec<&OsStr> = args.iter().map(OsString::as_os_str).collect();
        if let Some(change) = args
            .first()
            .and_then(|command| ServiceChange::parse(command))
        {
            return match args[1..] {
                [] => report(service::manage(change, None)),
                [key] if change.takes_display() => {
                    report(display_key(key).and_then(|key| service::manage(change, Some(key))))
                }
                _ => usage(),
            };
        }
        let text: Vec<Option<&str>> = args.iter().map(|arg| arg.to_str()).collect();
        match text.as_slice() {
            [] | [Some("gui")] => crate::desktop::run(),
            [Some("desktop-playback")] => crate::desktop::play_worker(),
            [Some("probe")] => report(probe()),
            [Some("devices")] => report(devices()),
            [Some("inspect")] => report(watchdog::deadline(INSPECT_DEADLINE, Session::inspect)),
            [Some("service")] => report(service::run()),
            #[cfg(windows)]
            [Some("before-install")] => report(service::before_install()),
            #[cfg(windows)]
            [Some("after-install")] => report(service::after_install()),
            [Some("list-verified-displays")] => list_verified_displays(),
            [Some("stop")] => report(service::stop_playback()),
            [Some("select-service-display"), _] => {
                report(display_key(args[1]).and_then(service::set_stopped_preference))
            }
            #[cfg(windows)]
            [Some("create-shortcut"), _] => report(
                crate::windows::shortcut::create(Path::new(args[1]))
                    .map(drop)
                    .context("Could not create the shortcut."),
            ),
            [Some(command @ ("show" | "show-image")), _, rest @ ..] => {
                show(*command == "show-image", Path::new(args[1]), rest)
            }
            [Some("--help" | "-h")] => {
                println!("{HELP}");
                ExitCode::SUCCESS
            }
            [Some("--version" | "-V")] => {
                println!("RustyKanali {}", env!("CARGO_PKG_VERSION"));
                ExitCode::SUCCESS
            }
            _ => usage(),
        }
    }

    fn usage() -> ExitCode {
        eprintln!("{HELP}");
        ExitCode::from(2)
    }

    fn report(result: Result<()>) -> ExitCode {
        match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                log::error!("{error}");
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        }
    }

    fn display_key(argument: &OsStr) -> Result<&str> {
        argument
            .to_str()
            .filter(|key| device::valid_display_key(key))
            .ok_or_else(|| "Invalid selected display.".into())
    }

    fn probe() -> Result<()> {
        match device::count_display_interfaces()? {
            0 => Err(device::no_display()),
            count => {
                println!("TRYX: {count} connected display USB interface(s)");
                Ok(())
            }
        }
    }

    fn devices() -> Result<()> {
        let displays = device::detected_displays()?;
        if displays.is_empty() {
            println!("No known TRYX printer interfaces detected.");
        }
        for display in displays {
            let model = display.model;
            let (width, height) = model.format.dimensions();
            let split = if model.format.supports_split() {
                ", split screen"
            } else {
                ""
            };
            println!(
                "{} (391A:{}), {width} x {height}, playback and brightness{split}",
                model.name,
                model.product_id.to_ascii_uppercase()
            );
        }
        Ok(())
    }

    /// Probes the displays for the desktop while the service is stopped and
    /// writes the result as one message to standard output.
    fn list_verified_displays() -> ExitCode {
        let result = watchdog::deadline(DISCOVERY_DEADLINE, || {
            let selected = settings::preferred_display(true)
                .context("Could not read the service display preference.")?;
            device::list_verified(None, selected.as_deref())
        });
        match Message::Reply(result.map(Response::Displays)).write_to(io::stdout().lock()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                log::error!("Could not write the display list. {error}");
                ExitCode::FAILURE
            }
        }
    }

    /// How long `show` holds the USB link after the upload.
    enum Hold {
        /// Release the display at once.
        None,
        /// Ping for some seconds, then only read for some more. A diagnostic.
        Timed { seconds: u32, pause_seconds: u32 },
        /// Hold the display until `stop`.
        UntilStopped,
    }

    fn show(image_only: bool, path: &Path, rest: &[Option<&str>]) -> ExitCode {
        let durations: Vec<Option<u32>> = rest
            .iter()
            .map(|value| {
                value
                    .and_then(|value| value.parse::<u32>().ok())
                    .filter(|seconds| (1..=MAX_KEEPALIVE_SECONDS).contains(seconds))
            })
            .collect();
        let hold = match (rest, durations.as_slice()) {
            ([], _) => Hold::None,
            ([Some("--keepalive")], _) => Hold::UntilStopped,
            (_, &[Some(seconds)]) => Hold::Timed {
                seconds,
                pause_seconds: 0,
            },
            (_, &[Some(seconds), Some(pause_seconds)]) if image_only => Hold::Timed {
                seconds,
                pause_seconds,
            },
            _ => {
                eprintln!(
                    "Specify durations from 1 to {MAX_KEEPALIVE_SECONDS} seconds, or --keepalive."
                );
                return ExitCode::from(2);
            }
        };
        report(play(path, image_only, hold))
    }

    fn play(path: &Path, image_only: bool, hold: Hold) -> Result<()> {
        let service_pid = service::running_pid()?;
        let format = match device::connected_format() {
            Ok(format) => format,
            // Several displays are connected. Ask whoever holds the selection.
            Err(_) => match service_pid {
                Some(pid) => {
                    let status = service::call(pid, &Request::ReadDisplay)?.into_display()?;
                    device::device_format(&status.product_id)
                        .ok_or("The playback service returned an unrecognized USB identity.")?
                }
                None => {
                    watchdog::deadline(DISCOVERY_DEADLINE, || Session::open().map(|s| s.format))?
                }
            },
        };

        if let Some(pid) = service_pid {
            let keep = match hold {
                Hold::None => false,
                Hold::UntilStopped => true,
                Hold::Timed { .. } => {
                    return Err(format!(
                        "Timed USB diagnostics require the {} to be stopped.",
                        service::NAME
                    )
                    .into());
                }
            };
            let layout = Arc::new(Layout::Full(media::encode(path, image_only, format)?));
            service::call(pid, &Request::Apply { layout, keep })?.into_done()?;
            println!("The service uploaded and applied the media.");
            if keep {
                println!("The {} keeps the display playing.", service::NAME);
            }
            return Ok(());
        }

        let stop = matches!(hold, Hold::UntilStopped)
            .then(PlaybackStop::create)
            .transpose()?;
        let stopped = || stop.as_ref().is_some_and(PlaybackStop::requested);
        let layout = Layout::Full(media::encode(path, image_only, format)?);
        if stopped() {
            return Ok(());
        }
        let mut session = watchdog::deadline(layout.usb_timeout(), || media::apply(&layout))?;
        drop(layout);
        let (seconds, pause_seconds) = match hold {
            Hold::None => return Ok(()),
            Hold::Timed {
                seconds,
                pause_seconds,
            } => (Some(seconds), pause_seconds),
            Hold::UntilStopped => (None, 0),
        };
        watchdog::watched(KEEPALIVE_DEADLINE, |heartbeat| {
            session.keepalive(
                seconds,
                pause_seconds,
                stopped,
                || {
                    let _ = heartbeat.send(());
                },
                |_| Ok(None),
            )
        })
    }
}
