use std::process::ExitCode;

#[cfg(windows)]
mod desktop;
#[cfg(any(windows, test))]
mod playback;
#[cfg(windows)]
mod settings;
#[cfg(windows)]
mod windows;

#[cfg(windows)]
use playback::media;
#[cfg(windows)]
use windows::{service, usbprint};

const HELP: &str = "RustyKanali\n\nUsage: RustyKanali [probe|devices|inspect|show-image|show|gui|stop]\n\n  probe     Discover connected TRYX display USB interfaces\n  devices   List connected TRYX printer-class displays\n  inspect   Read DeviceInfo and FileList from one connected cooler\n  show-image PATH [SECONDS [PAUSE_SECONDS] | --keepalive]   Upload and Apply a still image\n  show PATH [SECONDS|--keepalive]         Upload and Apply an image, GIF or video\n  gui                                    Open the playback window\n  stop                                   End background playback";

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        #[cfg(windows)]
        [] => desktop::run(),
        #[cfg(not(windows))]
        [] => report_probe(),
        [arg] if arg == "probe" => report_probe(),
        [arg] if arg == "inspect" => report_inspect(),
        #[cfg(windows)]
        [arg] if arg == "gui" => desktop::run(),
        #[cfg(windows)]
        [arg] if arg == "desktop-playback" => desktop::play_worker(),
        #[cfg(windows)]
        [arg] if arg == "devices" => report_media(windows::detected_models().map(|models| {
            if models.is_empty() {
                println!("No known TRYX printer interfaces detected.");
            }
            for (id, model) in models {
                if let Some(format) = windows::device_format(id) {
                    let (width, height) = format.dimensions();
                    let split = if format.supports_split() {
                        ", split screen"
                    } else {
                        ""
                    };
                    println!(
                        "{model} (391A:{}), {width} x {height}, playback and brightness{split}",
                        id.to_ascii_uppercase()
                    );
                }
            }
        })),
        #[cfg(windows)]
        [arg] if arg == "service" => report_media(service::dispatch()),
        #[cfg(windows)]
        [arg] if arg == "upgrade-service" => report_media(service::update::apply()),
        #[cfg(windows)]
        [arg] if service::ServiceChange::parse(arg).is_some() => report_media(service::manage(
            service::ServiceChange::parse(arg).unwrap(),
            None,
        )),
        #[cfg(windows)]
        [arg, key] if arg == "install-service" || arg == "start-service" => report_media(
            key.to_str()
                .filter(|key| usbprint::valid_display_key(key))
                .ok_or_else(|| "Invalid selected display.".into())
                .and_then(|key| {
                    service::manage(service::ServiceChange::parse(arg).unwrap(), Some(key))
                }),
        ),
        #[cfg(windows)]
        [arg, key] if arg == "select-service-display" => report_media(
            key.to_str()
                .filter(|key| usbprint::valid_display_key(key))
                .ok_or_else(|| "Invalid selected display.".into())
                .and_then(service::set_stopped_preference),
        ),
        #[cfg(windows)]
        [arg] if arg == "list-verified-displays" => report_media(with_usb_deadline(12, || {
            let selected = settings::preferred_display(true).map_err(|error| error.to_string())?;
            let list = usbprint::list_verified(None, selected.as_deref())?;
            println!("{list}");
            Ok(())
        })),
        #[cfg(windows)]
        [arg, folder] if arg == "create-shortcut" => report_media(
            windows::shortcut::create(folder.as_ref())
                .map(drop)
                .map_err(|error| error.to_string()),
        ),
        #[cfg(windows)]
        [arg] if arg == "stop" => report_media(service::stop_playback()),
        #[cfg(windows)]
        [arg, path] if arg == "show-image" || arg == "show" => {
            show(path.as_ref(), arg == "show-image", None, false, 0)
        }
        #[cfg(windows)]
        [arg, path, duration] if arg == "show-image" || arg == "show" => {
            if duration == "--keepalive" {
                return show(path.as_ref(), arg == "show-image", None, true, 0);
            }
            match duration
                .to_str()
                .and_then(|value| value.parse::<u32>().ok())
            {
                Some(seconds @ 1..=3600) => {
                    show(path.as_ref(), arg == "show-image", Some(seconds), false, 0)
                }
                _ => {
                    eprintln!("Specify keepalive duration from 1 to 3600 seconds or --keepalive.");
                    ExitCode::from(2)
                }
            }
        }
        #[cfg(windows)]
        [arg, path, seconds, pause] if arg == "show-image" => {
            let duration = |value: &std::ffi::OsStr| value.to_str()?.parse::<u32>().ok();
            match (duration(seconds), duration(pause)) {
                (Some(seconds @ 1..=3600), Some(pause @ 1..=3600)) => {
                    show(path.as_ref(), true, Some(seconds), false, pause)
                }
                _ => {
                    eprintln!(
                        "Specify both Ping and receive-only durations from 1 to 3600 seconds."
                    );
                    ExitCode::from(2)
                }
            }
        }
        [arg] if arg == "--help" || arg == "-h" => {
            println!("{HELP}");
            ExitCode::SUCCESS
        }
        [arg] if arg == "--version" || arg == "-V" => {
            println!("RustyKanali {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("{HELP}");
            ExitCode::from(2)
        }
    }
}

