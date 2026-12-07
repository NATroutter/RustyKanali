use super::*;
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::time::{SystemTime, UNIX_EPOCH};

use windows::Win32::System::Com::STGM_READ;
use windows::Win32::UI::Shell::SLGP_RAWPATH;

#[test]
fn shortcut_targets_the_running_executable_and_keeps_existing_links() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let folder = std::env::temp_dir().join(format!("RustyKanali shortcut ää {stamp}"));
    fs::create_dir(&folder).unwrap();
    let first = create(&folder).unwrap();
    assert_eq!(first, folder.join("RustyKanali.lnk"));
    let original = fs::read(&first).unwrap();
    let second = create(&folder).unwrap();
    assert_eq!(second, folder.join("RustyKanali (2).lnk"));
    assert_eq!(fs::read(&first).unwrap(), original);

    let _apartment = ComApartment::initialize().unwrap();
    let link: IShellLinkW =
        unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }.unwrap();
    let persist = link.cast::<IPersistFile>().unwrap();
    unsafe { persist.Load(PCWSTR(wide(&second).as_ptr()), STGM_READ) }.unwrap();
    let mut target = [0; 1024];
    let mut working_directory = [0; 1024];
    unsafe {
        link.GetPath(&mut target, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)
            .unwrap();
        link.GetWorkingDirectory(&mut working_directory).unwrap();
    }
    let path = |value: &[u16]| {
        let end = value.iter().position(|&unit| unit == 0).unwrap();
        fs::canonicalize(PathBuf::from(OsString::from_wide(&value[..end]))).unwrap()
    };
    let exe = fs::canonicalize(std::env::current_exe().unwrap()).unwrap();
    assert_eq!(path(&target), exe);
    assert_eq!(path(&working_directory), exe.parent().unwrap());

    fs::remove_file(first).unwrap();
    fs::remove_file(second).unwrap();
    fs::remove_dir(folder).unwrap();
}
