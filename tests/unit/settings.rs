use std::fs;
use std::path::PathBuf;

use super::{
    FFMPEG, SETTINGS_FILE, Settings, backup_bytes_at, load, parse_backup, restore_at, update,
};

fn scratch_folder(name: &str) -> PathBuf {
    let folder = std::env::temp_dir().join(format!(
        "rustykanali-settings-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&folder);
    folder
}

#[test]
fn a_missing_folder_gives_the_defaults() {
    let folder = scratch_folder("missing");
    let settings = load(&folder).unwrap();
    assert_eq!(settings, Settings::default());
    assert!(settings.automatic_ffmpeg);
    assert!(settings.update_checks);
    assert!(!settings.service_playback);
}

#[test]
fn changes_are_saved_and_kept() {
    let folder = scratch_folder("round-trip");
    update(&folder, |settings| {
        settings.ignored_release = Some("1.2.3".into())
    })
    .unwrap();
    update(&folder, |settings| settings.service_playback = true).unwrap();
    let settings = load(&folder).unwrap();
    assert_eq!(settings.ignored_release.as_deref(), Some("1.2.3"));
    assert!(settings.service_playback);
    fs::remove_dir_all(folder).unwrap();
}

#[test]
fn values_from_one_file_per_setting_are_migrated_and_removed() {
    let folder = scratch_folder("legacy");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("ffmpeg-path"), r"C:\Tools\ffmpeg.exe").unwrap();
    fs::write(folder.join("update-checks"), "off").unwrap();
    fs::write(folder.join("service-playback"), "on").unwrap();
    fs::write(folder.join("preferred-display"), "display-key").unwrap();

    let settings = load(&folder).unwrap();
    // A configured path without a mode meant manual FFmpeg selection.
    assert!(!settings.automatic_ffmpeg);
    assert_eq!(
        settings.ffmpeg_path,
        Some(PathBuf::from(r"C:\Tools\ffmpeg.exe"))
    );
    assert!(!settings.update_checks);
    assert!(settings.service_playback);
    assert_eq!(settings.preferred_display.as_deref(), Some("display-key"));

    update(&folder, |settings| {
        settings.ignored_release = Some("2.0.0".into())
    })
    .unwrap();
    for name in [
        "ffmpeg-path",
        "update-checks",
        "service-playback",
        "preferred-display",
    ] {
        assert!(!folder.join(name).exists(), "{name} was not removed");
    }
    let migrated = load(&folder).unwrap();
    assert!(migrated.service_playback);
    assert_eq!(migrated.ignored_release.as_deref(), Some("2.0.0"));
    fs::remove_dir_all(folder).unwrap();
}

#[test]
fn tidying_migrates_old_settings_and_removes_unused_files() {
    let folder = scratch_folder("tidy");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("update-checks"), "off").unwrap();
    fs::write(folder.join("keepalive"), "on").unwrap();
    super::tidy_at(&folder);
    assert!(folder.join(SETTINGS_FILE).is_file());
    assert!(!folder.join("update-checks").exists());
    assert!(!folder.join("keepalive").exists());
    assert!(!load(&folder).unwrap().update_checks);
    // A second run changes nothing.
    super::tidy_at(&folder);
    assert!(!load(&folder).unwrap().update_checks);
    fs::remove_dir_all(folder).unwrap();
}

#[test]
fn a_damaged_file_falls_back_to_the_defaults_and_is_replaced() {
    let folder = scratch_folder("damaged");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join(SETTINGS_FILE), b"{ not json").unwrap();
    assert_eq!(load(&folder).unwrap(), Settings::default());
    update(&folder, |settings| settings.update_checks = false).unwrap();
    assert!(!load(&folder).unwrap().update_checks);
    fs::remove_dir_all(folder).unwrap();
}

#[test]
fn unknown_and_missing_fields_are_tolerated() {
    let folder = scratch_folder("fields");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join(SETTINGS_FILE),
        br#"{ "service-playback": true, "added-later": 5 }"#,
    )
    .unwrap();
    let settings = load(&folder).unwrap();
    assert!(settings.service_playback);
    assert!(settings.update_checks);
    fs::remove_dir_all(folder).unwrap();
}

#[test]
fn system_info_defaults_disabled() {
    let folder = scratch_folder("system-info");
    let settings = load(&folder).unwrap();
    assert!(!settings.system_info.enabled);
    assert_eq!(settings.system_info.interval_seconds, 2);
    assert!(settings.system_info.layouts.is_empty());
}

#[test]
fn overlay_file_round_trips() {
    use crate::overlay::model::Layout;
    use crate::overlay::model::tests::sensor;
    use crate::service::ipc::OverlayConfig;
    let folder = scratch_folder("overlay");
    assert_eq!(super::overlay_at(&folder).unwrap(), None);
    let config = OverlayConfig {
        enabled: true,
        interval_seconds: 5,
        sensor_source: crate::sensors::DEFAULT_SOURCE.into(),
        layout: Layout {
            texts: vec![sensor(1, "cpu.load")],
            shapes: Vec::new(),
        },
        web_sources: Vec::new(),
    };
    super::set_overlay_at(&folder, &config).unwrap();
    assert_eq!(super::overlay_at(&folder).unwrap(), Some(config));
    // A damaged file counts as no overlay.
    fs::write(folder.join(super::OVERLAY_FILE), b"{ broken").unwrap();
    assert_eq!(super::overlay_at(&folder).unwrap(), None);
    fs::remove_dir_all(folder).unwrap();
}

