use super::*;

#[test]
fn service_build_versions_are_checked_before_build_time() {
    let active = Build::parse("RustyKanali 0.1.0 100").unwrap();
    assert!(active > Build::parse("RustyKanali 0.1.0 99").unwrap());
    assert!(active > Build::parse("RustyKanali 0.1.0-rc.1 300").unwrap());
    assert!(active < Build::parse("RustyKanali 0.2.0 50").unwrap());
    assert!(active > Build::parse("RustyKanali 0.0.99 150").unwrap());
    assert_eq!(
        Build::parse(BUILD_ID),
        read_build(&std::env::current_exe().unwrap()).unwrap()
    );
    assert!(Build::parse("AnotherApp 0.1.0 99").is_none());
}

#[test]
fn updater_recovers_failed_automatic_services_and_honors_manual_stops() {
    use windows_sys::Win32::Foundation::ERROR_PROCESS_ABORTED;
    use windows_sys::Win32::System::Services::SERVICE_DEMAND_START;

    let mut status = SERVICE_STATUS_PROCESS {
        dwCurrentState: SERVICE_STOPPED,
        ..Default::default()
    };
    assert!(!should_start_after_update(&status, SERVICE_AUTO_START));
    status.dwWin32ExitCode = ERROR_PROCESS_ABORTED;
    assert!(should_start_after_update(&status, SERVICE_AUTO_START));
    assert!(!should_start_after_update(&status, SERVICE_DEMAND_START));
    assert!(!should_start_after_update(&status, SERVICE_DISABLED));
    status.dwCurrentState = SERVICE_RUNNING;
    status.dwWin32ExitCode = 0;
    assert!(should_start_after_update(&status, SERVICE_DEMAND_START));
}

#[test]
fn upgrade_replacement_can_restore_the_exact_previous_file() {
    let tag = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let directory = std::env::temp_dir().join(format!("RustyKanali update {tag}"));
    fs::create_dir(&directory).unwrap();
    let source = std::env::current_exe().unwrap();
    let installed = directory.join("installed.exe");
    fs::write(&installed, b"old build").unwrap();

    let files = Replacement::stage(&source, &installed).unwrap();
    assert_eq!(fs::read(&installed).unwrap(), b"old build");
    files.publish(&installed).unwrap();
    assert_eq!(read_build(&installed).unwrap(), Build::parse(BUILD_ID));
    assert_eq!(fs::read(&files.backup).unwrap(), b"old build");

    files.rollback(&installed).unwrap();
    assert_eq!(fs::read(&installed).unwrap(), b"old build");
    assert!(!files.backup.exists());
    assert!(!files.stage.exists());
    fs::remove_file(installed).unwrap();
    fs::remove_dir(directory).unwrap();
}