fn report_inspect() -> ExitCode {
    #[cfg(windows)]
    let result = with_usb_deadline(14, usbprint::Session::inspect);
    #[cfg(not(windows))]
    let result: Result<(), String> = Err("the USB query backend requires Windows".into());

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Inspect failed: {error}");
            ExitCode::from(1)
        }
    }
}

fn report_probe() -> ExitCode {
    match count_interfaces() {
        Ok(0) => {
            eprintln!("No recognized TRYX display USB interface found.");
            ExitCode::from(1)
        }
        Ok(count) => {
            println!("TRYX: {count} connected display USB interface(s)");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("Probe failed: {error}");
            ExitCode::from(1)
        }
    }
}

fn count_interfaces() -> Result<usize, String> {
    #[cfg(windows)]
    {
        windows::count_display_interfaces()
    }
    #[cfg(not(windows))]
    {
        Err("the USB discovery backend requires Windows".into())
    }
}

#[cfg(windows)]
fn show(
    path: &std::path::Path,
    image_only: bool,
    seconds: Option<u32>,
    persistent: bool,
    pause_seconds: u32,
) -> ExitCode {
    report_media(play(path, image_only, seconds, persistent, pause_seconds))
}

#[cfg(windows)]
fn play(
    path: &std::path::Path,
    image_only: bool,
    seconds: Option<u32>,
    persistent: bool,
    pause_seconds: u32,
) -> Result<(), String> {
    let service_pid = service::installed_pid()?;
    let format = windows::connected_format().or_else(|_| {
        if let Some(pid) = service_pid {
            let response = service::display_control(pid, None)?;
            response
                .rsplit('\t')
                .next()
                .and_then(windows::device_format)
                .ok_or_else(|| "The playback service returned an unrecognized USB identity.".into())
        } else {
            with_usb_deadline(12, || {
                usbprint::Session::open().map(|session| session.format)
            })
        }
    })?;
    if let Some(pid) = service_pid {
        if seconds.is_some() {
            return Err(
                "Timed USB diagnostics require the Windows service to be uninstalled.".into(),
            );
        }
        let prepared = media::encode(path, image_only, format)?;
        service::apply(pid, &prepared, persistent)?;
        desktop::notice(format_args!("Service verified upload and Apply."));
        if persistent {
            desktop::notice(format_args!(
                "USB keepalive is running in the Windows service."
            ));
        }
        return Ok(());
    }
    let hold_usb = persistent;
    let stop = hold_usb.then(usbprint::PlaybackStop::create).transpose()?;
    let should_stop = || stop.as_ref().is_some_and(usbprint::PlaybackStop::requested);
    let prepared = media::encode(path, image_only, format)?;
    if should_stop() {
        return Ok(());
    }
    let layout = media::Layout::Full(prepared);
    let mut session = with_usb_deadline(layout.usb_timeout(), || media::apply(&layout))?;
    drop(layout);
    if seconds.is_some() || hold_usb {
        with_usb_watchdog(8, |watchdog| {
            session.keepalive(seconds, pause_seconds, should_stop, || {
                let _ = watchdog.send(());
            })
        })?;
    }
    Ok(())
}

#[cfg(windows)]
fn report_media(result: Result<(), String>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(1)
        }
    }
}

#[cfg(windows)]
fn with_usb_deadline<T>(seconds: u64, work: impl FnOnce() -> T) -> T {
    with_usb_watchdog(seconds, |_| work())
}

#[cfg(windows)]
fn with_usb_watchdog<T>(seconds: u64, work: impl FnOnce(&std::sync::mpsc::Sender<()>) -> T) -> T {
    // Cover synchronous driver calls and cancellation cleanup in addition to
    // overlapped waits. Windows owns handle teardown if the watchdog exits.
    let (progress, watchdog) = std::sync::mpsc::channel::<()>();
    let guard = std::thread::spawn(move || {
        loop {
            match watchdog.recv_timeout(std::time::Duration::from_secs(seconds)) {
                Ok(()) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    eprintln!("Windows USB driver exceeded the {seconds}-second deadline.");
                    service::report_watchdog_shutdown();
                    std::process::exit(1);
                }
            }
        }
    });
    let result = work(&progress);
    drop(progress);
    guard.join().expect("USB watchdog failed");
    result
}
