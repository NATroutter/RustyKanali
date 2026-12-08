use super::*;
use std::fs;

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
