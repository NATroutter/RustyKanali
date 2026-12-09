use super::*;

#[test]
fn recent_split_profile_contains_both_cached_sides_in_order() {
    let directory =
        std::env::temp_dir().join(format!("rustykanali-profile-{:032x}", media::new_id()));
    fs::create_dir(&directory).unwrap();
    for (id, name) in [(1_u128, "Left"), (2, "Right")] {
        let mut file = File::create(directory.join(format!("{id:032x}.media"))).unwrap();
        file.write_all(&[b'R', b'K', b'M', 1, 0, 1]).unwrap();
        file.write_all(&(name.len() as u16).to_le_bytes()).unwrap();
        file.write_all(&0_u32.to_le_bytes()).unwrap();
        file.write_all(name.as_bytes()).unwrap();
        file.write_all(&[0, 0, 1, 1]).unwrap();
    }

    assert!(recent_at(&directory).is_empty());
    remember_split_at(&directory, 1, 2).unwrap();
    remember_split_at(&directory, 1, 2).unwrap();
    let records = recent_at(&directory);
    let [(_, Layout::Split(left, right), marker)] = records.as_slice() else {
        panic!("expected one saved split preset");
    };
    assert_eq!((left.name.as_str(), right.name.as_str()), ("Left", "Right"));
    fs::remove_file(directory.join(format!("{:032x}.media", 2_u128))).unwrap();
    assert!(
        recent_at(&directory).is_empty(),
        "A partial preset must stay out of recents."
    );
    fs::remove_file(directory.join(format!("{:032x}.media", 1_u128))).unwrap();
    fs::remove_file(marker).unwrap();
    fs::remove_dir(directory).unwrap();
}

/// A record for `id` in `directory`, half screen when `half`.
fn write_media(directory: &Path, id: u128, name: &str, half: bool) {
    let mut file = File::create(directory.join(format!("{id:032x}.media"))).unwrap();
    file.write_all(&[b'R', b'K', b'M', 1, 0, u8::from(half)])
        .unwrap();
    file.write_all(&(name.len() as u16).to_le_bytes()).unwrap();
    file.write_all(&0_u32.to_le_bytes()).unwrap();
    file.write_all(name.as_bytes()).unwrap();
    file.write_all(&[0, 0, 1, 1]).unwrap();
}

fn scratch(name: &str) -> PathBuf {
    let directory =
        std::env::temp_dir().join(format!("rustykanali-{name}-{:032x}", media::new_id()));
    fs::create_dir(&directory).unwrap();
    directory
}

#[test]
fn removing_a_full_tile_deletes_its_record() {
    let directory = scratch("remove-full");
    write_media(&directory, 1, "First", false);
    write_media(&directory, 2, "Second", false);
    let records = recent_at(&directory);
    let first = records
        .iter()
        .find_map(|(_, layout, _)| match layout {
            Layout::Full(item) if item.id == 1 => Some(layout.clone()),
            _ => None,
        })
        .unwrap();
    remove_at(&directory, &first).unwrap();
    assert!(!directory.join(format!("{:032x}.media", 1_u128)).exists());
    let left: Vec<u128> = recent_at(&directory)
        .iter()
        .flat_map(|(_, layout, _)| layout.items().map(|item| item.id).collect::<Vec<_>>())
        .collect();
    assert_eq!(left, [2]);
    // Removing it again finds nothing and is fine.
    remove_at(&directory, &first).unwrap();
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn removing_a_split_tile_keeps_halves_another_split_uses() {
    let directory = scratch("remove-split");
    for (id, name) in [(1_u128, "Shared"), (2, "Only"), (3, "Other")] {
        write_media(&directory, id, name, true);
    }
    remember_split_at(&directory, 1, 2).unwrap();
    remember_split_at(&directory, 1, 3).unwrap();
    let records = recent_at(&directory);
    let pair = records
        .iter()
        .find_map(|(_, layout, _)| match layout {
            Layout::Split(left, right) if (left.id, right.id) == (1, 2) => Some(layout.clone()),
            _ => None,
        })
        .unwrap();
    remove_at(&directory, &pair).unwrap();
    let file = |name: String| directory.join(name);
    assert!(!file(format!("{:032x}-{:032x}.split", 1_u128, 2_u128)).exists());
    assert!(
        !file(format!("{:032x}.media", 2_u128)).exists(),
        "only this split used it"
    );
    assert!(
        file(format!("{:032x}.media", 1_u128)).exists(),
        "split 1-3 still uses it"
    );
    let remaining = recent_at(&directory);
    let [(_, Layout::Split(left, right), _)] = remaining.as_slice() else {
        panic!("expected split 1-3 to stay");
    };
    assert_eq!((left.id, right.id), (1, 3));
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn bake_id_changes_with_shapes() {
    assert_eq!(bake_id(1, 10), bake_id(1, 10));
    assert_ne!(bake_id(1, 10), bake_id(1, 11));
}

#[test]
fn bake_id_changes_with_base() {
    assert_ne!(bake_id(1, 10), bake_id(2, 10));
    assert_ne!(bake_id(1, 10), 1);
}

#[test]
fn baked_media_on_the_display_maps_back_to_its_source() {
    let directory =
        std::env::temp_dir().join(format!("rustykanali-source-{:032x}", media::new_id()));
    fs::create_dir(&directory).unwrap();
    for (id, name) in [(1_u128, "First"), (2, "Second")] {
        let mut file = File::create(directory.join(format!("{id:032x}.media"))).unwrap();
        file.write_all(&[b'R', b'K', b'M', 1, 0, 0]).unwrap();
        file.write_all(&(name.len() as u16).to_le_bytes()).unwrap();
        file.write_all(&0_u32.to_le_bytes()).unwrap();
        file.write_all(name.as_bytes()).unwrap();
        file.write_all(&[0, 0, 1, 1]).unwrap();
    }

    let found = find_shown_at(&directory, bake_id(2, 10), Some(10)).unwrap();
    assert_eq!((found.id, found.name.as_str()), (2, "Second"));
    assert_eq!(find_shown_at(&directory, 1, Some(10)).unwrap().id, 1);
    assert!(find_shown_at(&directory, bake_id(2, 10), Some(11)).is_none());
    assert!(find_shown_at(&directory, bake_id(2, 10), None).is_none());
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn baked_files_are_not_recent() {
    let directory =
        std::env::temp_dir().join(format!("rustykanali-baked-{:032x}", media::new_id()));
    fs::create_dir(&directory).unwrap();
    let mut file = File::create(directory.join(format!("{:032x}.media", 1_u128))).unwrap();
    file.write_all(&[b'R', b'K', b'M', 1, 0, 0]).unwrap();
    file.write_all(&4_u16.to_le_bytes()).unwrap();
    file.write_all(&0_u32.to_le_bytes()).unwrap();
    file.write_all(b"Full").unwrap();
    file.write_all(&[0, 0, 1, 1]).unwrap();
    drop(file);
    let baked = Prepared::new(0, Target::FULL, vec![0, 0, 0, 1, 0x65, 0x88]).unwrap();
    let id = bake_id(1, 10);
    stage_baked_at(&directory, id, &baked).unwrap();

    assert_eq!(recent_at(&directory).len(), 1);
    let loaded = load_baked_at(&directory, id, Target::FULL).unwrap();
    assert_eq!(loaded.wire(), baked.wire());
    assert!(load_baked_at(&directory, id, Target::HALF).is_err());
    fs::remove_dir_all(directory).unwrap();
}
