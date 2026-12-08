//! Plain-text log files for every RustyKanali process.
//!
//! Each process role writes its own file, so two processes never append to the
//! same log. A file rotates once it reaches a fixed size, and one older copy is
//! kept beside it.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};

use log::{Level, LevelFilter, Log, Metadata, Record};

const MAX_FILE_SIZE: u64 = 1024 * 1024;
const CRATE_TARGET: &str = env!("CARGO_CRATE_NAME");

#[derive(Clone, Copy)]
pub enum Role {
    Desktop,
    PlaybackWorker,
    Service,
    Command,
}

impl Role {
    fn file_stem(self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::PlaybackWorker => "playback-worker",
            Self::Service => "service",
            Self::Command => "command",
        }
    }
}

/// Installs the file logger and a panic hook that records panics before the
/// default hook runs. Logging problems never stop the application.
pub fn init(role: Role) {
    let directory = match crate::settings::log_directory() {
        Ok(directory) => directory,
        Err(error) => {
            eprintln!("Logging is unavailable. {error}");
            return;
        }
    };
    let logger = FileLog::new(directory, role.file_stem(), MAX_FILE_SIZE);
    if log::set_boxed_logger(Box::new(logger)).is_err() {
        return;
    }
    log::set_max_level(if cfg!(debug_assertions) {
        LevelFilter::Debug
    } else {
        LevelFilter::Info
    });
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log::error!("{info}");
        default_hook(info);
    }));
    log::info!(
        "RustyKanali {} started as {}.",
        env!("CARGO_PKG_VERSION"),
        role.file_stem()
    );
}

struct FileLog {
    directory: PathBuf,
    stem: &'static str,
    limit: u64,
    file: Mutex<Option<OpenFile>>,
}

struct OpenFile {
    file: File,
    size: u64,
}

impl FileLog {
    fn new(directory: PathBuf, stem: &'static str, limit: u64) -> Self {
        Self {
            directory,
            stem,
            limit,
            file: Mutex::new(None),
        }
    }

    fn current_path(&self) -> PathBuf {
        self.directory.join(format!("{}.log", self.stem))
    }

    fn previous_path(&self) -> PathBuf {
        self.directory.join(format!("{}.1.log", self.stem))
    }

    fn open(&self) -> io::Result<OpenFile> {
        fs::create_dir_all(&self.directory)?;
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.current_path())?;
        let size = file.metadata()?.len();
        Ok(OpenFile { file, size })
    }

    fn write_line(&self, line: &str) -> io::Result<()> {
        let length = line.len() as u64;
        let mut slot = self.file.lock().unwrap_or_else(PoisonError::into_inner);
        let mut open = match slot.take() {
            Some(open) => open,
            None => self.open()?,
        };
        if open.size > 0 && open.size + length > self.limit {
            drop(open);
            // A failed rotation keeps appending to the current file. That is
            // better than losing the line that explains the failure.
            let _ = fs::rename(self.current_path(), self.previous_path());
            open = self.open()?;
        }
        open.file.write_all(line.as_bytes())?;
        open.size += length;
        *slot = Some(open);
        Ok(())
    }
}

impl Log for FileLog {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        // Dependencies such as winit and eframe log through the same facade.
        // Keep only their warnings and errors.
        metadata.target().starts_with(CRATE_TARGET) || metadata.level() <= Level::Warn
    }

    fn log(&self, record: &Record<'_>) {
        if self.enabled(record.metadata()) {
            let line = format_line(&timestamp(), record);
            let _ = self.write_line(&line);
        }
    }

    fn flush(&self) {}
}

fn format_line(timestamp: &str, record: &Record<'_>) -> String {
    let target = record.target();
    let target = target
        .strip_prefix(CRATE_TARGET)
        .map_or(target, |module| module.trim_start_matches("::"));
    let target = if target.is_empty() { "main" } else { target };
    let message = record.args().to_string().replace(['\r', '\n'], " ");
    format!("{timestamp} {:<5} {target}: {message}\n", record.level())
}

#[cfg(windows)]
fn timestamp() -> String {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;

    let mut time = SYSTEMTIME::default();
    unsafe { GetLocalTime(&mut time) };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        time.wYear,
        time.wMonth,
        time.wDay,
        time.wHour,
        time.wMinute,
        time.wSecond,
        time.wMilliseconds
    )
}

#[cfg(not(windows))]
fn timestamp() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let seconds = libc::time_t::try_from(now.as_secs()).unwrap_or(libc::time_t::MAX);
    // SAFETY: localtime_r fills the zeroed tm and keeps no pointer to it.
    let mut time: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&seconds, &mut time) };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        time.tm_year + 1900,
        time.tm_mon + 1,
        time.tm_mday,
        time.tm_hour,
        time.tm_min,
        time.tm_sec,
        now.subsec_millis()
    )
}

#[cfg(test)]
#[path = "../tests/unit/logging.rs"]
mod tests;
