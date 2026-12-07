use std::fs::File;

use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
use windows_sys::Win32::System::Pipes::{CreateNamedPipeW, PIPE_TYPE_BYTE, PIPE_WAIT};

use super::*;
use crate::playback::protocol::{put_integer, put_message, request};

fn model(product_id: &str) -> &'static Model {
    super::super::model(product_id).expect("a supported product ID")
}

#[test]
fn usb_identity_requires_the_matching_device_product_and_transaction() {
    for (id, product) in [
        ("1011", "PANO"),
        ("1021", "PASE"),
        ("1031", "PAWB"),
        ("1041", "Stage"),
        ("1051", "Tryx Holo"),
        ("1061", "PANORAMA SE"),
        ("1071", "PASEV2"),
        ("10a1", "PANORAMA WB"),
        ("10b1", "PANORAMA"),
        ("2011", "TURRIS 620"),
    ] {
        let mut info = Vec::new();
        put_message(&mut info, 4, product.as_bytes());
        let frame = request(1, 21, 500, &info);
        assert!(
            verify_device_reply(model(id), 21, &frame[8..])
                .unwrap()
                .is_some(),
            "{id}"
        );
        assert!(
            verify_device_reply(model(id), 22, &frame[8..])
                .unwrap()
                .is_none()
        );
    }

    for info in [
        b"\x22\x04PANO".as_slice(),
        b"\x22\x01X",
        b"\x22\x04PASE\x22\x04PASE",
        b"\x1a\x01X",
    ] {
        let frame = request(1, 21, 500, info);
        assert!(verify_device_reply(model("1021"), 21, &frame[8..]).is_err());
    }
}

#[test]
fn system_identity_requires_the_matching_product_and_screen_size() {
    let response = |product: &str, width, height| {
        let mut size = Vec::new();
        put_integer(&mut size, 1, width);
        put_integer(&mut size, 2, height);
        let mut system = Vec::new();
        put_message(&mut system, 1, product.as_bytes());
        put_message(&mut system, 12, &size);
        request(1, 21, 502, &system)
    };
    let frame = response("STAGE", 1440, 720);
    assert!(
        verify_system_reply(model("1041"), 21, &frame[8..])
            .unwrap()
            .is_some()
    );
    assert!(
        verify_system_reply(model("1041"), 22, &frame[8..])
            .unwrap()
            .is_none()
    );
    assert!(verify_system_reply(model("1051"), 21, &frame[8..]).is_err());
    let frame = response("STAGE", 640, 480);
    assert!(verify_system_reply(model("1041"), 21, &frame[8..]).is_err());
}

#[test]
fn candidate_selection_skips_failures_and_rejects_multiple_verified_displays() {
    assert_eq!(
        unique_verified([Err("timed out".into()), Ok(1), Err("wrong product".into())].into_iter()),
        Ok(1)
    );
    let ambiguous = unique_verified([Ok(1), Ok(2)].into_iter()).unwrap_err();
    assert!(ambiguous.message().contains("More than one TRYX display"));
    assert_eq!(
        unique_verified::<u8>([Err("USB identity mismatch".into())].into_iter()),
        Err("USB identity mismatch".into())
    );
}

/// A session on a named pipe. The returned file is the display's end.
fn fake_display(name: &str) -> (File, Session) {
    let pipe = format!(
        r"\\.\pipe\RustyKanali.UsbTest.{name}.{}",
        std::process::id()
    );
    let path: Vec<u16> = pipe.encode_utf16().chain([0]).collect();
    let device = unsafe {
        CreateNamedPipeW(
            path.as_ptr(),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_BYTE | PIPE_WAIT,
            1,
            64 * 1024,
            64 * 1024,
            0,
            ptr::null(),
        )
    };
    assert_ne!(
        device,
        INVALID_HANDLE_VALUE,
        "{}",
        io::Error::last_os_error()
    );
    let device = unsafe { File::from_raw_handle(device) };
    // The same access and flags as a real display.
    let handle = unsafe {
        CreateFileW(
            path.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED,
            ptr::null_mut(),
        )
    };
    assert_ne!(
        handle,
        INVALID_HANDLE_VALUE,
        "{}",
        io::Error::last_os_error()
    );
    let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
    let session = Session::attach(handle, model("1021"), String::new()).unwrap();
    (device, session)
}

