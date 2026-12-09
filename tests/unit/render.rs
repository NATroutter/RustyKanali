use super::*;
use std::fs;

#[test]
fn orientation_filters() {
    let none = Orientation::default();
    assert_eq!(none.filter(), None);
    assert_eq!(
        none.flip_horizontal()
            .rotate_left()
            .rotate_right()
            .rotate_right()
            .rotate_left()
            .filter(),
        Some("hflip".into())
    );
    assert_eq!(none.rotate_right().filter(), Some("transpose=1".into()));
    assert_eq!(
        none.rotate_right().rotate_right().filter(),
        Some("hflip,vflip".into())
    );
    assert_eq!(none.rotate_left().filter(), Some("transpose=2".into()));
    let mirrored_three = Orientation {
        turns: 3,
        mirrored: true,
    };
    assert_eq!(mirrored_three.filter(), Some("hflip,transpose=2".into()));
}

/// A 3 by 2 picture whose pixels all differ.
fn picture() -> image::RgbaImage {
    image::RgbaImage::from_fn(3, 2, |x, y| {
        image::Rgba([x as u8 * 40, y as u8 * 90, 7, 255])
    })
}

#[test]
fn buttons_act_on_the_picture() {
    use image::imageops;
    let picture = picture();
    for turns in 0..4 {
        for mirrored in [false, true] {
            let state = Orientation { turns, mirrored };
            let shown = state.apply(&picture);
            assert_eq!(
                state.rotate_right().apply(&picture),
                imageops::rotate90(&shown),
                "{state:?} right"
            );
            assert_eq!(
                state.rotate_left().apply(&picture),
                imageops::rotate270(&shown),
                "{state:?} left"
            );
            assert_eq!(
                state.flip_horizontal().apply(&picture),
                imageops::flip_horizontal(&shown),
                "{state:?} horizontal"
            );
            assert_eq!(
                state.flip_vertical().apply(&picture),
                imageops::flip_vertical(&shown),
                "{state:?} vertical"
            );
            assert_eq!(state.swaps_sides(), shown.width() == 2, "{state:?} sides");
        }
    }
}

#[test]
fn four_turns_return_home() {
    let start = Orientation::default().flip_vertical();
    let back = start
        .rotate_right()
        .rotate_right()
        .rotate_right()
        .rotate_right();
    assert_eq!(back, start);
    assert_eq!(
        Orientation::default().flip_horizontal().flip_horizontal(),
        Orientation::default()
    );
}

