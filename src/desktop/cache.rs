use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use crate::playback::media::{self, Layout, Prepared, Target};

const LIMIT: usize = 24;
/// Larger than any 640 by 320 RGB PNG, the largest thumbnail the crop dialog
/// makes.
const MAX_THUMBNAIL: usize = 1024 * 1024;
const HEADER_SIZE: usize = 12;
/// The largest record: the header, the longest name, the largest
/// thumbnail and the largest stream.
pub const MAX_RECORD: u64 =
    (HEADER_SIZE + u16::MAX as usize + MAX_THUMBNAIL + media::MAX_MEDIA_STREAM) as u64;

#[derive(Clone)]
pub struct Recent {
    pub id: u128,
    pub name: String,
    pub target: Target,
    pub thumbnail: Arc<[u8]>,
}

fn path(id: u128, extension: &str) -> io::Result<PathBuf> {
    Ok(crate::settings::media_cache()?.join(format!("{id:032x}.{extension}")))
}

fn files(extension: &str) -> io::Result<Vec<(SystemTime, u128, PathBuf)>> {
    let files = fs::read_dir(crate::settings::media_cache()?)?;
    let mut files: Vec<_> = files
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension()?.to_str()? != extension {
                return None;
            }
            let id = u128::from_str_radix(path.file_stem()?.to_str()?, 16).ok()?;
            let metadata = entry.metadata().ok()?;
            metadata
                .is_file()
                .then_some((metadata.modified().ok()?, id, path))
        })
        .collect();
    files.sort_unstable_by_key(|file| std::cmp::Reverse(file.0));
    Ok(files)
}

pub fn recent() -> Vec<Layout<Recent>> {
    let Ok(directory) = crate::settings::media_cache() else {
        return Vec::new();
    };
    recent_at(&directory)
        .into_iter()
        .take(LIMIT)
        .map(|(_, layout, _)| layout)
        .collect()
}

/// The cached media behind `id`, a media id the display reports. Media
/// shown with shapes has a baked id, so it is matched through
/// `shapes_hash`, the shapes last baked for that display size.
pub fn find_shown(id: u128, shapes_hash: Option<u64>) -> Option<Recent> {
    find_shown_at(&crate::settings::media_cache().ok()?, id, shapes_hash)
}

fn find_shown_at(directory: &Path, id: u128, shapes_hash: Option<u64>) -> Option<Recent> {
    let open_media = |id: u128| {
        open(&directory.join(format!("{id:032x}.media")), id)
            .ok()
            .map(|(_, item, _)| item)
    };
    if let Some(item) = open_media(id) {
        return Some(item);
    }
    let hash = shapes_hash?;
    let entries = directory.read_dir().ok()?;
    entries.filter_map(Result::ok).find_map(|entry| {
        let path = entry.path();
        if path.extension()?.to_str()? != "media" {
            return None;
        }
        let base = u128::from_str_radix(path.file_stem()?.to_str()?, 16).ok()?;
        (bake_id(base, hash) == id).then(|| open_media(base))?
    })
}

fn recent_at(directory: &Path) -> Vec<(SystemTime, Layout<Recent>, PathBuf)> {
    let Ok(entries) = directory.read_dir() else {
        return Vec::new();
    };
    let mut records: Vec<_> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            let stem = path.file_stem()?.to_str()?;
            let id = |value| u128::from_str_radix(value, 16).ok();
            let lookup = |id| {
                let path = directory.join(format!("{id:032x}.media"));
                open(&path, id).ok().map(|(_, item, _)| item)
            };
            let layout = match path.extension()?.to_str()? {
                "media" => {
                    let id = id(stem)?;
                    let (_, item, _) = open(&path, id).ok()?;
                    (!item.target.half).then_some(Layout::Full(item))?
                }
                "split" => {
                    let (left, right) = stem.split_once('-')?;
                    let left = lookup(id(left)?)?;
                    let right = lookup(id(right)?)?;
                    (left.target.half && left.target == right.target)
                        .then_some(Layout::Split(left, right))?
                }
                _ => return None,
            };
            Some((entry.metadata().ok()?.modified().ok()?, layout, path))
        })
        .collect();
    records
        .sort_unstable_by_key(|(modified, _, path)| (std::cmp::Reverse(*modified), path.clone()));
    records
}

