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
    let left = Prepared::from_cache(123, 0, Target::Half, vec![0, 0, 1, 4]).unwrap();
    let right = Prepared::from_cache(456, 2, Target::Half, vec![0, 0, 0, 1, 5]).unwrap();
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
