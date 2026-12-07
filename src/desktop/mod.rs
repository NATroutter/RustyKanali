mod app;
mod cache;
mod crop;
mod process_job;
mod tasks;
mod toasts;

use std::io::{Read, Write};
use std::process::ExitCode;
use std::sync::mpsc;

use eframe::egui;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::System::Console::{FreeConsole, GetConsoleProcessList};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{ICON_BIG, LoadIconW, SendMessageW, WM_SETICON};

use crate::playback::media::Layout;
use crate::windows::{service, usbprint::PlaybackStop};

pub fn run() -> ExitCode {
    let mut attached = [0; 2];
    // Double-clicking creates a console for the EXE. Leave shared terminals alone.
    if unsafe { GetConsoleProcessList(attached.as_mut_ptr(), 2) } == 1 {
        unsafe { FreeConsole() };
    }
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
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    crate::report_media(
        eframe::run_native(
            "RustyKanali",
            options,
            Box::new(|cc| {
                set_taskbar_icon(cc);
                Ok(Box::new(app::Desktop::new(cc)))
            }),
        )
        .map_err(|error| error.to_string()),
    )
}

fn set_taskbar_icon(context: &eframe::CreationContext<'_>) {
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

pub fn notice(message: std::fmt::Arguments<'_>) {
    let _ = writeln!(std::io::stdout().lock(), "{message}");
}

pub fn play_worker() -> ExitCode {
    let stop = match PlaybackStop::take_over() {
        Ok(stop) => stop,
        Err(error) => {
            worker_reply(Err(error));
            return ExitCode::FAILURE;
        }
    };
    let (send, receive) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut input = std::io::stdin().lock();
        let mut header = [0; 5];
        while input.read_exact(&mut header).is_ok() {
            let size = u32::from_le_bytes(header[1..].try_into().unwrap()) as usize;
            let action = match (header[0], size) {
                (3, 0) => Ok(service::Action::Display(None)),
                (4, level @ 0..=100) => Ok(service::Action::Display(Some(level as u8))),
                (5, 0) => Ok(service::Action::ListDisplays),
                (6, size) => {
                    service::read_display_key(&mut input, size).map(service::Action::SelectDisplay)
                }
                (count, _) => Layout::read_wire(&mut input, count, size)
                    .map(|layout| service::Action::Apply(layout, true)),
            };
            match action {
                Ok(action) => {
                    let (reply, result) = mpsc::sync_channel(1);
                    if send.send((action, reply)).is_err() {
                        break;
                    }
                    let Ok(result) = result.recv() else { break };
                    worker_reply(result);
                }
                Err(error) => {
                    worker_reply(Err(error));
                    break;
                }
            }
        }
    });
    service::playback(receive, false, false, || stop.requested());
    ExitCode::SUCCESS
}

fn worker_reply(result: Result<String, String>) {
    match result {
        Ok(result) => notice(format_args!("desktop-result OK {result}")),
        Err(error) => notice(format_args!(
            "desktop-result {}",
            error.replace(['\n', '\r'], " ")
        )),
    }
}
