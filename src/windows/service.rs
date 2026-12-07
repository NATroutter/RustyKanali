use std::ffi::c_void;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, RawHandle};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::time::{Duration, Instant};

use crate::playback::media::{self, Layout, Prepared};

const SERVICE: &str = "RustyKanali";
const PIPE: &str = r"\\.\pipe\RustyKanali.Playback.v1";
const ACCESS: u32 = 0x0010_0083; // Synchronize, read/write data and read attributes
const TICK: Duration = Duration::from_millis(25);
static STOPPING: AtomicBool = AtomicBool::new(false);
static STATUS: AtomicPtr<c_void> = AtomicPtr::new(null_mut());

#[repr(C)]
struct ServiceEntry {
    name: *const u16,
    main: Option<unsafe extern "system" fn(u32, *const *const u16)>,
}

#[repr(C)]
struct ServiceStatus {
    kind: u32,
    state: u32,
    controls: u32,
    errors: u32,
    service_error: u32,
    progress: u32,
    wait: u32,
}

#[repr(C)]
struct SecurityAttributes {
    size: u32,
    descriptor: *mut c_void,
    inherit: i32,
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        security: *const c_void,
        disposition: u32,
        flags: u32,
        template: RawHandle,
    ) -> RawHandle;
    fn StartServiceCtrlDispatcherW(table: *const ServiceEntry) -> i32;
    fn RegisterServiceCtrlHandlerExW(
        name: *const u16,
        callback: unsafe extern "system" fn(u32, u32, RawHandle, RawHandle) -> u32,
        context: RawHandle,
    ) -> RawHandle;
    fn SetServiceStatus(handle: RawHandle, status: *const ServiceStatus) -> i32;
    fn OpenSCManagerW(machine: *const u16, database: *const u16, access: u32) -> RawHandle;
    fn OpenServiceW(manager: RawHandle, name: *const u16, access: u32) -> RawHandle;
    fn QueryServiceStatusEx(
        service: RawHandle,
        info: u32,
        buffer: *mut u32,
        size: u32,
        needed: *mut u32,
    ) -> i32;
    fn CloseServiceHandle(handle: RawHandle) -> i32;
    fn CreateServiceW(
        manager: RawHandle,
        name: *const u16,
        display: *const u16,
        access: u32,
        kind: u32,
        start: u32,
        error: u32,
        path: *const u16,
        group: *const u16,
        tag: *mut u32,
        dependencies: *const u16,
        account: *const u16,
        password: *const u16,
    ) -> RawHandle;
    fn StartServiceW(service: RawHandle, argc: u32, argv: *const *const u16) -> i32;
    fn ControlService(service: RawHandle, control: u32, status: *mut ServiceStatus) -> i32;
    fn DeleteService(service: RawHandle) -> i32;
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        text: *const u16,
        revision: u32,
        descriptor: *mut RawHandle,
        size: *mut u32,
    ) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateNamedPipeW(
        name: *const u16,
        access: u32,
        mode: u32,
        instances: u32,
        output: u32,
        input: u32,
        timeout: u32,
        attributes: *const SecurityAttributes,
    ) -> RawHandle;
    fn ConnectNamedPipe(pipe: RawHandle, overlapped: RawHandle) -> i32;
    fn DisconnectNamedPipe(pipe: RawHandle) -> i32;
    fn GetNamedPipeServerProcessId(pipe: RawHandle, pid: *mut u32) -> i32;
    fn LocalFree(memory: RawHandle) -> RawHandle;
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

pub fn dispatch() -> Result<(), String> {
    let name = wide(SERVICE);
    let entries = [
        ServiceEntry {
            name: name.as_ptr(),
            main: Some(service_main),
        },
        ServiceEntry {
            name: null(),
            main: None,
        },
    ];
    if unsafe { StartServiceCtrlDispatcherW(entries.as_ptr()) } == 0 {
        return Err(format!(
            "Windows Service Control Manager: {}",
            io::Error::last_os_error()
        ));
    }
    Ok(())
}

unsafe extern "system" fn control(command: u32, _: u32, _: RawHandle, _: RawHandle) -> u32 {
    if command == 1 || command == 5 {
        STOPPING.store(true, Ordering::Release);
    }
    0
}

fn stopping() -> bool {
    STOPPING.load(Ordering::Acquire)
}

