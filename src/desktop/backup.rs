//! Backup files: the settings and the media library in one zip, to move
//! RustyKanali to another PC.
//!
//! The zip holds `manifest.json`, `settings.json` and the media records of
//! the cache under `media/`. Restore reads only those names, so no entry
//! can write outside the media cache.

use std::ffi::OsString;
use std::fmt::Display;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use super::cache;
use crate::settings;

/// The backup format this version writes and the newest it reads.
const FORMAT: u32 = 1;
const MANIFEST: &str = "manifest.json";
const SETTINGS: &str = "settings.json";
const MEDIA_FOLDER: &str = "media/";
const MAX_ENTRIES: usize = 512;
const MAX_MANIFEST: u64 = 1024 * 1024;
const MAX_SETTINGS: u64 = 16 * 1024 * 1024;
const NOT_A_BACKUP: &str = "This file is not a RustyKanali backup.";

/// What a backup holds, written first into it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Manifest {
    pub format: u32,
    pub app_version: String,
    /// When the backup was made, in RFC 3339.
    pub created: String,
    /// The media files, so a restore can set their times back. The Recent
    /// list is ordered by them.
    pub files: Vec<Entry>,
    /// The ids of the media the display played, as 32 lowercase hex. One
    /// for full screen, two for split. Empty when nothing from RustyKanali
    /// played, and in backups made before this field.
    #[serde(default)]
    pub playing: Vec<String>,
}

impl Manifest {
    /// The number of media records, without split markers.
    pub fn media(&self) -> usize {
        self.files
            .iter()
            .filter(|file| file.name.ends_with(".media"))
            .count()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Entry {
    /// The name inside the zip, such as `media/<id>.media`.
    pub name: String,
    pub modified_ms: u64,
}

/// What a restore did with the media of the backup.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Restored {
    pub added: usize,
    /// Already on this PC, so left as it was.
    pub existing: usize,
    /// Damaged records that were left out.
    pub skipped: usize,
    /// Records on this PC that the backup does not hold, deleted.
    pub removed: usize,
    /// The ids of the media the display played when the backup was made.
    pub playing: Vec<u128>,
}

/// The default name of a backup made on `today`.
pub fn file_name(today: chrono::NaiveDate) -> String {
    format!("RustyKanali backup {}.zip", today.format("%Y-%m-%d"))
}

/// `path` with `.zip` added when it has another extension or none. Save
/// dialogs do not always add it, and the restore dialog shows only zips.
pub fn with_zip_extension(mut path: PathBuf) -> PathBuf {
    let zip = path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("zip"));
    if !zip {
        // Added to the name, so "v1.2" keeps its ".2".
        let mut name = path.file_name().map(OsString::from).unwrap_or_default();
        name.push(".zip");
        path.set_file_name(name);
    }
    path
}

/// Backs up the settings and the media library of this user into `target`.
/// `playing` holds the ids of the media the display plays now.
pub fn create(target: &Path, playing: &[u128]) -> Result<Manifest, String> {
    let (data, cache) = folders()?;
    create_at(
        &data,
        &cache,
        target,
        chrono::Local::now().to_rfc3339(),
        playing,
    )
}

/// Restores a backup into the settings and the media library of this user.
pub fn restore(path: &Path) -> Result<Restored, String> {
    let (data, cache) = folders()?;
    restore_at(&data, &cache, path)
}

fn folders() -> Result<(PathBuf, PathBuf), String> {
    let missing = |error: io::Error| format!("Could not find the data folder. {error}");
    Ok((
        settings::data_directory().map_err(missing)?,
        settings::media_cache().map_err(missing)?,
    ))
}

/// The file name of a media cache entry that a backup holds, from its name
/// inside the zip. `None` for every other name.
fn media_name(name: &str) -> Option<&str> {
    let file = name.strip_prefix(MEDIA_FOLDER)?;
    let hex = |part: &str| {
        part.len() == 32
            && part
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    };
    let accepted = if let Some(id) = file.strip_suffix(".media") {
        hex(id)
    } else if let Some(pair) = file.strip_suffix(".split") {
        pair.split_once('-')
            .is_some_and(|(left, right)| hex(left) && hex(right))
    } else {
        false
    };
    accepted.then_some(file)
}

