use super::{Action, BRIGHTNESS_STEPS, parse};

#[test]
fn menu_ids_map_to_actions() {
    assert_eq!(parse("open"), Some(Action::Open));
    assert_eq!(parse("quit"), Some(Action::Quit));
    assert_eq!(parse("play:3"), Some(Action::Play(3)));
    for level in BRIGHTNESS_STEPS {
        assert_eq!(
            parse(&format!("brightness:{level}")),
            Some(Action::Brightness(level))
        );
    }
}

#[test]
fn unknown_menu_ids_are_ignored() {
    for id in [
        "",
        "close",
        "play:",
        "play:x",
        "brightness:300",
        "brightness:-1",
    ] {
        assert_eq!(parse(id), None, "{id}");
    }
}
