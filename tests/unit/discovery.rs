use super::*;

#[test]
fn product_ids_resolve_case_insensitively() {
    let model = model("10A1").unwrap();
    assert_eq!(model.name, "PANORAMA WB");
    assert_eq!(model.format, Format::Panorama);
    assert_eq!(device_format("2011"), Some(Format::Turris));
    assert_eq!(device_model("1020"), None);
}

#[test]
fn firmware_product_names_match_only_their_model() {
    let se = model("1021").unwrap();
    assert!(se.matches_product("TRYX PASE"));
    assert!(se.matches_product(" panorama se "));
    assert!(!se.matches_product("PANORAMA"));
    assert!(model("1071").unwrap().matches_product("PASE V2"));
    assert!(!model("2011").unwrap().matches_product("PASE"));
}

#[test]
fn every_model_has_a_unique_lowercase_product_id() {
    for (index, model) in MODELS.iter().enumerate() {
        assert_eq!(model.product_id, model.product_id.to_ascii_lowercase());
        assert!(!model.product_names.is_empty());
        assert!(
            MODELS[index + 1..]
                .iter()
                .all(|other| other.product_id != model.product_id)
        );
    }
}

#[test]
fn unavailable_displays_carry_kinds_that_defer_playback() {
    assert!(no_display().kind().display_unavailable());
    assert!(display_not_identified().kind().display_unavailable());
    assert!(display_not_identified().message().contains("Code 43"));
}