fn device_info_frame(track: u64) -> Vec<u8> {
    let mut info = Vec::new();
    put_message(&mut info, 4, b"PASE");
    request(1, track, 500, &info)
}

#[test]
fn the_link_keeps_reading_while_no_request_is_running() {
    use std::io::Write;

    let (mut device, session) = fake_display("Idle");
    // Nothing on the host side is waiting for this frame. The reader must
    // still collect it, which proves a read stays pending between requests.
    device.write_all(&request(0, 0, 410, b"\x08\x00")).unwrap();
    let frame = session
        .frames
        .recv_timeout(Duration::from_secs(2))
        .expect("the reader collected the idle frame")
        .unwrap();
    assert_eq!(frame, request(0, 0, 410, b"\x08\x00")[8..]);
}

#[test]
fn exchanges_skip_unrelated_frames_and_match_their_own_transaction() {
    use std::io::Write;

    let (mut device, mut session) = fake_display("Exchange");
    let mut stream = device_info_frame(5);
    stream.extend(device_info_frame(21));
    device.write_all(&stream).unwrap();
    let info = session
        .exchange(Query::DeviceInfo.request(21), |payload| {
            verify_device_reply(model("1021"), 21, payload)
        })
        .unwrap();
    assert_eq!(info.product(), "PASE");
    assert!(
        session
            .exchange_optional(
                Query::DeviceInfo.request(22),
                Duration::from_millis(50),
                |payload| verify_device_reply(model("1021"), 22, payload)
            )
            .unwrap()
            .is_none()
    );
}

#[test]
fn a_lost_link_fails_the_request_without_waiting_for_its_deadline() {
    let (device, mut session) = fake_display("Lost");
    drop(device);
    let started = Instant::now();
    let error = session
        .exchange_optional(
            Query::DeviceInfo.request(21),
            Duration::from_secs(5),
            |payload| verify_device_reply(model("1021"), 21, payload),
        )
        .unwrap_err();
    assert!(started.elapsed() < Duration::from_secs(2), "{error}");
}

#[test]
fn closing_a_session_stops_its_reader_promptly() {
    let (_device, session) = fake_display("Close");
    let started = Instant::now();
    drop(session);
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn frames_are_reassembled_across_and_within_reads() {
    let first = request(1, 21, 500, b"\x22\x04PASE");
    let second = request(0, 0, 410, b"\x08\x00");
    let mut stream = first.clone();
    stream.extend(&second);
    let mut frames = FrameReader::default();
    let (head, tail) = stream.split_at(5);
    assert!(frames.push(head).unwrap().is_empty());
    assert_eq!(
        frames.push(tail).unwrap(),
        [first[8..].to_vec(), second[8..].to_vec()]
    );
    assert!(
        FrameReader::default()
            .push(b"NOPE\x01\x00\x00\x00\x00")
            .is_err()
    );
    let oversized = [b"TRYX".as_slice(), &(MAX_PAYLOAD as u32 + 1).to_le_bytes()].concat();
    assert!(FrameReader::default().push(&oversized).is_err());
}

#[test]
fn empty_reads_back_off_to_a_bounded_interval() {
    let mut delay = EMPTY_READ_MIN;
    let mut seen = Vec::new();
    for _ in 0..6 {
        seen.push(delay.as_millis());
        delay = next_empty_read_delay(delay);
    }
    assert_eq!(seen, [20, 40, 80, 160, 200, 200]);
}