fn report(state: u32, errors: u32, progress: u32) {
    let pending = matches!(state, 2 | 3);
    let status = ServiceStatus {
        kind: 0x10,
        state,
        controls: if state == 4 { 5 } else { 0 },
        errors,
        service_error: 0,
        progress,
        wait: if pending { 8000 } else { 0 },
    };
    unsafe {
        SetServiceStatus(STATUS.load(Ordering::Acquire), &status);
    }
}

unsafe extern "system" fn service_main(argc: u32, argv: *const *const u16) {
    let handle =
        unsafe { RegisterServiceCtrlHandlerExW(wide(SERVICE).as_ptr(), control, null_mut()) };
    if handle.is_null() {
        return;
    }
    STATUS.store(handle, Ordering::Release);
    report(2, 0, 1);
    // The SCM supplies the service name followed by the arguments from StartServiceW.
    let restore_on_install = argc == 2
        && !argv.is_null()
        && unsafe {
            windows::core::PCWSTR(*argv.add(1))
                .to_string()
                .is_ok_and(|arg| arg == "restore")
        };
    let status = match serve(restore_on_install) {
        Ok(()) => 0,
        Err(error) => error.raw_os_error().unwrap_or(31) as u32,
    };
    report(1, status, 0);
}

struct ScHandle(RawHandle);
impl Drop for ScHandle {
    fn drop(&mut self) {
        unsafe {
            CloseServiceHandle(self.0);
        }
    }
}

// Returning None means the service is not registered, permitting the standalone
// path. An installed but stopped service is reported explicitly.
pub fn installed_pid() -> Result<Option<u32>, String> {
    match service_state()? {
        None => Ok(None),
        Some((4, pid)) if pid != 0 => Ok(Some(pid)),
        _ => Err("The RustyKanali Windows service is installed but is not running.".into()),
    }
}

pub fn service_state() -> Result<Option<(u32, u32)>, String> {
    let manager = ScHandle(unsafe { OpenSCManagerW(null(), null(), 1) });
    if manager.0.is_null() {
        return Err(io::Error::last_os_error().to_string());
    }
    let service = unsafe { OpenServiceW(manager.0, wide(SERVICE).as_ptr(), 4) };
    if service.is_null() {
        let error = io::Error::last_os_error();
        return if error.raw_os_error() == Some(1060) {
            Ok(None)
        } else {
            Err(error.to_string())
        };
    }
    let service = ScHandle(service);
    let mut buffer = [0_u32; 9];
    let mut needed = 0;
    if unsafe { QueryServiceStatusEx(service.0, 0, buffer.as_mut_ptr(), 36, &mut needed) } == 0 {
        return Err(io::Error::last_os_error().to_string());
    }
    Ok(Some((buffer[1], buffer[7])))
}

fn last_error() -> String {
    io::Error::last_os_error().to_string()
}

pub fn manage(install: bool) -> Result<(), String> {
    if install {
        install_service()
    } else {
        uninstall_service()
    }
}

fn installed_executable() -> Result<std::path::PathBuf, String> {
    Ok(crate::settings::program_files()
        .map_err(|error| error.to_string())?
        .join("RustyKanali")
        .join("RustyKanali.exe"))
}

