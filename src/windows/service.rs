use std::ffi::c_void;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, RawHandle};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::time::{Duration, Instant};

use super::usbprint::{self, Session};
use crate::playback::media::{self, Layout, Prepared};
use windows_sys::Win32::Foundation::ERROR_SERVICE_ALREADY_RUNNING;
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ,
    RegCloseKey, RegCreateKeyExW, RegGetValueW, RegOpenKeyExW, RegSetValueExW,
};
use windows_sys::Win32::System::Services::{
    ChangeServiceConfig2W, ChangeServiceConfigW, QUERY_SERVICE_CONFIGW, QueryServiceConfig2W,
    QueryServiceConfigW, QueryServiceStatusEx, SC_ACTION, SC_ACTION_RESTART,
    SC_STATUS_PROCESS_INFO, SERVICE_AUTO_START, SERVICE_CHANGE_CONFIG,
    SERVICE_CONFIG_FAILURE_ACTIONS, SERVICE_CONFIG_FAILURE_ACTIONS_FLAG, SERVICE_DEMAND_START,
    SERVICE_FAILURE_ACTIONS_FLAG, SERVICE_FAILURE_ACTIONSW, SERVICE_NO_CHANGE,
    SERVICE_QUERY_CONFIG, SERVICE_START, SERVICE_STATUS_PROCESS, SERVICE_STOP,
};

#[path = "service_update.rs"]
pub mod update;

const SERVICE: &str = "RustyKanali";
const PIPE: &str = r"\\.\pipe\RustyKanali.Playback.v1";
const ACCESS: u32 = 0x0010_0083; // Synchronize, read/write data and read attributes
const TICK: Duration = Duration::from_millis(25);
const SERVICE_SETTINGS: &str = r"SYSTEM\CurrentControlSet\Services\RustyKanali\Parameters";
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

pub(crate) fn report_watchdog_shutdown() {
    if stopping() && !STATUS.load(Ordering::Acquire).is_null() {
        // A blocked driver must not turn a requested stop into a crash recovery.
        report(1, 0, 0);
    }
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

struct RegistryKey(HKEY);

impl Drop for RegistryKey {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

fn registry_status(code: u32) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}

fn ensure_service_settings() -> io::Result<()> {
    let mut descriptor = null_mut();
    // Interactive users can read the preferred display, and LocalService can update it.
    let sddl = wide("D:P(A;;KA;;;SY)(A;;KA;;;BA)(A;;KRKW;;;LS)(A;;KR;;;IU)");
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
    let security = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    let mut key = null_mut();
    let result = registry_status(unsafe {
        RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            wide(SERVICE_SETTINGS).as_ptr(),
            0,
            null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            &security,
            &mut key,
            null_mut(),
        )
    });
    unsafe { LocalFree(descriptor) };
    result?;
    drop(RegistryKey(key));
    Ok(())
}

pub fn preferred_display() -> io::Result<Option<String>> {
    let mut value = [0_u16; usbprint::MAX_DISPLAY_KEY + 1];
    let mut bytes = size_of_val(&value) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            wide(SERVICE_SETTINGS).as_ptr(),
            wide("PreferredDisplay").as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            value.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if matches!(status, 2 | 3) {
        return Ok(None);
    }
    registry_status(status)?;
    let length = value
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(value.len());
    let key = String::from_utf16(&value[..length]).map_err(io::Error::other)?;
    if !usbprint::valid_display_key(&key) {
        return Err(io::Error::other("Invalid service display preference."));
    }
    Ok(Some(key))
}

pub fn save_preferred_display(key: &str) -> io::Result<()> {
    if !usbprint::valid_display_key(key) {
        return Err(io::Error::other("Invalid service display preference."));
    }
    let mut handle = null_mut();
    registry_status(unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            wide(SERVICE_SETTINGS).as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut handle,
        )
    })?;
    let handle = RegistryKey(handle);
    let key = wide(key);
    registry_status(unsafe {
        RegSetValueExW(
            handle.0,
            wide("PreferredDisplay").as_ptr(),
            0,
            REG_SZ,
            key.as_ptr().cast(),
            (key.len() * 2) as u32,
        )
    })
}