#[test]
#[ignore = "requires FFmpeg with libx264"]
fn crop_preview_and_split_encode_use_the_selected_source_area() {
    let folder = std::env::temp_dir().join(format!(
        "rustykanali-render-{:032x}",
        super::super::media::new_id()
    ));
    fs::create_dir(&folder).unwrap();
    let fixture = folder.join("split colors.mp4");
    let ffmpeg = crate::settings::ffmpeg().unwrap();
    let result = Command::new(&ffmpeg)
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=red:s=320x320:d=1[left];color=blue:s=320x320:d=1[right];[left][right]hstack",
            "-c:v",
            "libx264",
        ])
        .arg(&fixture)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );

    let preview = preview(&fixture, Command::spawn).unwrap();
    assert_eq!(preview.image.dimensions(), (960, 480));
    assert_eq!(preview.duration, Some(1.0));
    let crop = Crop {
        left: 5_000,
        top: 0,
        right: 10_000,
        bottom: 10_000,
    };
    let mut progress = Vec::new();
    let media = encode(
        &fixture,
        false,
        Target::HALF,
        Framing::Crop(crop),
        Orientation::default(),
        Clip::whole(preview.duration),
        Command::spawn,
        |fraction| progress.push(fraction),
    )
    .unwrap();
    assert!(progress.iter().any(|fraction| *fraction > 0.0));
    let stream = folder.join("cropped.h264");
    fs::write(&stream, media.wire().1).unwrap();
    let output = Command::new(ffmpeg)
        .args(["-v", "error", "-i"])
        .arg(&stream)
        .args([
            "-frames:v",
            "1",
            "-f",
            "image2pipe",
            "-c:v",
            "png",
            "pipe:1",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let frame = image::load_from_memory_with_format(&output.stdout, image::ImageFormat::Png)
        .unwrap()
        .to_rgb8();
    assert_eq!(frame.dimensions(), (1120, 1080));
    let [red, _, blue] = frame.get_pixel(10, 10).0;
    assert!(blue > 200 && red < 30);

    use super::super::media::Format;
    let still = folder.join("still.png");
    fs::write(&still, &output.stdout).unwrap();
    for (format, half, source, width, height) in [
        (Format::Stage, true, &fixture, 720, 720),
        (Format::Stage, false, &fixture, 1440, 720),
        (Format::Holo, false, &still, 640, 480),
        (Format::Turris, false, &fixture, 1280, 720),
    ] {
        let target = Target::new(format, half).unwrap();
        let media = encode(
            source,
            false,
            target,
            Framing::FIT_ON_BLACK,
            Orientation::default(),
            Clip::default(),
            Command::spawn,
            |_| {},
        )
        .unwrap();
        let (_, wrapped) = media.wire();
        let metadata_len = u32::from_le_bytes(wrapped[..4].try_into().unwrap()) as usize;
        fs::write(&stream, &wrapped[4 + metadata_len..]).unwrap();
        let output = Command::new(crate::settings::ffmpeg().unwrap())
            .args(["-v", "error", "-i"])
            .arg(&stream)
            .args([
                "-frames:v",
                "1",
                "-f",
                "image2pipe",
                "-c:v",
                "png",
                "pipe:1",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{format:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let image =
            image::load_from_memory_with_format(&output.stdout, image::ImageFormat::Png).unwrap();
        assert_eq!((image.width(), image.height()), (width, height));
    }
    // Trimming keeps only the chosen second of a three second video.
    let long = folder.join("three seconds.mp4");
    let result = Command::new(crate::settings::ffmpeg().unwrap())
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=s=320x240:d=3:r=30",
            "-c:v",
            "libx264",
        ])
        .arg(&long)
        .output()
        .unwrap();
    assert!(result.status.success());
    let at = super::frame(&long, 2.5, Command::spawn).unwrap();
    assert_eq!(
        at.dimensions(),
        super::preview(&long, Command::spawn)
            .unwrap()
            .image
            .dimensions()
    );
    let clip = Clip {
        start: 1.0,
        end: Some(2.0),
        duration: Some(3.0),
    };
    assert_eq!(clip.length(), Some(1.0));
    let trimmed = encode(
        &long,
        false,
        Target::FULL,
        Framing::FIT_ON_BLACK,
        Orientation::default(),
        clip,
        Command::spawn,
        |_| {},
    )
    .unwrap();
    fs::write(&stream, trimmed.wire().1).unwrap();
    let packets = Command::new(crate::settings::ffmpeg().unwrap())
        .args(["-v", "error", "-i"])
        .arg(&stream)
        .args(["-c", "copy", "-f", "framecrc", "-"])
        .output()
        .unwrap();
    let count = String::from_utf8_lossy(&packets.stdout)
        .lines()
        .filter(|line| !line.starts_with('#'))
        .count();
    assert_eq!(count, 30);
    fs::remove_file(long).unwrap();
    fs::remove_file(still).unwrap();
    fs::remove_file(fixture).unwrap();
    fs::remove_file(stream).unwrap();
    fs::remove_dir(folder).unwrap();
}

#[test]
#[ignore = "requires FFmpeg with libx264"]
fn bake_draws_shapes_and_keeps_length() {
    use crate::overlay::model::tests::shape;
    use crate::overlay::model::{Fill, Rect, Rgb, ShapeKind};
    use crate::playback::media::Format;

    let folder = std::env::temp_dir().join(format!(
        "rustykanali-bake-{:032x}",
        super::super::media::new_id()
    ));
    fs::create_dir(&folder).unwrap();
    let ffmpeg = crate::settings::ffmpeg().unwrap();
    let make = |name: &str, source: &str, extra: &[&str]| {
        let path = folder.join(name);
        let result = Command::new(&ffmpeg)
            .args(["-v", "error", "-f", "lavfi", "-i", source])
            .args(extra)
            .arg(&path)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        path
    };
    let video = make("blue.mp4", "color=blue:s=640x360:d=3", &["-c:v", "libx264"]);
    let still = make("blue.png", "color=blue:s=640x360", &["-frames:v", "1"]);
    let first_frame = |media: &Prepared| {
        let stream = folder.join("frame.h264");
        fs::write(&stream, media.stream()).unwrap();
        let output = Command::new(&ffmpeg)
            .args(["-v", "error", "-f", "h264", "-i"])
            .arg(&stream)
            .args([
                "-frames:v",
                "1",
                "-f",
                "image2pipe",
                "-c:v",
                "png",
                "pipe:1",
            ])
            .output()
            .unwrap();
        fs::remove_file(stream).unwrap();
        image::load_from_memory_with_format(&output.stdout, image::ImageFormat::Png)
            .unwrap()
            .to_rgb8()
    };

    for (source, format) in [(&video, Format::Panorama), (&still, Format::Holo)] {
        let target = Target::new(format, false).unwrap();
        let base = encode(
            source,
            false,
            target,
            Framing::FIT_ON_BLACK,
            Orientation::default(),
            Clip::whole(Some(3.0)),
            Command::spawn,
            |_| {},
        )
        .unwrap();
        let (width, height) = format.dimensions();
        let mut red = shape(
            1,
            ShapeKind::Rectangle { corner_radius: 0 },
            Fill::Solid {
                color: Rgb(0xFF0000),
                opacity: 100,
            },
        );
        red.rect = Rect {
            x: 0,
            y: 0,
            width: 200,
            height: 200,
        };
        let png = folder.join("shapes.png");
        let picture = crate::overlay::shapes::render(&[red], width, height);
        fs::write(&png, crate::overlay::shapes::to_png(&picture)).unwrap();
        let mut progress = Vec::new();
        let baked = bake(&base, &png, Command::spawn, |fraction| {
            progress.push(fraction)
        })
        .unwrap();
        fs::remove_file(png).unwrap();

        assert_eq!(baked.kind(), base.kind());
        assert_eq!(
            frame_count(baked.stream()),
            frame_count(base.stream()),
            "{format:?}"
        );
        let frame = first_frame(&baked);
        assert_eq!(frame.dimensions(), (width, height));
        let [r, g, b] = frame.get_pixel(100, 100).0;
        assert!(
            r > 200 && g < 60 && b < 60,
            "{format:?} shape pixel {r} {g} {b}"
        );
        let [r, _, b] = frame.get_pixel(width / 2, height / 2).0;
        assert!(b > 200 && r < 60, "{format:?} media pixel {r} {b}");
        if format == Format::Panorama {
            assert!(progress.iter().any(|fraction| *fraction > 0.0));
        }
    }
    fs::remove_dir_all(folder).unwrap();
}

fn joined(args: &[std::ffi::OsString]) -> String {
    args.iter()
        .map(|arg| arg.to_string_lossy())
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn bake_args_contain_overlay_filter() {
    let args = joined(&bake_args(
        Path::new("base.h264"),
        Path::new("shapes.png"),
        Target::FULL,
        2,
    ));
    assert!(
        args.contains("-f h264 -framerate 30 -i base.h264"),
        "{args}"
    );
    assert!(args.contains("-pattern_type none -i shapes.png"), "{args}");
    assert!(
        args.contains(
            "-filter_complex [0:v][1:v]overlay=0:0:eof_action=repeat:format=auto,setsar=1,fps=30"
        ),
        "{args}"
    );
    assert!(args.contains("-c:v libx264"), "{args}");
    assert!(args.ends_with("pipe:1"), "{args}");
    assert!(!args.contains("-frames:v"), "{args}");
}

#[test]
fn bake_args_keep_the_display_frame_rate_and_kind() {
    let holo = Target::new(crate::playback::media::Format::Holo, false).unwrap();
    let gif = joined(&bake_args(Path::new("b"), Path::new("s.png"), holo, 1));
    assert!(gif.contains("-framerate 60 -i b"), "{gif}");
    assert!(gif.contains("fps=60"), "{gif}");
    assert!(gif.contains("-tune animation"), "{gif}");
    let video = joined(&bake_args(Path::new("b"), Path::new("s.png"), holo, 2));
    assert!(video.contains("-b:v 4M"), "{video}");
    assert!(!video.contains("-frames:v"), "{video}");
}
