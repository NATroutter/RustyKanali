use std::io::{self, BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};

use super::media::{MAX_MEDIA_STREAM, Prepared, Target};
use crate::process::CommandExt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Crop {
    pub left: u32,
    pub top: u32,
    pub right: u32,
    pub bottom: u32,
}

impl Crop {
    pub const UNITS: u32 = 10_000;

    fn filter(self) -> String {
        let Self {
            left,
            top,
            right,
            bottom,
        } = self;
        let units = Self::UNITS;
        let width = right - left;
        let height = bottom - top;
        format!(
            "crop=w='max(1,floor(iw*{width}/{units}))':h='max(1,floor(ih*{height}/{units}))':x='floor(iw*{left}/{units})':y='floor(ih*{top}/{units})':exact=1"
        )
    }
}

/// How media is placed in the display frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Framing {
    /// Show this part of the media, scaled to fill the frame.
    Crop(Crop),
    /// Show all of the media and fill the rest of the frame with this sRGB
    /// color.
    Fit { background: [u8; 3] },
}

impl Framing {
    pub const FIT_ON_BLACK: Self = Self::Fit {
        background: [0, 0, 0],
    };

    fn filter(self, width: u32, height: u32) -> String {
        match self {
            Self::Crop(crop) => format!("{},scale={width}:{height}", crop.filter()),
            Self::Fit {
                background: [red, green, blue],
            } => format!(
                "scale=w='max(2,trunc(min({width},{height}*dar)/2)*2)':h='max(2,trunc(min({height},{width}/dar)/2)*2)',pad={width}:{height}:(ow-iw)/2:(oh-ih)/2:color=0x{red:02x}{green:02x}{blue:02x}"
            ),
        }
    }
}

pub struct Preview {
    pub image: image::RgbaImage,
    pub duration: Option<f64>,
    /// A video or GIF, which can be trimmed.
    pub animated: bool,
}

/// The part of the media to encode, in seconds.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Clip {
    pub start: f64,
    /// Where encoding stops. `None` encodes to the end.
    pub end: Option<f64>,
    /// Length of the whole media when known. Used for progress.
    pub duration: Option<f64>,
}

impl Clip {
    pub fn whole(duration: Option<f64>) -> Self {
        Self {
            start: 0.0,
            end: None,
            duration,
        }
    }

