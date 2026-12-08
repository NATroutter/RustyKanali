#[cfg(windows)]
use std::fs;
#[cfg(windows)]
use std::process::Command;

#[cfg(windows)]
use super::download;
use super::folder_is_empty;
#[cfg(windows)]
use crate::download::DownloadProgress;

#[test]
fn a_missing_folder_counts_as_empty() {
    let folder =
        std::env::temp_dir().join(format!("rustykanali-ffmpeg-missing-{}", std::process::id()));
    assert!(folder_is_empty(&folder));
}

#[cfg(windows)]
#[test]
fn download_refuses_a_folder_that_is_not_empty() {
    let folder = std::env::temp_dir().join(format!(
        "rustykanali-ffmpeg-occupied-{}",
        std::process::id()
    ));
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("other.txt"), b"x").unwrap();
    let error = download(&folder, |_| {}).unwrap_err();
    assert_eq!(error.message(), "Choose an empty install folder.");
    fs::remove_dir_all(folder).unwrap();
}

#[cfg(windows)]
#[test]
#[ignore = "downloads about 100 MB"]
fn downloads_verifies_and_installs_ffmpeg() {
    let folder = std::env::temp_dir().join(format!(
        "rustykanali-ffmpeg-download-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&folder);
    let mut transfers = 0;
    let mut verified = false;
    let executable = download(&folder, |progress| match progress {
        DownloadProgress::Transfer { .. } => transfers += 1,
        DownloadProgress::Verifying => verified = true,
    })
    .unwrap();
    assert!(transfers > 1);
    assert!(verified);
    assert_eq!(executable, folder.join("ffmpeg.exe"));
    let entries: Vec<_> = fs::read_dir(&folder).unwrap().collect();
    assert_eq!(entries.len(), 1, "only ffmpeg.exe stays in the folder");
    let output = Command::new(&executable).arg("-version").output().unwrap();
    assert!(output.status.success());
    fs::remove_dir_all(folder).unwrap();
}
