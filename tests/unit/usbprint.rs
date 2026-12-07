use super::*;
use crate::playback::protocol::{put_integer, put_message, request};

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
            verify_device_reply(id, 21, &frame[8..]).unwrap().is_some(),
            "{id}"
        );
        assert!(verify_device_reply(id, 22, &frame[8..]).unwrap().is_none());
    }

    for info in [
        b"\x22\x04PANO".as_slice(),
        b"\x22\x01X",
        b"\x22\x04PASE\x22\x04PASE",
        b"\x1a\x01X",
    ] {
        let frame = request(1, 21, 500, info);
        assert!(verify_device_reply("1021", 21, &frame[8..]).is_err());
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
        verify_system_reply("1041", Format::Stage, 21, &frame[8..])
            .unwrap()
            .is_some()
    );
    assert!(
        verify_system_reply("1041", Format::Stage, 22, &frame[8..])
            .unwrap()
            .is_none()
    );
    assert!(verify_system_reply("1051", Format::Holo, 21, &frame[8..]).is_err());
    let frame = response("STAGE", 640, 480);
    assert!(verify_system_reply("1041", Format::Stage, 21, &frame[8..]).is_err());
}

#[test]
fn candidate_selection_skips_failures_and_rejects_multiple_verified_displays() {
    assert_eq!(
        unique_verified([Err("timed out".into()), Ok(1), Err("wrong product".into())].into_iter()),
        Ok(1)
    );
    let ambiguous = unique_verified([Ok(1), Ok(2)].into_iter()).unwrap_err();
    assert!(ambiguous.contains("More than one TRYX display"));
    assert_eq!(
        unique_verified::<u8>([Err("USB identity mismatch".into())].into_iter()),
        Err("USB identity mismatch".into())
    );
}

#[test]
fn panorama_read_stays_armed_between_requests_and_keepalive() {
    use std::io::Write;

    let pipe = format!(r"\\.\pipe\RustyKanali.UsbReadTest.{}", std::process::id());
    let mut device = super::super::service::server(&pipe).unwrap();
    let path: Vec<u16> = pipe.encode_utf16().chain([0]).collect();
    let handle = unsafe {
        CreateFileW(
            path.as_ptr(),
            0x0010_0083,
            0,
            ptr::null(),
            3,
            0x4011_0000, // Overlapped I/O with security identification.
            ptr::null_mut(),
        )
    };
    assert_ne!(handle as isize, -1, "{}", io::Error::last_os_error());
    let mut session = Session {
        device: Arc::new(unsafe { OwnedHandle::from_raw_handle(handle) }),
        input: None,
        buffer: Vec::new(),
        track: 21,
        id: "1021",
        key: String::new(),
        format: Format::Panorama,
        info: DeviceInfo::default(),
        ping: None,
    };
    let mut info = Vec::new();
    put_message(&mut info, 4, b"PASE");
    device.write_all(&request(1, 21, 500, &info)).unwrap();
    assert!(
        session
            .exchange(
                Query::DeviceInfo.request(21),
                |payload| verify_device_reply("1021", 21, payload)
            )
            .is_ok()
    );
    let armed = |session: &Session| {
        let input = session.input.as_ref().unwrap();
        assert!(input.pending);
        input._event.as_raw_handle()
    };
    let input_event = armed(&session);
    session.keepalive(None, 0, || true, || {}).unwrap();
    assert_eq!(armed(&session), input_event);
    assert!(
        session
            .exchange_optional(
                Query::DeviceInfo.request(22),
                Duration::from_millis(30),
                |payload| { verify_device_reply("1021", 22, payload) }
            )
            .unwrap()
            .is_none()
    );
    assert_eq!(armed(&session), input_event);
}