fn install_service() -> Result<(), String> {
    let manager = ScHandle(unsafe { OpenSCManagerW(null(), null(), 3) });
    if manager.0.is_null() {
        return Err(last_error());
    }
    if service_state()?.is_some() {
        return Err("RustyKanali is already installed as a service.".into());
    }
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    let destination = installed_executable()?;
    if executable != destination {
        std::fs::create_dir_all(destination.parent().unwrap()).map_err(|e| e.to_string())?;
        std::fs::copy(&executable, &destination).map_err(|e| e.to_string())?;
    }
    use std::os::windows::ffi::OsStrExt;
    let image: Vec<_> = std::iter::once(b'"' as u16)
        .chain(destination.as_os_str().encode_wide())
        .chain("\" service".encode_utf16())
        .chain([0])
        .collect();
    let handle = unsafe {
        CreateServiceW(
            manager.0,
            wide(SERVICE).as_ptr(),
            wide("RustyKanali Display Playback").as_ptr(),
            0x0001_0010,
            0x10,
            2,
            1,
            image.as_ptr(),
            null(),
            null_mut(),
            null(),
            wide("NT AUTHORITY\\LocalService").as_ptr(),
            null(),
        )
    };
    if handle.is_null() {
        return Err(last_error());
    }
    let handle = ScHandle(handle);
    let name = wide(SERVICE);
    let restore = wide("restore");
    let args = [name.as_ptr(), restore.as_ptr()];
    if unsafe { StartServiceW(handle.0, args.len() as u32, args.as_ptr()) } == 0 {
        return Err(format!(
            "Service registered, but it could not start. {}",
            last_error()
        ));
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    let pid = loop {
        match service_state()? {
            Some((4, pid)) if pid != 0 => break pid,
            Some((2, _)) if Instant::now() < deadline => std::thread::sleep(TICK),
            _ => {
                return Err(
                    "The service was registered but did not reach the running state.".into(),
                );
            }
        }
    };
    crate::windows::usbprint::PlaybackStop::handoff()?;
    request(pid, 7, 0, false, &[]).map(drop)
}

fn uninstall_service() -> Result<(), String> {
    let manager = ScHandle(unsafe { OpenSCManagerW(null(), null(), 1) });
    if manager.0.is_null() {
        return Err(last_error());
    }
    let handle = unsafe { OpenServiceW(manager.0, wide(SERVICE).as_ptr(), 0x0001_0024) };
    if handle.is_null() {
        return if io::Error::last_os_error().raw_os_error() == Some(1060) {
            Ok(())
        } else {
            Err(last_error())
        };
    }
    let handle = ScHandle(handle);
    let mut status = ServiceStatus {
        kind: 0,
        state: 0,
        controls: 0,
        errors: 0,
        service_error: 0,
        progress: 0,
        wait: 0,
    };
    if unsafe { ControlService(handle.0, 1, &mut status) } == 0
        && !matches!(io::Error::last_os_error().raw_os_error(), Some(1061 | 1062))
    {
        return Err(last_error());
    }
    let deadline = Instant::now() + Duration::from_secs(30);
    while service_state()?.is_some_and(|(state, _)| state != 1) {
        if Instant::now() >= deadline {
            return Err(
                "The service is still stopping. Try Uninstall again after playback finishes."
                    .into(),
            );
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    if unsafe { DeleteService(handle.0) } == 0 {
        return Err(last_error());
    }
    drop(handle);
    let destination = installed_executable()?;
    if let Err(error) = std::fs::remove_file(&destination)
        && error.kind() != io::ErrorKind::NotFound
    {
        return Err(format!(
            "Service removed. Could not remove the copy in Program Files. {error}"
        ));
    }
    let _ = std::fs::remove_dir(destination.parent().unwrap());
    Ok(())
}

fn connect(name: &str, pid: u32) -> Result<File, String> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let pipe = loop {
        let handle = unsafe {
            CreateFileW(
                wide(name).as_ptr(),
                ACCESS,
                0,
                null(),
                3,
                0x0011_0000,
                null_mut(),
            ) // SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION
        };
        if handle as isize != -1 {
            break unsafe { File::from_raw_handle(handle) };
        }
        let error = io::Error::last_os_error();
        if !matches!(error.raw_os_error(), Some(2 | 231)) || Instant::now() >= deadline {
            return Err(format!(
                "Could not connect to the Windows playback service. {error}"
            ));
        }
        std::thread::sleep(TICK);
    };
    let mut actual_pid = 0;
    if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut actual_pid) } == 0
        || actual_pid != pid
    {
        return Err("The playback pipe is not owned by the RustyKanali service.".into());
    }
    Ok(pipe)
}

fn request(pid: u32, command: u8, kind: u8, keep: bool, bytes: &[u8]) -> Result<String, String> {
    let mut pipe = connect(PIPE, pid)?;
    pipe.write_all(&header(command, kind, keep, bytes.len()))
        .and_then(|_| pipe.write_all(bytes))
        .map_err(|e| e.to_string())?;
    read_reply(pipe)
}

fn header(command: u8, kind: u8, keep: bool, length: usize) -> [u8; 7] {
    let mut header = [command, kind, u8::from(keep), 0, 0, 0, 0];
    header[3..].copy_from_slice(&(length as u32).to_le_bytes());
    header
}

fn read_reply(mut pipe: File) -> Result<String, String> {
    let mut length = [0; 2];
    pipe.read_exact(&mut length)
        .map_err(|e| format!("Playback service disconnected. {e}"))?;
    let length = u16::from_le_bytes(length);
    let mut result = vec![0; usize::from(length & 0x7fff)];
    pipe.read_exact(&mut result).map_err(|e| e.to_string())?;
    // Let the server know that disconnecting will no longer discard output.
    let _ = pipe.write_all(&[0]);
    let result = String::from_utf8_lossy(&result).into_owned();
    if result.is_empty() || length & 0x8000 != 0 {
        Ok(result)
    } else {
        Err(result)
    }
}