    /// Length of the encoded part when known.
    pub fn length(self) -> Option<f64> {
        let end = self.end.or(self.duration)?;
        (end > self.start).then_some(end - self.start)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Image = 0,
    Gif = 1,
    Video = 2,
}

/// Seconds as FFmpeg reads them, to the millisecond.
fn seconds(value: f64) -> String {
    format!("{:.3}", value.max(0.0))
}

fn input(path: &Path, image_only: bool, start: f64) -> Result<(Command, Kind), String> {
    let path = std::path::absolute(path).map_err(|error| error.to_string())?;
    if !path.is_file() {
        return Err("Select an existing local media file.".into());
    }
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default();
    let kind = match extension.to_ascii_lowercase().as_str() {
        "png" | "jpg" | "jpeg" | "bmp" => Kind::Image,
        "gif" if !image_only => Kind::Gif,
        "mp4" | "mov" | "mkv" | "webm" | "avi" if !image_only => Kind::Video,
        _ if image_only => return Err("Select a PNG, JPEG or BMP image.".into()),
        _ => return Err("Select a PNG, JPEG, BMP, GIF, MP4, MOV, MKV, WebM or AVI file.".into()),
    };
    let mut command = Command::new(crate::settings::ffmpeg().map_err(|error| error.to_string())?);
    command.no_window().args([
        "-nostdin",
        "-hide_banner",
        "-protocol_whitelist",
        "file,pipe",
    ]);
    match kind {
        Kind::Image => {
            command.args([
                "-f",
                "image2",
                "-pattern_type",
                "none",
                "-loop",
                "1",
                "-framerate",
                "30",
            ]);
        }
        Kind::Gif => {
            command.args(["-f", "gif", "-ignore_loop", "1"]);
        }
        Kind::Video => {}
    }
    if kind != Kind::Image && start > 0.0 {
        // Before -i, FFmpeg seeks the input instead of decoding up to start.
        command.arg("-ss").arg(seconds(start));
    }
    command.arg("-i").arg(path).args(["-map", "0:V:0"]);
    Ok((command, kind))
}

fn launch_error(error: std::io::Error) -> String {
    format!(
        "Could not run FFmpeg. Choose {} in Settings. {error}",
        crate::settings::FFMPEG
    )
}

pub fn preview(
    path: &Path,
    spawn: impl FnOnce(&mut Command) -> io::Result<Child>,
) -> Result<Preview, String> {
    let (image, kind, diagnostics) = snapshot(path, 0.0, spawn)?;
    let duration = if kind == Kind::Image {
        Some(60.0)
    } else {
        duration(&diagnostics)
    };
    Ok(Preview {
        image,
        duration,
        animated: kind != Kind::Image,
    })
}

/// The frame of a video or GIF at `at` seconds, the same size as its preview.
pub fn frame(
    path: &Path,
    at: f64,
    spawn: impl FnOnce(&mut Command) -> io::Result<Child>,
) -> Result<image::RgbaImage, String> {
    snapshot(path, at, spawn).map(|(image, _, _)| image)
}

fn snapshot(
    path: &Path,
    at: f64,
    spawn: impl FnOnce(&mut Command) -> io::Result<Child>,
) -> Result<(image::RgbaImage, Kind, String), String> {
    let (mut command, kind) = input(path, false, at)?;
    command
        .args([
            "-loglevel",
            "info",
            "-frames:v",
            "1",
            "-filter_threads",
            "1",
            "-vf",
            "scale=w='max(1,trunc(min(960,720*dar)))':h='max(1,trunc(min(720,960/dar)))',setsar=1",
            "-c:v",
            "png",
            "-pix_fmt",
            "rgba",
            "-f",
            "image2pipe",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = spawn(&mut command)
        .and_then(Child::wait_with_output)
        .map_err(launch_error)?;
    let diagnostics = String::from_utf8_lossy(&output.stderr).into_owned();
    if !output.status.success() {
        return Err(format!("Could not preview media. {}", diagnostics.trim()));
    }
    if output.stdout.is_empty() {
        return Err("The media has no frame at this time.".into());
    }
    let image = image::load_from_memory_with_format(&output.stdout, image::ImageFormat::Png)
        .map_err(|error| format!("Could not read the FFmpeg preview. {error}"))?
        .into_rgba8();
    Ok((image, kind, diagnostics))
}

fn duration(log: &str) -> Option<f64> {
    let time = log
        .lines()
        .find_map(|line| line.trim_start().strip_prefix("Duration: "))?;
    let mut time = time.split(',').next()?.split(':');
    let hours = time.next()?.parse::<f64>().ok()?;
    let minutes = time.next()?.parse::<f64>().ok()?;
    let seconds = time.next()?.parse::<f64>().ok()?;
    let total = hours * 3600.0 + minutes * 60.0 + seconds;
    (total.is_finite() && total > 0.0).then_some(total)
}

pub fn encode(
    path: &Path,
    image_only: bool,
    target: Target,
    framing: Framing,
    clip: Clip,
    spawn: impl FnOnce(&mut Command) -> io::Result<Child>,
    mut progress: impl FnMut(f32),
) -> Result<Prepared, String> {
    let (mut command, kind) = input(path, image_only, clip.start)?;
    if kind == Kind::Image {
        if target.format.uses_mxhd() {
            command.args(["-frames:v", "1"]);
        } else {
            command.args(["-t", "60"]);
        }
    } else if let Some(end) = clip.end {
        command.arg("-t").arg(seconds(end - clip.start.max(0.0)));
    }
    let duration = clip.length();
    let (width, height, fps) = (target.width(), target.height(), target.fps(kind as u8));
    let filter = framing.filter(width, height);
    command
        .args([
            "-loglevel",
            "error",
            "-nostats",
            "-progress",
            "pipe:2",
            "-vf",
        ])
        .arg(format!("{filter},setsar=1,fps={fps}"))
        .args(["-an", "-c:v", "libx264", "-pix_fmt", "yuv420p"]);
    if target.format.uses_mxhd() {
        command.args(["-profile:v", "main", "-level:v", "4.1", "-preset", "fast"]);
        match kind {
            Kind::Image => {
                command.args(["-crf", "18"]);
            }
            Kind::Gif => {
                command.args(["-crf", "18", "-tune", "animation"]);
            }
            Kind::Video => {
                command.args(["-b:v", "4M", "-maxrate", "12M", "-bufsize", "24M"]);
            }
        }
    } else {
        command.args(["-preset", "veryfast", "-crf", "23"]);
    }
    command
        .args(["-f", "h264", "-fs"])
        .arg(MAX_MEDIA_STREAM.to_string())
        .arg("pipe:1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = spawn(&mut command).map_err(launch_error)?;
    let stderr = child.stderr.take().expect("piped FFmpeg stderr");
    let output = std::thread::scope(|scope| {
        let output = scope.spawn(|| child.wait_with_output());
        let mut errors = Vec::new();
        let mut frames = 0;
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if let Some(value) = line.strip_prefix("out_time_us=")
                && let (Some(duration), Ok(micros)) = (duration, value.parse::<f64>())
            {
                progress((micros / (duration * 1_000_000.0)).clamp(0.0, 0.99) as f32);
            } else if let Some(value) = line.strip_prefix("frame=")
                && let Ok(count) = value.trim().parse::<u32>()
            {
                frames = count;
            } else if !line.contains('=') && errors.len() < 12 {
                errors.push(line);
            }
        }
        output
            .join()
            .expect("FFmpeg worker")
            .map(|output| (output, errors, frames))
    })
    .map_err(launch_error)?;
    let (output, errors, frames) = output;
    if !output.status.success() {
        return Err(format!("FFmpeg failed. {}", errors.join("\n")));
    }
    if output.stdout.len() >= MAX_MEDIA_STREAM {
        return Err("Encoded media reached the 64 MiB limit.".into());
    }
    Prepared::from_encoded(kind as u8, target, output.stdout, frames)
}

#[cfg(test)]
#[path = "../../tests/unit/render.rs"]
mod tests;