/// Whether `path` holds a media record that the cache can read.
pub fn check_record(path: &Path, id: u128) -> bool {
    open(path, id).is_ok()
}

fn open(path: &Path, id: u128) -> io::Result<(File, Recent, u8)> {
    let invalid = || io::Error::other("Invalid cached media record.");
    let mut file = File::open(path)?;
    let mut header = [0; HEADER_SIZE];
    file.read_exact(&mut header)?;
    let (target, kind) = match &header[..6] {
        [b'R', b'K', b'M', 1, media, half @ 0..=1] => {
            Target::decode(*media, *half == 1).ok_or_else(invalid)?
        }
        _ => return Err(invalid()),
    };
    let name_size = usize::from(u16::from_le_bytes(header[6..8].try_into().unwrap()));
    let thumbnail_size = u32::from_le_bytes(header[8..].try_into().unwrap()) as usize;
    let prefix_size = HEADER_SIZE + name_size + thumbnail_size;
    if thumbnail_size > MAX_THUMBNAIL
        || !(1..media::MAX_MEDIA_STREAM as u64)
            .contains(&file.metadata()?.len().saturating_sub(prefix_size as u64))
    {
        return Err(invalid());
    }
    let mut name = vec![0; name_size];
    let mut thumbnail = vec![0; thumbnail_size];
    file.read_exact(&mut name)?;
    file.read_exact(&mut thumbnail)?;
    Ok((
        file,
        Recent {
            id,
            name: String::from_utf8(name).map_err(|_| invalid())?,
            target,
            thumbnail: thumbnail.into(),
        },
        kind,
    ))
}