/// Writes the backup of `data` and `cache` to `target`. The zip is written
/// beside the target first, so a failure leaves no half written file.
pub fn create_at(
    data: &Path,
    cache: &Path,
    target: &Path,
    created: String,
    playing: &[u128],
) -> Result<Manifest, String> {
    let fail = |error: &dyn Display| format!("Could not create the backup. {error}");
    let settings = settings::backup_bytes_at(data).map_err(|error| fail(&error))?;
    let media = media_files(cache).map_err(|error| fail(&error))?;
    let manifest = Manifest {
        format: FORMAT,
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
        created,
        files: media
            .iter()
            .map(|(name, _, modified_ms)| Entry {
                name: format!("{MEDIA_FOLDER}{name}"),
                modified_ms: *modified_ms,
            })
            .collect(),
        playing: playing.iter().map(|id| format!("{id:032x}")).collect(),
    };
    let file_name = target
        .file_name()
        .map_or_else(|| "backup".into(), |name| name.to_string_lossy());
    let temporary = target.with_file_name(format!(".{file_name}.{}.tmp", std::process::id()));
    let result = write_zip(&temporary, &manifest, &settings, &media)
        .and_then(|()| fs::rename(&temporary, target))
        .map_err(|error| fail(&error));
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result.map(|()| manifest)
}

/// The media cache entries a backup holds: name, path and modified time in
/// milliseconds, sorted by name. A missing cache holds none.
fn media_files(cache: &Path) -> io::Result<Vec<(String, PathBuf, u64)>> {
    let entries = match fs::read_dir(cache) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let metadata = entry.metadata()?;
        if !metadata.is_file() || media_name(&format!("{MEDIA_FOLDER}{name}")).is_none() {
            continue;
        }
        let modified = metadata
            .modified()?
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let modified_ms = u64::try_from(modified.as_millis()).unwrap_or(u64::MAX);
        files.push((name, entry.path(), modified_ms));
    }
    files.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    Ok(files)
}

fn write_zip(
    path: &Path,
    manifest: &Manifest,
    settings: &[u8],
    media: &[(String, PathBuf, u64)],
) -> io::Result<()> {
    use std::io::Write;
    let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    // Media is compressed video already.
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let mut writer = ZipWriter::new(File::create_new(path)?);
    writer.start_file(MANIFEST, deflated)?;
    writer.write_all(&serde_json::to_vec_pretty(manifest)?)?;
    writer.start_file(SETTINGS, deflated)?;
    writer.write_all(settings)?;
    for (name, source, _) in media {
        writer.start_file(format!("{MEDIA_FOLDER}{name}"), stored)?;
        io::copy(&mut File::open(source)?, &mut writer)?;
    }
    writer.finish()?.sync_all()
}

/// Reads the manifest of the backup at `path`, to show before a restore.
pub fn inspect(path: &Path) -> Result<Manifest, String> {
    read_manifest(&mut open_archive(path)?)
}

fn open_archive(path: &Path) -> Result<ZipArchive<File>, String> {
    let file = File::open(path).map_err(|error| format!("Could not open the backup. {error}"))?;
    let archive = ZipArchive::new(file).map_err(|_| NOT_A_BACKUP.to_owned())?;
    if archive.len() > MAX_ENTRIES {
        return Err("The backup holds too many files.".into());
    }
    Ok(archive)
}

/// The entry `name` of at most `limit` bytes. `None` when there is none.
fn read_entry(
    archive: &mut ZipArchive<File>,
    name: &str,
    limit: u64,
) -> Result<Option<Vec<u8>>, String> {
    let entry = match archive.by_name(name) {
        Ok(entry) => entry,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(error) => return Err(format!("Could not read the backup. {error}")),
    };
    let mut bytes = Vec::new();
    entry
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Could not read the backup. {error}"))?;
    if bytes.len() as u64 > limit {
        return Err(format!("The {name} in the backup is too large."));
    }
    Ok(Some(bytes))
}

fn read_manifest(archive: &mut ZipArchive<File>) -> Result<Manifest, String> {
    /// Read first, so a newer manifest gets its own message.
    #[derive(Deserialize)]
    struct Version {
        format: u32,
    }
    let bytes = read_entry(archive, MANIFEST, MAX_MANIFEST)?.ok_or(NOT_A_BACKUP)?;
    let version: Version = serde_json::from_slice(&bytes).map_err(|_| NOT_A_BACKUP)?;
    if version.format > FORMAT {
        return Err(
            "This backup is from a newer RustyKanali. Update the app to restore it.".into(),
        );
    }
    serde_json::from_slice(&bytes)
        .map_err(|error| format!("The contents list of the backup is damaged. {error}"))
}