pub fn set_stopped_preference(key: &str) -> Result<(), String> {
    let _lock = lock_service_files(false)?;
    match service_state()? {
        Some((4, pid)) if pid != 0 => select_display(pid, key),
        Some((1, _)) => ensure_service_settings()
            .and_then(|()| save_preferred_display(key))
            .map_err(|error| error.to_string()),
        _ => Err("The Windows service is unavailable or changing state.".into()),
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
    Ok(service_status()?.map(|status| (status.dwCurrentState, status.dwProcessId)))
}

fn service_status() -> Result<Option<SERVICE_STATUS_PROCESS>, String> {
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
    let mut status = SERVICE_STATUS_PROCESS::default();
    let mut needed = 0;
    if unsafe {
        QueryServiceStatusEx(
            service.0,
            SC_STATUS_PROCESS_INFO,
            (&mut status as *mut SERVICE_STATUS_PROCESS).cast(),
            size_of::<SERVICE_STATUS_PROCESS>() as u32,
            &mut needed,
        )
    } == 0
    {
        return Err(io::Error::last_os_error().to_string());
    }
    Ok(Some(status))
}

fn last_error() -> String {
    io::Error::last_os_error().to_string()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ServiceChange {
    Install,
    Uninstall,
    Start,
    Stop,
    Startup(bool),
}

impl ServiceChange {
    pub fn command(self) -> &'static str {
        match self {
            Self::Install => "install-service",
            Self::Uninstall => "uninstall-service",
            Self::Start => "start-service",
            Self::Stop => "stop-service",
            Self::Startup(true) => "service-startup-on",
            Self::Startup(false) => "service-startup-off",
        }
    }

    pub fn parse(command: &std::ffi::OsStr) -> Option<Self> {
        [
            Self::Install,
            Self::Uninstall,
            Self::Start,
            Self::Stop,
            Self::Startup(true),
            Self::Startup(false),
        ]
        .into_iter()
        .find(|action| command == action.command())
    }

    pub fn success(self) -> &'static str {
        match self {
            Self::Install => "Windows service installed.",
            Self::Uninstall => "Windows service uninstalled.",
            Self::Start => "Windows service started.",
            Self::Stop => "Windows service stopped.",
            Self::Startup(true) => "The service will start with Windows.",
            Self::Startup(false) => "The service is set to manual startup.",
        }
    }
}

pub fn manage(change: ServiceChange, preferred: Option<&str>) -> Result<(), String> {
    let lock = lock_service_files(change == ServiceChange::Install)?;
    let result = match change {
        ServiceChange::Install => install_service(preferred),
        ServiceChange::Uninstall => uninstall_service(),
        ServiceChange::Start => start_installed_service(preferred),
        ServiceChange::Stop => stop_service(&open_installed(SERVICE_STOP)?),
        ServiceChange::Startup(enabled) => set_automatic_startup(enabled),
    };
    drop(lock);
    if change == ServiceChange::Uninstall && result.is_ok() {
        let destination = installed_executable()?;
        let _ = std::fs::remove_dir(destination.parent().expect("installed service directory"));
    }
    result
}

fn lock_service_files(create: bool) -> Result<Option<update::UpdateLock>, String> {
    let destination = installed_executable()?;
    let directory = destination.parent().expect("installed service directory");
    if create {
        std::fs::create_dir_all(directory).map_err(|error| error.to_string())?;
    } else if !directory.try_exists().map_err(|error| error.to_string())? {
        return Ok(None);
    }
    update::UpdateLock::acquire(directory)
        .map(Some)
        .map_err(|error| error.to_string())
}

fn open_installed(access: u32) -> Result<ScHandle, String> {
    let manager = ScHandle(unsafe { OpenSCManagerW(null(), null(), 1) });
    if manager.0.is_null() {
        return Err(last_error());
    }
    let service = unsafe { OpenServiceW(manager.0, wide(SERVICE).as_ptr(), access) };
    if service.is_null() {
        return Err(last_error());
    }
    Ok(ScHandle(service))
}

pub fn automatic_startup() -> Result<bool, String> {
    with_service_config(|config| Ok(config.dwStartType == SERVICE_AUTO_START))
}

