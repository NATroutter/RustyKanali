use super::*;

#[test]
fn split_selection_preserves_display_config_and_verifies_side_order() {
    let mut work = Vec::new();
    put_message(&mut work, 3, b"previous.h264");
    let mut display = Vec::new();
    put_integer(&mut display, 1, 1);
    put_integer(&mut display, 2, 70);
    put_integer(&mut display, 5, 180);
    let mut config = Vec::new();
    put_message(&mut config, 3, &work);
    put_message(&mut config, 5, &display);

    let split = Layout::Split("left.h264".into(), "right.h264".into());
    let updated = select_media(&config, &split).unwrap();
    assert_eq!(brightness(&updated).unwrap(), 70);
    verify_selection(&updated, &split).unwrap();
    assert!(
        verify_selection(
            &updated,
            &Layout::Split("right.h264".into(), "left.h264".into())
        )
        .is_err()
    );

    let adjusted = brightness_config(&updated, 25).unwrap();
    assert_eq!(brightness(&adjusted).unwrap(), 25);
    verify_selection(&adjusted, &split).unwrap();
    let mut retained = Vec::new();
    fields(&adjusted, |field, value| {
        if field == 5 {
            fields(value.bytes()?, |field, value| {
                retained.push((field, value.integer()?));
                Ok(())
            })?;
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(retained, [(1, 1), (5, 180), (2, 25)]);

    let full = Layout::Full("new-full.h264".into());
    let updated = select_media(&adjusted, &full).unwrap();
    verify_selection(&updated, &full).unwrap();
    assert_eq!(brightness(&updated).unwrap(), 25);
}

#[test]
fn prepared_split_layout_round_trips_with_stable_names() {
    let left = Prepared::from_cache(123, 0, Target::HALF, vec![0, 0, 1, 4]).unwrap();
    let right = Prepared::from_cache(456, 2, Target::HALF, vec![0, 0, 0, 1, 5]).unwrap();
    let original = Layout::Split(left, right);
    let mut wire = Vec::new();
    original.write_wire(&mut wire).unwrap();
    assert_eq!(original.wire_len(), wire.len());
    let round_trip = Layout::read_wire(wire.as_slice(), 2, wire.len()).unwrap();
    for (before, after) in original.items().zip(round_trip.items()) {
        assert_eq!(before.name(), after.name());
        assert!(after.name().ends_with(".h264_1120x1080"));
        assert_eq!(before.wire(), after.wire());
    }
    assert!(Layout::read_wire(wire.as_slice(), 1, wire.len()).is_err());
    assert!(Layout::read_wire(&wire[..wire.len() - 1], 2, wire.len()).is_err());
}

#[test]
fn mxhd_layouts_keep_the_display_format_and_reject_mismatched_metadata() {
    let raw = vec![0, 0, 0, 1, 5];
    for (format, half, width, height) in [
        (Format::Stage, true, 720, 720),
        (Format::Stage, false, 1440, 720),
        (Format::Holo, false, 640, 480),
        (Format::Turris, false, 1280, 720),
    ] {
        let target = Target::new(format, half).unwrap();
        let media = Prepared::from_encoded(2, target, raw.clone(), 60).unwrap();
        let (kind, bytes) = media.wire();
        assert!(media.name().ends_with(&format!(".h264_{width}x{height}")));
        assert_eq!(Target::decode(kind, half), Some((target, 2)));
        assert!(
            Prepared::from_cache(
                1,
                2,
                Target::new(Format::Holo, false).unwrap(),
                bytes.to_vec()
            )
            .is_ok()
                == (format == Format::Holo)
        );
        let layout = if half {
            let other = Prepared::from_encoded(0, target, raw.clone(), 1).unwrap();
            Layout::Split(media, other)
        } else {
            Layout::Full(media)
        };
        let mut wire = Vec::new();
        layout.write_wire(&mut wire).unwrap();
        let decoded =
            Layout::read_wire(wire.as_slice(), if half { 2 } else { 1 }, wire.len()).unwrap();
        assert!(decoded.items().all(|item| item.target == target));
    }
    assert!(Target::new(Format::Holo, true).is_none());
    assert!(Target::new(Format::Turris, true).is_none());
}

#[test]
fn turris_config_uses_device_defaults_and_preserves_existing_sections() {
    let mut system = Vec::new();
    put_message(&mut system, 2, b"device-poweron.mp4.h264");
    let mut config = Vec::new();
    put_message(&mut config, 2, b"\x12\x03old");
    put_message(&mut config, 6, b"\x08\x01");
    let updated = complete_turris_config(&config, &system).unwrap();
    let mut read = [None; 7];
    fields(&updated, |field, value| {
        read[field as usize] = Some(value.bytes()?);
        Ok(())
    })
    .unwrap();
    let mut power_on = Vec::new();
    put_message(&mut power_on, 1, b"device-poweron.mp4.h264");
    assert_eq!(read[1], Some(power_on.as_slice()));
    assert_eq!(read[2], Some(b"\x12\x03old".as_slice()));
    assert_eq!(read[3], Some(b"".as_slice()));
    assert_eq!(read[6], Some(b"\x08\x01".as_slice()));
    assert_eq!(brightness(&updated).unwrap(), 100);
}