/// Restores the backup at `path`: its media replaces the media library in
/// `cache`, then its settings replace those in `data`. The settings are
/// checked before anything is written.
pub fn restore_at(data: &Path, cache: &Path, path: &Path) -> Result<Restored, String> {
    let mut archive = open_archive(path)?;
    let manifest = read_manifest(&mut archive)?;
    let bytes =
        read_entry(&mut archive, SETTINGS, MAX_SETTINGS)?.ok_or("The backup holds no settings.")?;
    let backup = settings::parse_backup(&bytes)?;
    let fail = |error: &dyn Display| format!("Could not restore the media. {error}");
    fs::create_dir_all(cache).map_err(|error| fail(&error))?;
    let mut restored = Restored {
        playing: manifest
            .playing
            .iter()
            .filter(|id| id.len() == 32)
            .filter_map(|id| u128::from_str_radix(id, 16).ok())
            .collect(),
        ..Restored::default()
    };
    // The cache files the backup holds, so the others can be removed.
    let mut held = Vec::new();
    for index in 0..archive.len() {
        // Names are checked before an entry is opened, so entries that are
        // not ours never stop the restore. A name that is not valid text is
        // not one of ours.
        let Some(Ok(name)) = archive.name_for_index(index) else {
            continue;
        };
        let name = name.into_owned();
        let Some(file) = media_name(&name).map(str::to_owned) else {
            continue;
        };
        held.push(file.clone());
        // Counts are of media records. Split markers only pair them.
        let record = file.ends_with(".media");
        let destination = cache.join(&file);
        if destination.exists() {
            restored.existing += usize::from(record);
            continue;
        }
        let modified = manifest
            .files
            .iter()
            .find(|listed| listed.name == name)
            .map(|listed| UNIX_EPOCH + Duration::from_millis(listed.modified_ms));
        let written = match archive.by_index(index) {
            Ok(mut entry) => restore_record(&mut entry, &file, &destination, modified)
                .map_err(|error| fail(&error))?,
            // A damaged or unreadable entry is left out like a bad record.
            Err(_) => false,
        };
        if written {
            restored.added += usize::from(record);
        } else {
            restored.skipped += usize::from(record);
        }
    }
    restored.removed = remove_others(cache, &held).map_err(|error| fail(&error))?;
    settings::restore_at(data, backup)
        .map_err(|error| format!("Could not restore the settings. {error}"))?;
    Ok(restored)
}

/// Deletes the media records and split markers in `cache` that are not in
/// `held`, so the library matches the backup. Other cache files stay, and
/// the cache trim removes baked media that no record uses. A file that
/// cannot be deleted stays and is logged. Returns the deleted records.
fn remove_others(cache: &Path, held: &[String]) -> io::Result<usize> {
    let mut removed = 0;
    for entry in fs::read_dir(cache)? {
        let entry = entry?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if media_name(&format!("{MEDIA_FOLDER}{name}")).is_none() || held.contains(&name) {
            continue;
        }
        match fs::remove_file(entry.path()) {
            Ok(()) => removed += usize::from(name.ends_with(".media")),
            Err(error) => log::warn!("Could not remove {name} from the media cache. {error}"),
        }
    }
    Ok(removed)
}