fn with_service_config<T>(
    read: impl FnOnce(&QUERY_SERVICE_CONFIGW) -> Result<T, String>,
) -> Result<T, String> {
    let service = open_installed(SERVICE_QUERY_CONFIG)?;
    let mut needed = 0;
    unsafe { QueryServiceConfigW(service.0, null_mut(), 0, &mut needed) };
    if needed < size_of::<QUERY_SERVICE_CONFIGW>() as u32 || needed > 8192 {
        return Err(last_error());
    }
    let mut buffer = vec![0_usize; (needed as usize).div_ceil(size_of::<usize>())];
    let config = buffer.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>();
    if unsafe { QueryServiceConfigW(service.0, config, needed, &mut needed) } == 0 {
        return Err(last_error());
    }
    read(unsafe { &*config })
}

fn set_automatic_startup(enabled: bool) -> Result<(), String> {
    let service = open_installed(SERVICE_CHANGE_CONFIG)?;
    let start = if enabled {
        SERVICE_AUTO_START
    } else {
        SERVICE_DEMAND_START
    };
    if unsafe {
        ChangeServiceConfigW(
            service.0,
            SERVICE_NO_CHANGE,
            start,
            SERVICE_NO_CHANGE,
            null(),
            null(),
            null_mut(),
            null(),
            null(),
            null(),
            null(),
        )
    } == 0
    {
        return Err(last_error());
    }
    Ok(())
}

fn ensure_service_recovery() -> Result<(), String> {
    let service = open_installed(SERVICE_QUERY_CONFIG | SERVICE_CHANGE_CONFIG | SERVICE_START)?;
    let mut needed = 0;
    unsafe {
        QueryServiceConfig2W(
            service.0,
            SERVICE_CONFIG_FAILURE_ACTIONS,
            null_mut(),
            0,
            &mut needed,
        )
    };
    if needed < size_of::<SERVICE_FAILURE_ACTIONSW>() as u32 || needed > 8192 {
        return Err(last_error());
    }
    let mut buffer = vec![0_usize; (needed as usize).div_ceil(size_of::<usize>())];
    let config = buffer.as_mut_ptr().cast::<SERVICE_FAILURE_ACTIONSW>();
    if unsafe {
        QueryServiceConfig2W(
            service.0,
            SERVICE_CONFIG_FAILURE_ACTIONS,
            config.cast(),
            needed,
            &mut needed,
        )
    } == 0
    {
        return Err(last_error());
    }
    if unsafe { (*config).cActions } != 0 {
        return Ok(());
    }

    let flags = SERVICE_FAILURE_ACTIONS_FLAG {
        fFailureActionsOnNonCrashFailures: 1,
    };
    let mut actions = [5_000, 15_000, 60_000].map(|delay| SC_ACTION {
        Type: SC_ACTION_RESTART,
        Delay: delay,
    });
    let recovery = SERVICE_FAILURE_ACTIONSW {
        dwResetPeriod: 3600,
        lpRebootMsg: null_mut(),
        lpCommand: null_mut(),
        cActions: actions.len() as u32,
        lpsaActions: actions.as_mut_ptr(),
    };
    if unsafe {
        ChangeServiceConfig2W(
            service.0,
            SERVICE_CONFIG_FAILURE_ACTIONS_FLAG,
            (&flags as *const SERVICE_FAILURE_ACTIONS_FLAG).cast(),
        )
    } == 0
        || unsafe {
            ChangeServiceConfig2W(
                service.0,
                SERVICE_CONFIG_FAILURE_ACTIONS,
                (&recovery as *const SERVICE_FAILURE_ACTIONSW).cast(),
            )
        } == 0
    {
        return Err(format!(
            "Could not configure Windows service recovery. {}",
            last_error()
        ));
    }
    Ok(())
}

fn installed_executable() -> Result<std::path::PathBuf, String> {
    Ok(crate::settings::program_files()
        .map_err(|error| error.to_string())?
        .join("RustyKanali")
        .join("RustyKanali.exe"))
}

fn install_service(preferred: Option<&str>) -> Result<(), String> {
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
    ensure_service_settings().map_err(|error| error.to_string())?;
    ensure_service_recovery()?;
    if let Some(key) = preferred {
        save_preferred_display(key).map_err(|error| error.to_string())?;
    }
    let pid = start_service(&handle, true)?;
    usbprint::PlaybackStop::handoff()?;
    request(pid, 7, 0, false, &[]).map(drop)
}

