mod app;
mod backup;
mod cache;
mod crop;
mod process_job;
mod settings_ui;
mod system_info;
mod tasks;
mod toasts;
mod tray;
mod update;

use std::io;
use std::process::ExitCode;
use std::sync::mpsc;

use eframe::egui;

use crate::device::PlaybackStop;
use crate::service::ipc::{Message, Request};
use crate::service::playback::{self, Host, Job};

pub fn run() -> ExitCode {
    #[cfg(windows)]
    free_own_console();
    if !tray::first_instance() {
        return ExitCode::SUCCESS;
    }
    crate::settings::tidy();
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1056.0, 804.0])
        .with_min_inner_size([700.0, 510.0]);
    if let Ok(icon) = image::load_from_memory_with_format(
        include_bytes!("../../assets/branding/icon.ico"),
        image::ImageFormat::Ico,
    ) {
        let rgba = icon.into_rgba8();
        let icon = egui::IconData {
            width: rgba.width(),
            height: rgba.height(),
            rgba: rgba.into_raw(),
        };
        viewport = viewport.with_icon(icon);
    }
    // Wayland and X11 match the window to rustykanali.desktop by this id.
    #[cfg(target_os = "linux")]
    {
        viewport = viewport.with_app_id("rustykanali");
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    let result = eframe::run_native(
        "RustyKanali",
        options,
        Box::new(|cc| {
            #[cfg(windows)]
            set_taskbar_icon(cc);
            tray::mark_window(cc);
            Ok(Box::new(app::Desktop::new(cc)))
        }),
    );
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            log::error!("The window could not open. {error}");
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

/// Double-clicking creates a console for the EXE. Leave shared terminals alone.
#[cfg(windows)]
fn free_own_console() {
    use windows_sys::Win32::System::Console::{FreeConsole, GetConsoleProcessList};

    let mut attached = [0; 2];
    if unsafe { GetConsoleProcessList(attached.as_mut_ptr(), 2) } == 1 {
        unsafe { FreeConsole() };
    }
}

#[cfg(windows)]
fn set_taskbar_icon(context: &eframe::CreationContext<'_>) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        ICON_BIG, LoadIconW, SendMessageW, WM_SETICON,
    };

    let Ok(window) = context.window_handle() else {
        return;
    };
    let RawWindowHandle::Win32(window) = window.as_raw() else {
        return;
    };
    unsafe {
        let module = GetModuleHandleW(std::ptr::null());
        if !module.is_null() {
            // Resource 1 is the shared logo-only icon embedded by build.rs.
            let icon = LoadIconW(module, std::ptr::without_provenance(1));
            if !icon.is_null() {
                SendMessageW(
                    window.hwnd.get() as _,
                    WM_SETICON,
                    ICON_BIG as usize,
                    icon as isize,
                );
            }
        }
    }
}

/// Sends one message to the desktop that started this worker. Standard
/// output carries only messages. Diagnostics go to the log file.
fn send_to_desktop(message: &Message) {
    if let Err(error) = message.write_to(io::stdout().lock()) {
        log::warn!("Could not send a message to the desktop. {error}");
    }
}

/// The desktop's own playback process, used while the background service is
/// not installed. It reads requests from standard input until the desktop
/// closes it, and holds the display like the service does.
pub fn play_worker() -> ExitCode {
    let stop = match PlaybackStop::take_over() {
        Ok(stop) => stop,
        Err(error) => {
            send_to_desktop(&Message::Reply(Err(error)));
            return ExitCode::FAILURE;
        }
    };
    let (jobs, receive) = mpsc::sync_channel::<Job>(1);
    std::thread::spawn(move || {
        let mut input = io::stdin().lock();
        loop {
            let request = match Request::read_from(&mut input) {
                Ok(Some(request)) => request,
                Ok(None) => break,
                Err(error) => {
                    log::error!("The desktop sent an invalid request. {error}");
                    send_to_desktop(&Message::Reply(Err(error)));
                    break;
                }
            };
            let (reply, result) = mpsc::sync_channel(1);
            if jobs.send((request, reply)).is_err() {
                break;
            }
            let Ok(result) = result.recv() else { break };
            send_to_desktop(&Message::Reply(result));
        }
    });
    playback::run(
        receive,
        Host::Standalone,
        || stop.requested(),
        |link| send_to_desktop(&Message::Link(link.clone())),
    );
    ExitCode::SUCCESS
}