#[test]
fn old_settings_file_without_system_info_still_loads() {
    let folder = scratch_folder("no-system-info");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join(SETTINGS_FILE), br#"{ "update-checks": false }"#).unwrap();
    let settings = load(&folder).unwrap();
    assert!(!settings.update_checks);
    assert!(!settings.system_info.enabled);
    update(&folder, |settings| settings.system_info.enabled = true).unwrap();
    let settings = load(&folder).unwrap();
    assert!(settings.system_info.enabled);
    assert!(!settings.update_checks);
    fs::remove_dir_all(folder).unwrap();
}

#[test]
fn a_restore_keeps_this_pcs_display_and_service_choice() {
    let folder = scratch_folder("restore-keep");
    update(&folder, |settings| {
        settings.preferred_display = Some("here".into());
        settings.service_playback = true;
    })
    .unwrap();
    let backup = br#"{"preferred-display":"there","service-playback":false,"update-checks":false}"#;
    restore_at(&folder, parse_backup(backup).unwrap()).unwrap();
    let settings = load(&folder).unwrap();
    assert_eq!(settings.preferred_display.as_deref(), Some("here"));
    assert!(settings.service_playback);
    assert!(!settings.update_checks, "other values come from the backup");
    fs::remove_dir_all(folder).unwrap();
}

#[test]
fn a_missing_ffmpeg_in_the_backup_keeps_this_pcs_ffmpeg() {
    let folder = scratch_folder("restore-ffmpeg-missing");
    let missing = folder.join("nowhere").join(FFMPEG);
    let backup = serde_json::json!({
        "automatic-ffmpeg": false,
        "ffmpeg-path": missing,
    });
    let bytes = serde_json::to_vec(&backup).unwrap();
    restore_at(&folder, parse_backup(&bytes).unwrap()).unwrap();
    let settings = load(&folder).unwrap();
    assert!(settings.automatic_ffmpeg);
    assert_eq!(settings.ffmpeg_path, None);
    fs::remove_dir_all(folder).unwrap();
}

#[test]
fn an_existing_ffmpeg_in_the_backup_is_used() {
    let folder = scratch_folder("restore-ffmpeg-found");
    let executable = folder.join("bin").join(FFMPEG);
    fs::create_dir_all(executable.parent().unwrap()).unwrap();
    fs::write(&executable, b"").unwrap();
    let backup = serde_json::json!({
        "automatic-ffmpeg": false,
        "ffmpeg-path": executable,
    });
    let bytes = serde_json::to_vec(&backup).unwrap();
    restore_at(&folder, parse_backup(&bytes).unwrap()).unwrap();
    let settings = load(&folder).unwrap();
    assert!(!settings.automatic_ffmpeg);
    assert_eq!(settings.ffmpeg_path, Some(executable));
    fs::remove_dir_all(folder).unwrap();
}

#[test]
fn a_working_manual_ffmpeg_here_is_kept_over_an_automatic_backup() {
    let folder = scratch_folder("restore-ffmpeg-local");
    let executable = folder.join("bin").join(FFMPEG);
    fs::create_dir_all(executable.parent().unwrap()).unwrap();
    fs::write(&executable, b"").unwrap();
    update(&folder, |settings| {
        settings.automatic_ffmpeg = false;
        settings.ffmpeg_path = Some(executable.clone());
    })
    .unwrap();
    restore_at(
        &folder,
        parse_backup(br#"{"automatic-ffmpeg":true,"ffmpeg-path":null}"#).unwrap(),
    )
    .unwrap();
    let settings = load(&folder).unwrap();
    assert!(!settings.automatic_ffmpeg);
    assert_eq!(settings.ffmpeg_path, Some(executable));
    fs::remove_dir_all(folder).unwrap();
}

#[test]
fn a_restore_keeps_this_pcs_baked_shapes() {
    let folder = scratch_folder("restore-baked");
    update(&folder, |settings| {
        settings
            .system_info
            .baked_hashes
            .insert("panorama".into(), 1);
    })
    .unwrap();
    let backup = br#"{"system-info":{"baked-hashes":{"panorama":2}}}"#;
    restore_at(&folder, parse_backup(backup).unwrap()).unwrap();
    let settings = load(&folder).unwrap();
    assert_eq!(
        settings.system_info.baked_hashes.get("panorama"),
        Some(&1),
        "the record describes this PC's display"
    );
    fs::remove_dir_all(folder).unwrap();
}

#[test]
fn damaged_backup_settings_are_refused() {
    assert!(parse_backup(b"{not json").is_err());
}

#[test]
fn backup_bytes_of_a_fresh_folder_are_the_defaults() {
    let folder = scratch_folder("backup-fresh");
    let bytes = backup_bytes_at(&folder).unwrap();
    let parsed: Settings = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(parsed, Settings::default());
}

#[test]
fn concurrent_changes_are_not_lost() {
    let folder = scratch_folder("concurrent");
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for _ in 0..20 {
                update(&folder, |settings| settings.service_playback = true).unwrap();
            }
        });
        scope.spawn(|| {
            for index in 0..20 {
                update(&folder, |settings| {
                    settings.ignored_release = Some(format!("1.0.{index}"))
                })
                .unwrap();
            }
        });
    });
    let settings = load(&folder).unwrap();
    assert!(settings.service_playback);
    assert_eq!(settings.ignored_release.as_deref(), Some("1.0.19"));
    fs::remove_dir_all(folder).unwrap();
}