pub fn apply(pid: u32, prepared: &Prepared, keep: bool) -> Result<(), String> {
    check_device_support(pid)?;
    let (kind, bytes) = prepared.wire();
    request(pid, 1, kind, keep, bytes).map(drop)
}

pub fn apply_layout(pid: u32, layout: &Layout<Prepared>) -> Result<(), String> {
    check_device_support(pid)?;
    match request(pid, 4, 0, false, &[]) {
        Ok(_) => {}
        Err(error) if error == "Unsupported playback service request." => {
            return match layout {
                Layout::Full(item) => apply(pid, item, true),
                Layout::Split(_, _) => Err("Split playback requires the current RustyKanali service. Reinstall it from Settings.".into()),
            };
        }
        Err(error) => return Err(error),
    }
    let mut pipe = connect(PIPE, pid)?;
    let count = layout.items().count() as u8;
    pipe.write_all(&header(3, count, true, layout.wire_len()))
        .and_then(|_| layout.write_wire(&mut pipe))
        .map_err(|error| error.to_string())?;
    read_reply(pipe).map(drop)
}

pub fn display_control(pid: u32, level: Option<u8>) -> Result<String, String> {
    check_device_support(pid)?;
    let (command, kind) = level.map_or((5, 0), |level| (6, level));
    request(pid, command, kind, false, &[]).map_err(|error| {
        if error == "Unsupported playback service request." {
            "Display controls require the current RustyKanali service. Reinstall it from Settings."
                .into()
        } else {
            error
        }
    })
}

fn check_device_support(pid: u32) -> Result<(), String> {
    let (id, _, _) = crate::windows::display_interface()?;
    if id != "1021" {
        request(pid, 8, 0, false, &[]).map_err(|error| {
            if error == "Unsupported playback service request." {
                "This display requires the current RustyKanali service. Reinstall it from Settings."
                    .into()
            } else {
                error
            }
        })?;
    }
    Ok(())
}

pub fn stop_playback() -> Result<(), String> {
    match installed_pid()? {
        Some(pid) => request(pid, 2, 0, false, &[]).map(drop),
        None => crate::windows::usbprint::PlaybackStop::request_stop(),
    }
}

fn server(name: &str) -> io::Result<File> {
    let mut descriptor = null_mut();
    // Interactive users can exchange bytes on this local pipe. They cannot
    // create another instance. The service never accepts paths or executables.
    let sddl = wide("D:P(A;;GA;;;SY)(A;;GA;;;LS)(A;;GA;;;BA)(A;;0x00100083;;;IU)");
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            1,
            &mut descriptor,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let attributes = SecurityAttributes {
        size: std::mem::size_of::<SecurityAttributes>() as u32,
        descriptor,
        inherit: 0,
    };
    // First instance + duplex, local-only, nonblocking byte-mode pipe.
    let handle = unsafe {
        CreateNamedPipeW(
            wide(name).as_ptr(),
            0x0008_0003,
            0x09,
            1,
            8192,
            65536,
            0,
            &attributes,
        )
    };
    let error = io::Error::last_os_error();
    unsafe {
        LocalFree(descriptor);
    }
    if handle as isize == -1 {
        Err(error)
    } else {
        Ok(unsafe { File::from_raw_handle(handle) })
    }
}

pub(crate) type Job = (Action, SyncSender<Result<String, String>>);
pub(crate) enum Action {
    Apply(Layout<Prepared>, bool),
    Display(Option<u8>),
    Restore,
    Stop,
}

fn serve(restore_on_install: bool) -> io::Result<()> {
    let mut pipe = server(PIPE)?;
    let (send, receive) = mpsc::sync_channel(1);
    let worker = std::thread::spawn(move || playback(receive, true, restore_on_install, stopping));
    report(4, 0, 0);
    let result = (|| {
        while !stopping() {
            if !wait_for_client(&pipe)? {
                std::thread::sleep(TICK);
                continue;
            }
            if let Some(result) = handle_client(&mut pipe, &send) {
                reply(&mut pipe, result);
            }
            // Wait for the client to acknowledge the response before
            // disconnecting, which discards unread bytes.
            let mut probe = [0; 1];
            let deadline = Instant::now() + Duration::from_secs(2);
            let _ = read_pipe(&mut pipe, &mut probe, deadline);
            unsafe {
                DisconnectNamedPipe(pipe.as_raw_handle());
            }
        }
        Ok(())
    })();
    STOPPING.store(true, Ordering::Release);
    drop(send);
    let mut progress = 1;
    while !worker.is_finished() {
        report(3, 0, progress);
        progress += 1;
        std::thread::sleep(Duration::from_secs(1));
    }
    worker
        .join()
        .map_err(|_| io::Error::other("USB worker failed"))?;
    result
}

