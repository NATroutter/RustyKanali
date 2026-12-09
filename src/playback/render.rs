use std::ffi::OsString;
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

/// How media is turned and mirrored before it is framed: mirrored left to
/// right first, then turned clockwise by quarter turns. These eight states
/// cover every mix of 90 degree turns and flips.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Orientation {
    turns: u8,
    mirrored: bool,
}

impl Orientation {
    /// Turns the picture as shown a quarter turn clockwise.
    pub fn rotate_right(self) -> Self {
        Self {
            turns: (self.turns + 1) % 4,
            ..self
        }
    }

    pub fn rotate_left(self) -> Self {
        Self {
            turns: (self.turns + 3) % 4,
            ..self
        }
    }

    /// Mirrors the picture as shown left to right. Mirroring reverses the
    /// direction of the turns that follow it.
    pub fn flip_horizontal(self) -> Self {
        Self {
            turns: (4 - self.turns) % 4,
            mirrored: !self.mirrored,
        }
    }

    /// Mirrors the picture as shown top to bottom: a left to right mirror
    /// and a half turn.
    pub fn flip_vertical(self) -> Self {
        Self {
            turns: (6 - self.turns) % 4,
            mirrored: !self.mirrored,
        }
    }

    /// Whether width and height trade places.
    pub fn swaps_sides(self) -> bool {
        self.turns % 2 == 1
    }

    /// The FFmpeg filters, or `None` when the media stays as it is.
    fn filter(self) -> Option<String> {
        let turn = match (self.turns, self.mirrored) {
            (0, false) => return None,
            (0, true) => return Some("hflip".into()),
            // A mirror and a half turn is a top to bottom mirror.
            (2, true) => return Some("vflip".into()),
            (1, _) => "transpose=1",
            (2, _) => "hflip,vflip",
            _ => "transpose=2",
        };
        Some(if self.mirrored {
            format!("hflip,{turn}")
        } else {
            turn.to_owned()
        })
    }

