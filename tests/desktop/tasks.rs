use super::*;

#[test]
#[ignore = "needs internet access"]
fn the_release_check_reaches_github() {
    // The current build is never newer than itself, so any answer but an
    // error is a working check.
    check_for_update().unwrap();
}

#[test]
fn update_checks_offer_only_a_newer_stable_version() {
    assert_eq!(newer_release("v0.10.0", "0.9.9").as_deref(), Some("0.10.0"));
    assert_eq!(newer_release("2.0.0", "1.20.99").as_deref(), Some("2.0.0"));
    for tag in [
        "",
        "v1.2.3",
        "v1.1.3",
        "v2.0.0-beta.1",
        "version 2",
        "v2.0.0.1",
    ] {
        assert_eq!(newer_release(tag, "1.2.3"), None, "{tag}");
    }
}

#[cfg(windows)]
#[test]
fn elevated_shortcut_arguments_keep_spaces_unicode_and_a_trailing_separator() {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::Path};
    use windows_sys::Win32::{Foundation::LocalFree, UI::Shell::CommandLineToArgvW};

    let folder = Path::new(r"C:\Användare\Start Menu\");
    let command: Vec<u16> = OsStr::new("RustyKanali.exe ")
        .encode_wide()
        .chain(shortcut_parameters(folder).encode_wide())
        .chain([0])
        .collect();
    let mut count = 0;
    let argv = unsafe { CommandLineToArgvW(command.as_ptr(), &mut count) };
    assert!(!argv.is_null());
    let args: Vec<OsString> = unsafe {
        let args = std::slice::from_raw_parts(argv, count as usize)
            .iter()
            .map(|&arg| OsString::from_wide(::windows::core::PCWSTR(arg).as_wide()))
            .collect();
        LocalFree(argv.cast());
        args
    };
    assert_eq!(
        args,
        [
            OsStr::new("RustyKanali.exe"),
            OsStr::new("create-shortcut"),
            folder.as_os_str()
        ]
    );
}
