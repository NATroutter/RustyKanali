use super::*;

#[test]
fn context_keeps_the_kind_and_prefixes_the_message() {
    let error = Error::new(ErrorKind::TimedOut, "No reply.").context("DeviceInfo:");
    assert_eq!(error.kind(), ErrorKind::TimedOut);
    assert_eq!(error.to_string(), "DeviceInfo: No reply.");

    let result: std::result::Result<(), String> = Err("Access denied.".into());
    let error = result.context("Could not open the display.").unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Failed);
    assert_eq!(
        error.message(),
        "Could not open the display. Access denied."
    );
}

#[test]
fn kinds_round_trip_through_their_wire_code() {
    for kind in [
        ErrorKind::Failed,
        ErrorKind::NoDisplay,
        ErrorKind::DisplayNotIdentified,
        ErrorKind::TimedOut,
        ErrorKind::Canceled,
    ] {
        assert_eq!(ErrorKind::from_code(kind as u8), kind);
    }
    assert_eq!(ErrorKind::from_code(200), ErrorKind::Failed);
}

#[test]
fn only_missing_or_unidentified_displays_defer_playback() {
    assert!(ErrorKind::NoDisplay.display_unavailable());
    assert!(ErrorKind::DisplayNotIdentified.display_unavailable());
    assert!(!ErrorKind::TimedOut.display_unavailable());
    assert!(!ErrorKind::Failed.display_unavailable());
}

#[test]
fn io_timeouts_map_to_the_timed_out_kind() {
    let error = Error::from(io::Error::new(io::ErrorKind::TimedOut, "slow"));
    assert_eq!(error.kind(), ErrorKind::TimedOut);
    let error = Error::from(io::Error::new(io::ErrorKind::NotFound, "gone"));
    assert_eq!(error.kind(), ErrorKind::Failed);
}
