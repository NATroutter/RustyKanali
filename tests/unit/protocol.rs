use super::*;

#[test]
fn device_info_is_correlated_to_its_request() {
    let frame = request(1, 42, 500, b"\x22\x04PASE");
    assert_eq!(&frame[..4], b"TRYX");
    assert_eq!(
        u32::from_le_bytes(frame[4..8].try_into().unwrap()) as usize,
        frame.len() - 8
    );
    assert_eq!(
        Query::DeviceInfo
            .response(&frame[8..], 42)
            .unwrap()
            .unwrap(),
        ["Product: \"PASE\""]
    );
    assert!(
        Query::DeviceInfo
            .response(&frame[8..], 43)
            .unwrap()
            .is_none()
    );
    assert!(Query::FileList.response(&frame[8..], 42).is_err());
}

/// A reply to an overlay layout, shaped like the firmware's.
fn overlay_reply(track: u64, code: u64, with_ack: bool) -> Vec<u8> {
    let mut header = Vec::new();
    put_integer(&mut header, 1, 1);
    put_integer(&mut header, 2, track);
    let mut error = Vec::new();
    put_integer(&mut error, 1, code);
    put_message(&mut error, 2, b"missing font label skipped");
    let mut payload = Vec::new();
    put_message(&mut payload, 1, &header);
    put_message(&mut payload, 2, &error);
    if with_ack {
        put_message(&mut payload, command::reply(command::WRITE_CONFIG), &[]);
    }
    payload
}

#[test]
fn periodic_response_accepts_overlay_font_warning() {
    assert!(check_periodic_response(&overlay_reply(5, MISSING_FONT, true)).unwrap());
}

#[test]
fn periodic_response_still_rejects_other_errors() {
    assert!(!check_periodic_response(&overlay_reply(5, 2, true)).unwrap());
    // Code 1 counts as a font warning only on an overlay reply.
    assert!(!check_periodic_response(&overlay_reply(5, MISSING_FONT, false)).unwrap());
}

#[test]
fn malformed_catalog_entries_are_rejected() {
    let mut entry = Vec::new();
    put_message(&mut entry, 1, b"/userdata/user/sample.h264");
    put_integer(&mut entry, 3, 153_844);
    let mut body = Vec::new();
    put_message(&mut body, 1, &entry);
    let entries = catalog(&body).unwrap();
    assert_eq!(entries[0].size, 153_844);
    assert!(!entries[0].preset && !entries[0].read_only);
    assert!(catalog(&body[..body.len() - 1]).is_err());
    assert!(catalog(b"\x0a\x00").is_err());
}

#[test]
fn device_rejection_is_reported_for_a_matching_track() {
    let mut frame = request(1, 17, 500, b"\x22\x04PASE");
    put_message(&mut frame, 2, b"\x08\x02\x12\x04busy");
    let error = Query::DeviceInfo.response(&frame[8..], 17).unwrap_err();
    assert!(error.contains("code 2") && error.contains("busy"));
    assert!(!check_periodic_response(&frame[8..]).unwrap());
    assert!(
        Query::DeviceInfo
            .response(&frame[8..], 18)
            .unwrap()
            .is_none()
    );
}
