use super::*;

fn scratch_folder(name: &str) -> PathBuf {
    let folder =
        std::env::temp_dir().join(format!("rustykanali-logging-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&folder);
    folder
}

#[test]
fn lines_append_and_rotate_once_the_limit_is_reached() {
    let folder = scratch_folder("rotate");
    let log = FileLog::new(folder.clone(), "service", 32);
    log.write_line("first line of sixteen\n").unwrap();
    log.write_line("second\n").unwrap();
    assert_eq!(
        fs::read_to_string(folder.join("service.log")).unwrap(),
        "first line of sixteen\nsecond\n"
    );

    log.write_line("third line spills over\n").unwrap();
    assert_eq!(
        fs::read_to_string(folder.join("service.1.log")).unwrap(),
        "first line of sixteen\nsecond\n"
    );
    assert_eq!(
        fs::read_to_string(folder.join("service.log")).unwrap(),
        "third line spills over\n"
    );
    fs::remove_dir_all(folder).unwrap();
}

#[test]
fn an_existing_oversized_file_rotates_before_the_next_line() {
    let folder = scratch_folder("existing");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("desktop.log"), "x".repeat(40)).unwrap();
    let log = FileLog::new(folder.clone(), "desktop", 32);
    log.write_line("fresh\n").unwrap();
    assert_eq!(
        fs::read_to_string(folder.join("desktop.log")).unwrap(),
        "fresh\n"
    );
    assert_eq!(fs::read(folder.join("desktop.1.log")).unwrap().len(), 40);
    fs::remove_dir_all(folder).unwrap();
}

#[test]
fn records_show_level_module_and_a_single_line_message() {
    let target = format!("{CRATE_TARGET}::windows::service");
    let line = format_line(
        "2026-12-07 21:00:00.000",
        &Record::builder()
            .level(Level::Warn)
            .target(&target)
            .args(format_args!("USB link lost.\r\nRetrying"))
            .build(),
    );
    assert_eq!(
        line,
        "2026-12-07 21:00:00.000 WARN  windows::service: USB link lost.  Retrying\n"
    );
}

#[test]
fn dependency_chatter_below_warning_is_filtered() {
    let log = FileLog::new(scratch_folder("filter"), "desktop", 32);
    let metadata = |target, level| Metadata::builder().target(target).level(level).build();
    assert!(!log.enabled(&metadata("winit::window", Level::Info)));
    assert!(log.enabled(&metadata("winit::window", Level::Warn)));
    assert!(log.enabled(&metadata(CRATE_TARGET, Level::Debug)));
}

#[test]
fn timestamps_use_a_fixed_width_format() {
    let stamp = timestamp();
    assert_eq!(stamp.len(), "2026-12-07 21:00:00.000".len());
    assert_eq!(&stamp[4..5], "-");
    assert_eq!(&stamp[10..11], " ");
}