fn wait_for_client(pipe: &File) -> io::Result<bool> {
    let handle = pipe.as_raw_handle();
    if unsafe { ConnectNamedPipe(handle, null_mut()) } != 0 {
        // PIPE_NOWAIT reports success when transitioning to listening.
        return Ok(false);
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        Some(535) => Ok(true),
        Some(536) => Ok(false),
        Some(232) => {
            unsafe {
                DisconnectNamedPipe(handle);
            }
            Ok(false)
        }
        _ => Err(error),
    }
}

fn read_pipe(pipe: &mut File, mut buffer: &mut [u8], deadline: Instant) -> io::Result<()> {
    while !buffer.is_empty() && !stopping() && Instant::now() < deadline {
        match pipe.read(buffer) {
            Ok(0) => std::thread::sleep(TICK),
            Ok(count) => buffer = &mut buffer[count..],
            Err(error) if error.raw_os_error() == Some(232) => std::thread::sleep(TICK),
            Err(error) => return Err(error),
        }
    }
    if buffer.is_empty() {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "Incomplete service request",
        ))
    }
}

fn handle_client(pipe: &mut File, send: &SyncSender<Job>) -> Option<Result<String, String>> {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut header = [0; 7];
    read_pipe(pipe, &mut header, deadline).ok()?;
    let size = u32::from_le_bytes(header[3..].try_into().unwrap()) as usize;
    let action = match header[..3] {
        [4 | 8, 0, 0] if size == 0 => return Some(Ok(String::new())),
        [5, 0, 0] if size == 0 => Action::Display(None),
        [6, level @ 0..=100, 0] if size == 0 => Action::Display(Some(level)),
        [7, 0, 0] if size == 0 => Action::Restore,
        [2, 0, 0] if size == 0 => Action::Stop,
        [1, kind, keep @ 0..=1] if (1..media::MAX_MEDIA_STREAM).contains(&size) => {
            let mut bytes = vec![0; size];
            read_pipe(pipe, &mut bytes, deadline).ok()?;
            match Prepared::from_wire(kind, bytes) {
                Ok(prepared) => Action::Apply(Layout::Full(prepared), keep == 1),
                Err(error) => return Some(Err(error)),
            }
        }
        [3, count @ 1..=2, 1] if (1..=media::MAX_LAYOUT_PAYLOAD).contains(&size) => {
            match Layout::read_wire(PipeReader { pipe, deadline }, count, size) {
                Ok(layout) => Action::Apply(layout, true),
                Err(error) => return Some(Err(error)),
            }
        }
        _ => return Some(Err("Unsupported playback service request.".into())),
    };
    let (reply, receive) = mpsc::sync_channel(1);
    if send.send((action, reply)).is_err() {
        return Some(Err("USB worker is unavailable.".into()));
    }
    while !stopping() {
        match receive.recv_timeout(Duration::from_millis(200)) {
            Ok(result) => return Some(result),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Some(Err("USB worker disconnected.".into()));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
    None
}

struct PipeReader<'a> {
    pipe: &'a mut File,
    deadline: Instant,
}

impl Read for PipeReader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        read_pipe(self.pipe, buffer, self.deadline)?;
        Ok(buffer.len())
    }
}

fn reply(pipe: &mut File, result: Result<String, String>) {
    let (body, data) = match &result {
        Ok(body) => (body, if body.is_empty() { 0 } else { 0x8000 }),
        Err(body) => (body, 0),
    };
    let bytes = body.as_bytes();
    let size = bytes.len().min(4096);
    let mut response = (size as u16 | data).to_le_bytes().to_vec();
    response.extend_from_slice(&bytes[..size]);
    let _ = pipe.write_all(&response);
}

