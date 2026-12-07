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