pub fn load(recent: &Recent) -> Result<Prepared, String> {
    let path = (|| {
        let applied = path(recent.id, "media")?;
        if applied.is_file() {
            Ok(applied)
        } else {
            path(recent.id, "prepared")
        }
    })()
    .map_err(|error| error.to_string())?;
    let (file, stored, kind) =
        open(&path, recent.id).map_err(|error| format!("Could not open cached media. {error}"))?;
    if recent.target != stored.target {
        return Err("The cached media has the wrong display size.".into());
    }
    let mut bytes = Vec::new();
    file.take(media::MAX_MEDIA_STREAM as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    Prepared::from_cache(recent.id, kind, recent.target, bytes)
}

pub fn stage(recent: &Recent, prepared: &Prepared) -> io::Result<()> {
    let path = path(recent.id, "prepared")?;
    if path.is_file() {
        return Ok(());
    }
    fs::create_dir_all(crate::settings::media_cache()?)?;
    write_record(&path, &recent.name, &recent.thumbnail, prepared)
}

/// Writes a cache record through a temporary file, so a reader never sees
/// half of it.
fn write_record(path: &Path, name: &str, thumbnail: &[u8], prepared: &Prepared) -> io::Result<()> {
    let temporary = path.with_extension(format!("{}.tmp", media::new_id()));
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        let (kind, bytes) = prepared.wire();
        let target = u8::from(prepared.target().half);
        file.write_all(&[b'R', b'K', b'M', 1, kind, target])?;
        let name_size = u16::try_from(name.len()).map_err(io::Error::other)?;
        file.write_all(&name_size.to_le_bytes())?;
        file.write_all(&(thumbnail.len() as u32).to_le_bytes())?;
        file.write_all(name.as_bytes())?;
        file.write_all(thumbnail)?;
        file.write_all(bytes)?;
        drop(file);
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

/// The id of `base` media with shapes baked in: the first 16 bytes of
/// SHA-256 over both values.
pub fn bake_id(base: u128, shapes_hash: u64) -> u128 {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(base.to_le_bytes());
    hasher.update(shapes_hash.to_le_bytes());
    let digest = hasher.finalize();
    u128::from_le_bytes(digest[..16].try_into().expect("16 of 32 digest bytes"))
}

/// Media with baked shapes. Never listed as recent media.
pub fn load_baked(id: u128, target: Target) -> Result<Prepared, String> {
    let folder = crate::settings::media_cache().map_err(|error| error.to_string())?;
    load_baked_at(&folder, id, target)
}

fn load_baked_at(folder: &Path, id: u128, target: Target) -> Result<Prepared, String> {
    let path = folder.join(format!("{id:032x}.baked"));
    let (file, stored, kind) =
        open(&path, id).map_err(|error| format!("Could not open baked media. {error}"))?;
    if stored.target != target {
        return Err("The baked media has the wrong display size.".into());
    }
    let mut bytes = Vec::new();
    file.take(media::MAX_MEDIA_STREAM as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    Prepared::from_cache(id, kind, target, bytes)
}

pub fn stage_baked(id: u128, prepared: &Prepared) -> io::Result<()> {
    let folder = crate::settings::media_cache()?;
    fs::create_dir_all(&folder)?;
    stage_baked_at(&folder, id, prepared)
}

fn stage_baked_at(folder: &Path, id: u128, prepared: &Prepared) -> io::Result<()> {
    let path = folder.join(format!("{id:032x}.baked"));
    if path.is_file() {
        return Ok(());
    }
    write_record(&path, "", &[], prepared)
}

pub fn remember(recent: &Recent, prepared: &Prepared) -> io::Result<()> {
    let applied = path(recent.id, "media")?;
    if !applied.is_file() {
        stage(recent, prepared)?;
        fs::rename(path(recent.id, "prepared")?, &applied)?;
    }
    fs::OpenOptions::new()
        .write(true)
        .open(applied)?
        .set_modified(SystemTime::now())
}

pub fn remember_split(left: u128, right: u128) -> io::Result<()> {
    let folder = crate::settings::media_cache()?;
    remember_split_at(&folder, left, right)
}

fn remember_split_at(folder: &Path, left: u128, right: u128) -> io::Result<()> {
    // Both streams are published before this marker makes the pair visible.
    let path = folder.join(format!("{left:032x}-{right:032x}.split"));
    fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?
        .set_modified(SystemTime::now())
}

/// Removes a Recent tile from the media cache.
pub fn remove(layout: &Layout<Recent>) -> io::Result<()> {
    remove_at(&crate::settings::media_cache()?, layout)
}

/// A full screen tile loses its record. A split tile loses its marker, and
/// each half that no other split marker uses. Files already gone are fine.
fn remove_at(directory: &Path, layout: &Layout<Recent>) -> io::Result<()> {
    let delete = |name: String| match fs::remove_file(directory.join(name)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    };
    match layout {
        Layout::Full(item) => delete(format!("{:032x}.media", item.id)),
        Layout::Split(left, right) => {
            delete(format!("{:032x}-{:032x}.split", left.id, right.id))?;
            let markers: Vec<String> = directory
                .read_dir()?
                .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
                .filter(|name| name.ends_with(".split"))
                .collect();
            for id in [left.id, right.id] {
                let hex = format!("{id:032x}");
                if !markers.iter().any(|marker| marker.contains(&hex)) {
                    delete(format!("{hex}.media"))?;
                }
            }
            Ok(())
        }
    }
}

/// Removes old cache entries. Keeps the baked media of listed recent items
/// for `shapes_hash`, the shapes of the display in use.
pub fn trim(shapes_hash: Option<u64>) {
    let Ok(directory) = crate::settings::media_cache() else {
        return;
    };
    let records = recent_at(&directory);
    let live_media: HashSet<u128> = records
        .iter()
        .take(LIMIT)
        .flat_map(|(_, layout, _)| layout.items().map(|item| item.id))
        .collect();
    let live_baked: HashSet<u128> = shapes_hash
        .map(|hash| live_media.iter().map(|id| bake_id(*id, hash)).collect())
        .unwrap_or_default();
    if let Ok(baked) = files("baked") {
        for (_, id, path) in baked {
            if !live_baked.contains(&id) {
                let _ = fs::remove_file(path);
            }
        }
    }
    for (_, _, path) in records.iter().skip(LIMIT) {
        let _ = fs::remove_file(path);
    }
    // Retain a few unreferenced streams for older cache entries and failed writes.
    if let Ok(media) = files("media") {
        let unreferenced = media
            .into_iter()
            .filter(|(_, id, _)| !live_media.contains(id));
        for (_, _, path) in unreferenced.skip(4) {
            let _ = fs::remove_file(path);
        }
    }
    if let Ok(prepared) = files("prepared") {
        for (_, _, path) in prepared.into_iter().skip(4) {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(test)]
#[path = "../../tests/desktop/cache.rs"]
mod tests;