fn start_installed_service(preferred: Option<&str>) -> Result<(), String> {
    let handle = open_installed(SERVICE_START)?;
    ensure_service_settings().map_err(|error| error.to_string())?;
    ensure_service_recovery()?;
    if let Some(key) = preferred {
        save_preferred_display(key).map_err(|error| error.to_string())?;
    }
    start_service(&handle, false)?;
    usbprint::PlaybackStop::handoff()
}

fn start_service(handle: &ScHandle, restore: bool) -> Result<u32, String> {
    let name = wide(SERVICE);
    let mode = wide(if restore { "restore" } else { "start" });
    let args = [name.as_ptr(), mode.as_ptr()];
    if unsafe { StartServiceW(handle.0, args.len() as u32, args.as_ptr()) } == 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_SERVICE_ALREADY_RUNNING as i32) {
            return Err(format!("The service could not start. {error}"));
        }
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match service_state()? {
            Some((4, pid)) if pid != 0 => return Ok(pid),
            Some((2, _)) if Instant::now() < deadline => std::thread::sleep(TICK),
            _ => {
                return Err("The service did not reach the running state.".into());
            }
        }
    }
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
    stop_service(&handle)?;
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
    Ok(())
}

fn stop_service(handle: &ScHandle) -> Result<(), String> {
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
            return Err("The service is still stopping. Try again after playback finishes.".into());
        }
        std::thread::sleep(TICK);
    }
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
    require_identity_check(pid)?;
    let (kind, bytes) = prepared.wire();
    request(pid, 1, kind, keep, bytes).map(drop)
}

pub fn apply_layout(pid: u32, layout: &Layout<Prepared>) -> Result<(), String> {
    require_identity_check(pid)?;
    let mut pipe = connect(PIPE, pid)?;
    let count = layout.items().count() as u8;
    pipe.write_all(&header(3, count, true, layout.wire_len()))
        .and_then(|_| layout.write_wire(&mut pipe))
        .map_err(|error| error.to_string())?;
    read_reply(pipe).map(drop)
}

pub fn display_control(pid: u32, level: Option<u8>) -> Result<String, String> {
    require_identity_check(pid)?;
    let (command, kind) = level.map_or((5, 0), |level| (6, level));
    request(pid, command, kind, false, &[])
}

pub fn display_list(pid: u32) -> Result<String, String> {
    display_selection_request(pid, 10, &[])
}

pub fn select_display(pid: u32, key: &str) -> Result<(), String> {
    display_selection_request(pid, 11, key.as_bytes()).map(drop)
}

fn display_selection_request(pid: u32, command: u8, data: &[u8]) -> Result<String, String> {
    request(pid, command, 0, false, data).map_err(|error| {
        if error == "Unsupported playback service request." {
            "Display selection requires the current RustyKanali service. Relaunch RustyKanali and approve the Windows service update.".into()
        } else {
            error
        }
    })
}

pub(crate) fn read_display_key(mut input: impl Read, size: usize) -> Result<String, String> {
    if !(1..=usbprint::MAX_DISPLAY_KEY).contains(&size) {
        return Err("Invalid display selection.".into());
    }
    let mut bytes = vec![0; size];
    input
        .read_exact(&mut bytes)
        .map_err(|error| error.to_string())?;
    let key = String::from_utf8(bytes).map_err(|_| "Invalid display selection.")?;
    if !usbprint::valid_display_key(&key) {
        return Err("Invalid display selection.".into());
    }
    Ok(key)
}

fn require_identity_check(pid: u32) -> Result<(), String> {
    request(pid, 9, 0, false, &[]).map(drop).map_err(|error| {
        if error == "Unsupported playback service request." {
            "USB identity verification requires the current RustyKanali service. Relaunch RustyKanali and approve the Windows service update.".into()
        } else {
            error
        }
    })
}

pub fn stop_playback() -> Result<(), String> {
    match installed_pid()? {
        Some(pid) => request(pid, 2, 0, false, &[]).map(drop),
        None => crate::windows::usbprint::PlaybackStop::request_stop(),
    }
}