/// Writes one media entry to `destination` through a temporary file.
/// Returns `false` for a record that is too large or damaged, also when
/// the zip data cannot be read. Errors are only those of writing here, such
/// as a full disk.
fn restore_record(
    entry: &mut impl Read,
    file: &str,
    destination: &Path,
    modified: Option<SystemTime>,
) -> io::Result<bool> {
    use std::io::Write;
    let temporary = destination.with_file_name(format!("{file}.{}.restore", std::process::id()));
    let result = (|| {
        let mut output = File::create_new(&temporary)?;
        let mut reader = entry.take(cache::MAX_RECORD + 1);
        let mut buffer = vec![0; 64 * 1024];
        let mut written = 0_u64;
        let mut readable = true;
        loop {
            let count = match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                // A bad checksum or broken compressed data in the backup.
                Err(_) => {
                    readable = false;
                    break;
                }
            };
            output.write_all(&buffer[..count])?;
            written += count as u64;
        }
        drop(output);
        let valid = readable
            && written <= cache::MAX_RECORD
            && match file.strip_suffix(".media") {
                Some(id) => {
                    u128::from_str_radix(id, 16).is_ok_and(|id| cache::check_record(&temporary, id))
                }
                None => true,
            };
        if !valid {
            fs::remove_file(&temporary)?;
            return Ok(false);
        }
        if let Some(modified) = modified {
            File::options()
                .write(true)
                .open(&temporary)?
                .set_modified(modified)?;
        }
        fs::rename(&temporary, destination)?;
        Ok(true)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime};

    use super::*;

    const A: &str = "0123456789abcdef0123456789abcdef";
    const B: &str = "fedcba9876543210fedcba9876543210";

    fn scratch(name: &str) -> PathBuf {
        let folder =
            std::env::temp_dir().join(format!("rustykanali-backup-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    /// A media record that the cache accepts.
    fn record(name: &str) -> Vec<u8> {
        let mut bytes = vec![b'R', b'K', b'M', 1, 0, 0];
        bytes.extend_from_slice(&u16::try_from(name.len()).unwrap().to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(name.as_bytes());
        bytes.extend_from_slice(b"stream");
        bytes
    }

    fn set_age(path: &Path, seconds_ago: u64) {
        fs::OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(seconds_ago))
            .unwrap();
    }

    fn seconds(path: &Path) -> u64 {
        fs::metadata(path)
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    /// A zip with the given entries, written by hand and stored, so a test
    /// can find and damage their bytes.
    fn zip_with(path: &Path, entries: &[(&str, &[u8])]) {
        let mut writer = zip::ZipWriter::new(fs::File::create(path).unwrap());
        let stored = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (name, bytes) in entries {
            writer.start_file(*name, stored).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap();
    }

    fn manifest(format: u32) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({
            "format": format,
            "app-version": "0.1.0",
            "created": "2026-12-09T14:03:00+02:00",
            "files": [],
        }))
        .unwrap()
    }

    /// An old PC with settings, two media, a split and files that stay out.
    fn old_pc(folder: &Path) -> (PathBuf, PathBuf) {
        let data = folder.join("data");
        let cache = folder.join("cache");
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(&cache).unwrap();
        fs::write(data.join("settings.json"), br#"{"update-checks":false}"#).unwrap();
        fs::write(cache.join(format!("{A}.media")), record("A")).unwrap();
        fs::write(cache.join(format!("{B}.media")), record("B")).unwrap();
        fs::write(cache.join(format!("{A}-{B}.split")), b"").unwrap();
        fs::write(cache.join("11111111111111111111111111111111.baked"), b"x").unwrap();
        fs::write(
            cache.join("22222222222222222222222222222222.prepared"),
            b"x",
        )
        .unwrap();
        set_age(&cache.join(format!("{A}.media")), 3600);
        (data, cache)
    }

    #[test]
    fn a_backup_round_trips_settings_media_and_order() {
        let folder = scratch("round-trip");
        let (data, cache) = old_pc(&folder);
        let target = folder.join("backup.zip");
        let manifest = create_at(&data, &cache, &target, "now".into(), &[]).unwrap();
        assert_eq!(manifest.media(), 2);
        assert!(
            manifest
                .files
                .iter()
                .all(|file| !file.name.ends_with(".baked") && !file.name.ends_with(".prepared"))
        );

        let (data2, cache2) = (folder.join("data2"), folder.join("cache2"));
        let restored = restore_at(&data2, &cache2, &target).unwrap();
        assert_eq!(
            restored,
            Restored {
                added: 2,
                existing: 0,
                skipped: 0,
                removed: 0,
                playing: Vec::new(),
            }
        );
        for name in [
            format!("{A}.media"),
            format!("{B}.media"),
            format!("{A}-{B}.split"),
        ] {
            assert_eq!(
                fs::read(cache2.join(&name)).unwrap(),
                fs::read(cache.join(&name)).unwrap(),
                "{name}"
            );
            assert_eq!(
                seconds(&cache2.join(&name)),
                seconds(&cache.join(&name)),
                "{name}"
            );
        }
        let settings: serde_json::Value =
            serde_json::from_slice(&fs::read(data2.join("settings.json")).unwrap()).unwrap();
        assert_eq!(settings["update-checks"], false);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn restoring_twice_skips_existing_media() {
        let folder = scratch("twice");
        let (data, cache) = old_pc(&folder);
        let target = folder.join("backup.zip");
        create_at(&data, &cache, &target, "now".into(), &[]).unwrap();
        let (data2, cache2) = (folder.join("data2"), folder.join("cache2"));
        restore_at(&data2, &cache2, &target).unwrap();
        let again = restore_at(&data2, &cache2, &target).unwrap();
        assert_eq!(
            again,
            Restored {
                added: 0,
                existing: 2,
                skipped: 0,
                removed: 0,
                playing: Vec::new(),
            }
        );
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_fresh_install_backs_up_and_restores() {
        let folder = scratch("fresh");
        let target = folder.join("backup.zip");
        let manifest = create_at(
            &folder.join("no-data"),
            &folder.join("no-cache"),
            &target,
            "now".into(),
            &[],
        )
        .unwrap();
        assert_eq!(manifest.media(), 0);
        let cache2 = folder.join("cache2");
        restore_at(&folder.join("data2"), &cache2, &target).unwrap();
        assert!(cache2.is_dir());
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn unsafe_and_unknown_names_are_ignored() {
        let folder = scratch("unsafe");
        let target = folder.join("backup.zip");
        let media = record("X");
        let upper = format!("media/{}.media", A.to_uppercase());
        zip_with(
            &target,
            &[
                ("manifest.json", &manifest(1)),
                ("settings.json", b"{}"),
                ("media/../../evil.media", &media),
                ("../settings.json", &media),
                (&upper, &media),
                ("notes.txt", &media),
            ],
        );
        let restored = restore_at(&folder.join("data2"), &folder.join("cache2"), &target).unwrap();
        assert_eq!(restored.added, 0);
        assert!(!folder.join("evil.media").exists());
        assert!(!folder.parent().unwrap().join("evil.media").exists());
        assert_eq!(fs::read_dir(folder.join("cache2")).unwrap().count(), 0);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_broken_record_is_skipped_and_counted() {
        let folder = scratch("broken");
        let target = folder.join("backup.zip");
        let name = format!("media/{A}.media");
        zip_with(
            &target,
            &[
                ("manifest.json", &manifest(1)),
                ("settings.json", b"{}"),
                (&name, b"garbage"),
            ],
        );
        let cache2 = folder.join("cache2");
        let restored = restore_at(&folder.join("data2"), &cache2, &target).unwrap();
        assert_eq!(restored.skipped, 1);
        assert_eq!(
            fs::read_dir(&cache2).unwrap().count(),
            0,
            "no record or temporary file"
        );
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_newer_format_is_refused() {
        let folder = scratch("newer");
        let target = folder.join("backup.zip");
        zip_with(
            &target,
            &[("manifest.json", &manifest(2)), ("settings.json", b"{}")],
        );
        assert!(inspect(&target).unwrap_err().contains("newer"));
        let data2 = folder.join("data2");
        let error = restore_at(&data2, &folder.join("cache2"), &target).unwrap_err();
        assert!(error.contains("newer"), "{error}");
        assert!(!data2.join("settings.json").exists());
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn damaged_settings_change_nothing() {
        let folder = scratch("damaged");
        let target = folder.join("backup.zip");
        let name = format!("media/{A}.media");
        zip_with(
            &target,
            &[
                ("manifest.json", &manifest(1)),
                ("settings.json", b"{not json"),
                (&name, &record("A")),
            ],
        );
        let (data2, cache2) = (folder.join("data2"), folder.join("cache2"));
        assert!(restore_at(&data2, &cache2, &target).is_err());
        assert!(!cache2.join(format!("{A}.media")).exists());
        assert!(!data2.join("settings.json").exists());
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_failed_backup_leaves_no_file() {
        let folder = scratch("failed");
        let (data, cache) = old_pc(&folder);
        let target = folder.join("missing-folder").join("backup.zip");
        assert!(create_at(&data, &cache, &target, "now".into(), &[]).is_err());
        assert!(!target.exists());
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_file_that_is_not_a_backup_is_refused() {
        let folder = scratch("not-a-backup");
        let target = folder.join("photo.zip");
        fs::write(&target, b"not a zip at all").unwrap();
        assert!(inspect(&target).is_err());
        let other = folder.join("other.zip");
        zip_with(&other, &[("readme.txt", b"hello")]);
        assert!(inspect(&other).is_err());
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_corrupted_entry_is_skipped_and_the_rest_is_restored() {
        let folder = scratch("corrupted");
        let target = folder.join("backup.zip");
        let (good, bad) = (format!("media/{A}.media"), format!("media/{B}.media"));
        let damaged = record("DAMAGED");
        zip_with(
            &target,
            &[
                ("manifest.json", &manifest(1)),
                ("settings.json", br#"{"update-checks":false}"#),
                (&good, &record("A")),
                (&bad, &damaged),
            ],
        );
        // Flip a byte inside the stored record, so its checksum fails.
        let mut bytes = fs::read(&target).unwrap();
        let at = bytes
            .windows(7)
            .position(|window| window == b"DAMAGED")
            .unwrap();
        bytes[at] ^= 0xff;
        fs::write(&target, bytes).unwrap();

        let (data2, cache2) = (folder.join("data2"), folder.join("cache2"));
        let restored = restore_at(&data2, &cache2, &target).unwrap();
        assert_eq!(
            restored,
            Restored {
                added: 1,
                existing: 0,
                skipped: 1,
                removed: 0,
                playing: Vec::new(),
            }
        );
        assert!(cache2.join(format!("{A}.media")).is_file());
        assert_eq!(
            fs::read_dir(&cache2).unwrap().count(),
            1,
            "no temporary file"
        );
        assert!(
            data2.join("settings.json").is_file(),
            "the settings are restored"
        );
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_restore_replaces_the_library() {
        let folder = scratch("replace");
        let (data, cache) = old_pc(&folder);
        let target = folder.join("backup.zip");
        create_at(&data, &cache, &target, "now".into(), &[]).unwrap();
        // Media added on this PC after the backup was made.
        const C: &str = "cccccccccccccccccccccccccccccccc";
        let (data2, cache2) = (folder.join("data2"), folder.join("cache2"));
        fs::create_dir_all(&cache2).unwrap();
        fs::write(cache2.join(format!("{C}.media")), record("C")).unwrap();
        fs::write(cache2.join(format!("{C}-{A}.split")), b"").unwrap();
        let restored = restore_at(&data2, &cache2, &target).unwrap();
        assert_eq!(restored.removed, 1);
        assert!(!cache2.join(format!("{C}.media")).exists());
        assert!(!cache2.join(format!("{C}-{A}.split")).exists());
        assert!(cache2.join(format!("{A}.media")).is_file());
        assert!(cache2.join(format!("{A}-{B}.split")).is_file());
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn the_playing_media_round_trips() {
        let folder = scratch("playing");
        let (data, cache) = old_pc(&folder);
        let target = folder.join("backup.zip");
        let (a, b) = (
            u128::from_str_radix(A, 16).unwrap(),
            u128::from_str_radix(B, 16).unwrap(),
        );
        create_at(&data, &cache, &target, "now".into(), &[a, b]).unwrap();
        assert_eq!(inspect(&target).unwrap().playing, [A, B]);
        let restored = restore_at(&folder.join("data2"), &folder.join("cache2"), &target).unwrap();
        assert_eq!(restored.playing, [a, b]);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn an_old_backup_without_playing_restores() {
        let folder = scratch("old-manifest");
        let target = folder.join("backup.zip");
        zip_with(
            &target,
            &[("manifest.json", &manifest(1)), ("settings.json", b"{}")],
        );
        assert!(inspect(&target).unwrap().playing.is_empty());
        let restored = restore_at(&folder.join("data2"), &folder.join("cache2"), &target).unwrap();
        assert!(restored.playing.is_empty());
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_backup_path_gets_the_zip_extension() {
        assert_eq!(
            with_zip_extension(PathBuf::from("/home/me/my backup")),
            PathBuf::from("/home/me/my backup.zip")
        );
        assert_eq!(
            with_zip_extension(PathBuf::from("/home/me/old.ZIP")),
            PathBuf::from("/home/me/old.ZIP")
        );
        assert_eq!(
            with_zip_extension(PathBuf::from("/home/me/v1.2")),
            PathBuf::from("/home/me/v1.2.zip")
        );
    }

    #[test]
    fn the_default_file_name_has_the_date() {
        let day = chrono::NaiveDate::from_ymd_opt(2026, 12, 9).unwrap();
        assert_eq!(file_name(day), "RustyKanali backup 2026-12-09.zip");
    }
}