pub(crate) fn playback(
    receive: Receiver<Job>,
    service_mode: bool,
    restore_on_install: bool,
    stopping: impl Fn() -> bool,
) {
    let save_resume = |enabled| {
        if service_mode {
            crate::settings::set_service_playback(enabled).map_err(|error| error.to_string())
        } else {
            Ok(())
        }
    };
    let mut resume = if service_mode {
        restore_on_install || crate::settings::service_playback().unwrap_or(false)
    } else {
        true
    };
    let mut session = None;
    let mut next = None;
    let mut reconnecting = false;
    while !stopping() {
        let job = match next.take() {
            Some(job) => Some(job),
            None => match receive.try_recv() {
                Ok(job) => Some(job),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => break,
            },
        };
        let did_work = job.is_some();
        if let Some((action, reply)) = job {
            match action {
                Action::Apply(layout, keep) => {
                    let result = crate::with_usb_deadline(layout.usb_timeout(), || {
                        if let Some(session) = session.as_mut() {
                            media::apply_to(session, &layout)
                        } else {
                            session = Some(media::apply(&layout)?);
                            Ok(())
                        }
                    });
                    let result = result.and_then(|()| {
                        resume = keep;
                        reconnecting = false;
                        if !keep {
                            session = None;
                        }
                        save_resume(keep)
                    });
                    let _ = reply.send(result.map(|()| String::new()));
                }
                Action::Display(level) => {
                    let result = crate::with_usb_deadline(13, || {
                        let mut temporary;
                        let display = match session.as_mut() {
                            Some(session) => session,
                            None => {
                                temporary = crate::windows::usbprint::Session::open()?;
                                &mut temporary
                            }
                        };
                        match level {
                            Some(level) => media::set_brightness(display, level),
                            None => media::display_info(display),
                        }
                    });
                    let _ = reply.send(result);
                }
                Action::Restore => {
                    resume = true;
                    let result = (|| {
                        save_resume(true)?;
                        if session.is_none() && crate::windows::count_display_interfaces()? != 1 {
                            // Keep the restore pending until a single supported display connects.
                            return Ok(());
                        }
                        resume = restore_session(&mut session)?;
                        reconnecting = false;
                        if !resume {
                            save_resume(false)?;
                        }
                        Ok(())
                    })();
                    let _ = reply.send(result.map(|()| String::new()));
                }
                Action::Stop => {
                    resume = false;
                    reconnecting = false;
                    session = None;
                    let _ = reply.send(save_resume(false).map(|()| String::new()));
                }
            }
        } else if resume
            && session.is_none()
            && crate::windows::count_display_interfaces().is_ok_and(|count| count == 1)
        {
            match restore_session(&mut session) {
                Ok(restored) => {
                    resume = restored;
                    if restore_on_install && restored {
                        let _ = save_resume(true);
                    }
                    reconnecting = false;
                    crate::desktop::notice(format_args!(
                        "desktop-link {}",
                        if resume { "ready" } else { "idle" }
                    ));
                }
                Err(error) if !reconnecting => {
                    reconnecting = true;
                    report_reconnect(&error);
                }
                Err(_) => {}
            }
        }

        if let Some(playing) = session.as_mut() {
            let result = crate::with_usb_watchdog(8, |watchdog| {
                playing.keepalive(
                    None,
                    0,
                    || match receive.try_recv() {
                        Ok(job) => {
                            next = Some(job);
                            true
                        }
                        Err(mpsc::TryRecvError::Disconnected) => true,
                        Err(mpsc::TryRecvError::Empty) => stopping(),
                    },
                    || {
                        let _ = watchdog.send(());
                    },
                )
            });
            if let Err(error) = result {
                reconnecting = true;
                report_reconnect(&error);
                session = None;
            }
        }

        if next.is_none() && !stopping() {
            if did_work && resume && session.is_none() {
                continue;
            }
            let delay = Duration::from_secs(if resume { 2 } else { 1 });
            match receive.recv_timeout(delay) {
                Ok(job) => next = Some(job),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

fn restore_session(
    session: &mut Option<crate::windows::usbprint::Session>,
) -> Result<bool, String> {
    if session.is_none() {
        *session = crate::with_usb_deadline(13, media::resume)?;
    }
    Ok(session.is_some())
}

fn report_reconnect(error: &str) {
    crate::desktop::notice(format_args!(
        "desktop-link retry {}",
        error.replace(['\n', '\r'], " ")
    ));
}
#[cfg(test)]
#[path = "../../tests/unit/service.rs"]
mod tests;