pub(super) fn server(name: &str) -> io::Result<File> {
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
    ListDisplays,
    SelectDisplay(String),
    Restore,
    Stop,
}

fn serve(restore_on_install: bool) -> io::Result<()> {
    let mut pipe = server(PIPE)?;
    let (send, receive) = mpsc::sync_channel(1);
    let (finished, completed) = mpsc::sync_channel(1);
    let worker = std::thread::spawn(move || {
        playback(receive, true, restore_on_install, stopping);
        let _ = finished.send(());
    });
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
    drop(send);
    let mut progress = 1;
    while !worker.is_finished() {
        report(3, 0, progress);
        progress += 1;
        if completed.recv_timeout(Duration::from_secs(1)) != Err(mpsc::RecvTimeoutError::Timeout) {
            break;
        }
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
        [4 | 8 | 9, 0, 0] if size == 0 => return Some(Ok(String::new())),
        [12, 0, 0] if size == 0 => return Some(Ok(update::BUILD_ID.into())),
        [5, 0, 0] if size == 0 => Action::Display(None),
        [6, level @ 0..=100, 0] if size == 0 => Action::Display(Some(level)),
        [7, 0, 0] if size == 0 => Action::Restore,
        [10, 0, 0] if size == 0 => Action::ListDisplays,
        [11, 0, 0] => match read_display_key(PipeReader { pipe, deadline }, size) {
            Ok(key) => Action::SelectDisplay(key),
            Err(error) => return Some(Err(error)),
        },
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
    let mut selected =
        crate::settings::preferred_display(service_mode).map_err(|error| error.to_string());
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
                            let mut display = Session::open_selected(selected_key(&selected)?)?;
                            media::apply_to(&mut display, &layout)?;
                            session = Some(display);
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
                    let result = crate::with_usb_deadline(25, || {
                        let mut temporary;
                        let display = match session.as_mut() {
                            Some(session) => session,
                            None => {
                                temporary = Session::open_selected(selected_key(&selected)?)?;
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
                Action::ListDisplays => {
                    let preferred = selected_key(&selected).ok().flatten().map(str::to_owned);
                    if let Some(active) = &session {
                        let key = active.key.clone();
                        // Keep the current display's keepalive running during other probes.
                        std::thread::spawn(move || {
                            let result = crate::with_usb_deadline(12, || {
                                usbprint::list_verified(Some(&key), preferred.as_deref())
                            });
                            let _ = reply.send(result);
                        });
                    } else {
                        let result = crate::with_usb_deadline(12, || {
                            usbprint::list_verified(None, preferred.as_deref())
                        });
                        let _ = reply.send(result);
                    }
                }
                Action::SelectDisplay(key) => {
                    let same = session.as_ref().is_some_and(|display| display.key == key);
                    let result = (|| {
                        if !same {
                            crate::with_usb_deadline(12, || Session::open_selected(Some(&key)))?;
                        }
                        crate::settings::set_preferred_display(service_mode, &key)
                            .map_err(|error| error.to_string())?;
                        selected = Ok(Some(key));
                        if !same {
                            session = None;
                            resume = true;
                            reconnecting = false;
                        }
                        Ok(String::new())
                    })();
                    let _ = reply.send(result);
                }
                Action::Restore => {
                    resume = true;
                    let result = (|| {
                        save_resume(true)?;
                        if session.is_none() && crate::windows::count_display_interfaces()? == 0 {
                            // Keep the restore pending until a candidate display connects.
                            return Ok(());
                        }
                        resume = restore_session(&mut session, selected_key(&selected)?)?;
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
            && crate::windows::count_display_interfaces().is_ok_and(|count| count > 0)
        {
            match selected_key(&selected).and_then(|key| restore_session(&mut session, key)) {
                Ok(restored) => {
                    resume = restored;
                    if restored {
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

fn selected_key(selected: &Result<Option<String>, String>) -> Result<Option<&str>, String> {
    selected
        .as_ref()
        .map(Option::as_deref)
        .map_err(Clone::clone)
}

fn restore_session(session: &mut Option<Session>, selected: Option<&str>) -> Result<bool, String> {
    if session.is_none() {
        *session = crate::with_usb_deadline(25, || media::resume(selected))?;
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