    /// `image` turned and mirrored as the encoded media will be.
    pub fn apply(self, image: &image::RgbaImage) -> image::RgbaImage {
        use image::imageops;
        let mirrored = if self.mirrored {
            imageops::flip_horizontal(image)
        } else {
            image.clone()
        };
        match self.turns {
            1 => imageops::rotate90(&mirrored),
            2 => imageops::rotate180(&mirrored),
            3 => imageops::rotate270(&mirrored),
            _ => mirrored,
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

// Every caller sets each of these, so a parameter struct would only move them.
#[allow(clippy::too_many_arguments)]
pub fn encode(
    path: &Path,
    image_only: bool,
    target: Target,
    framing: Framing,
    orientation: Orientation,
    clip: Clip,
    spawn: impl FnOnce(&mut Command) -> io::Result<Child>,
    progress: impl FnMut(f32),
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
    let (width, height, fps) = (target.width(), target.height(), target.fps(kind as u8));
    // The turn comes first, so the crop applies to the picture as shown.
    let framing = framing.filter(width, height);
    let filter = match orientation.filter() {
        Some(turn) => format!("{turn},{framing}"),
        None => framing,
    };
    command
        .args(PROGRESS_ARGS)
        .arg("-vf")
        .arg(format!("{filter},setsar=1,fps={fps}"))
        .args(encoder_args(target, kind as u8));
    run_encoder(
        command,
        kind as u8,
        target,
        Expected::Seconds(clip.length()),
        spawn,
        progress,
    )
}

/// Quiet logging with machine-readable progress on standard error.
const PROGRESS_ARGS: [&str; 5] = ["-loglevel", "error", "-nostats", "-progress", "pipe:2"];

/// The FFmpeg options after the filter: H.264 settings for the display
/// and the media kind, then the raw stream on standard output.
fn encoder_args(target: Target, kind: u8) -> Vec<String> {
    let mut args: Vec<&str> = vec!["-an", "-c:v", "libx264", "-pix_fmt", "yuv420p"];
    if target.format.uses_mxhd() {
        args.extend(["-profile:v", "main", "-level:v", "4.1", "-preset", "fast"]);
        args.extend(match kind {
            0 => &["-crf", "18"][..],
            1 => &["-crf", "18", "-tune", "animation"],
            _ => &["-b:v", "4M", "-maxrate", "12M", "-bufsize", "24M"],
        });
    } else {
        args.extend(["-preset", "veryfast", "-crf", "23"]);
    }
    args.extend(["-f", "h264", "-fs"]);
    let mut args: Vec<String> = args.into_iter().map(str::to_owned).collect();
    args.push(MAX_MEDIA_STREAM.to_string());
    args.push("pipe:1".into());
    args
}

/// What the progress fraction is measured against.
enum Expected {
    /// The output length in seconds, when known.
    Seconds(Option<f64>),
    /// The number of output frames, when known.
    Frames(Option<u32>),
}

/// Runs an FFmpeg command that writes a raw H.264 stream to standard
/// output and reports progress from standard error.
fn run_encoder(
    mut command: Command,
    kind: u8,
    target: Target,
    expected: Expected,
    spawn: impl FnOnce(&mut Command) -> io::Result<Child>,
    mut progress: impl FnMut(f32),
) -> Result<Prepared, String> {
    command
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
                && let (Expected::Seconds(Some(duration)), Ok(micros)) =
                    (&expected, value.parse::<f64>())
            {
                progress((micros / (duration * 1_000_000.0)).clamp(0.0, 0.99) as f32);
            } else if let Some(value) = line.strip_prefix("frame=")
                && let Ok(count) = value.trim().parse::<u32>()
            {
                frames = count;
                if let Expected::Frames(Some(total)) = expected {
                    progress((count as f32 / total.max(1) as f32).clamp(0.0, 0.99));
                }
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
    Prepared::from_encoded(kind, target, output.stdout, frames)
}

/// The FFmpeg arguments that draw `shapes_png` over every frame of the raw
/// H.264 stream in `base_file` and encode the result for `target`.
fn bake_args(base_file: &Path, shapes_png: &Path, target: Target, kind: u8) -> Vec<OsString> {
    let fps = target.fps(kind);
    let mut args: Vec<OsString> = [
        "-nostdin",
        "-hide_banner",
        "-protocol_whitelist",
        "file,pipe",
        "-f",
        "h264",
        "-framerate",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    // A raw stream has no timing. Read it at the rate it was encoded with,
    // so the baked media keeps its length.
    args.push(fps.to_string().into());
    args.push("-i".into());
    args.push(base_file.into());
    // One picture. The overlay repeats it until the base stream ends, so
    // every base frame is kept.
    args.extend(["-f", "image2", "-pattern_type", "none", "-i"].map(OsString::from));
    args.push(shapes_png.into());
    args.extend(PROGRESS_ARGS.map(OsString::from));
    args.push("-filter_complex".into());
    args.push(
        format!("[0:v][1:v]overlay=0:0:eof_action=repeat:format=auto,setsar=1,fps={fps}").into(),
    );
    args.extend(encoder_args(target, kind).into_iter().map(OsString::from));
    args
}

/// Draws the shapes in `shapes_png` over `base` and encodes the result for
/// the same display. The PNG has the size of the base media.
pub fn bake(
    base: &Prepared,
    shapes_png: &Path,
    spawn: impl Fn(&mut Command) -> io::Result<Child>,
    progress: impl FnMut(f32),
) -> Result<Prepared, String> {
    let stream = base.stream();
    let folder = crate::settings::media_cache().map_err(|error| error.to_string())?;
    std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
    let base_file = folder.join(format!("{:032x}.bake.h264", super::media::new_id()));
    std::fs::write(&base_file, stream)
        .map_err(|error| format!("Could not prepare the media for shapes. {error}"))?;
    let result = if base.kind() == Kind::Image as u8 {
        bake_still(base, &base_file, shapes_png, spawn, progress)
    } else {
        let mut command =
            Command::new(crate::settings::ffmpeg().map_err(|error| error.to_string())?);
        command.no_window().args(bake_args(
            &base_file,
            shapes_png,
            base.target(),
            base.kind(),
        ));
        run_encoder(
            command,
            base.kind(),
            base.target(),
            Expected::Frames(frame_count(stream)),
            spawn,
            progress,
        )
    };
    let _ = std::fs::remove_file(&base_file);
    result
}

/// Bakes still media: decodes its picture, draws the shapes over it and
/// encodes the result as a new still. FFmpeg filters drop the only frame
/// of a single-frame stream, so the drawing happens here.
fn bake_still(
    base: &Prepared,
    base_file: &Path,
    shapes_png: &Path,
    spawn: impl Fn(&mut Command) -> io::Result<Child>,
    progress: impl FnMut(f32),
) -> Result<Prepared, String> {
    let mut command = Command::new(crate::settings::ffmpeg().map_err(|error| error.to_string())?);
    command
        .no_window()
        .args([
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-protocol_whitelist",
            "file,pipe",
            "-f",
            "h264",
            "-i",
        ])
        .arg(base_file)
        .args([
            "-frames:v",
            "1",
            "-c:v",
            "png",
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
    if !output.status.success() || output.stdout.is_empty() {
        return Err(format!(
            "Could not read the media picture. {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let mut picture = image::load_from_memory_with_format(&output.stdout, image::ImageFormat::Png)
        .map_err(|error| format!("Could not read the media picture. {error}"))?
        .into_rgba8();
    let shapes = image::open(shapes_png)
        .map_err(|error| format!("Could not read the shapes. {error}"))?
        .into_rgba8();
    image::imageops::overlay(&mut picture, &shapes, 0, 0);
    let still = base_file.with_extension("png");
    picture
        .save(&still)
        .map_err(|error| format!("Could not prepare the media for shapes. {error}"))?;
    let target = base.target();
    // The picture already has the display size, so fitting changes nothing.
    let result = encode(
        &still,
        true,
        target,
        Framing::FIT_ON_BLACK,
        Orientation::default(),
        Clip::whole(Some(60.0)),
        |command| spawn(command),
        progress,
    );
    let _ = std::fs::remove_file(&still);
    result
}

/// The number of frames in a raw H.264 stream, counted by the slices that
/// start a picture.
fn frame_count(stream: &[u8]) -> Option<u32> {
    let mut count = 0_u32;
    for window in stream.windows(5) {
        let [0, 0, 1, header, first] = *window else {
            continue;
        };
        // A coded slice (types 1 and 5) whose first macroblock is 0.
        if matches!(header & 0x1F, 1 | 5) && first & 0x80 != 0 {
            count += 1;
        }
    }
    (count > 0).then_some(count)
}

#[cfg(test)]
#[path = "../../tests/unit/render.rs"]
mod tests;
