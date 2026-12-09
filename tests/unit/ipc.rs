use super::*;
use crate::playback::media::Target;

#[cfg(windows)]
const KEY: &str = r"\\?\usb#vid_391a&pid_1021#display";
#[cfg(not(windows))]
const KEY: &str = "usb:1-2:0";

fn round_trip_request(request: &Request) -> Request {
    let mut bytes = Vec::new();
    request.write_to(&mut bytes).unwrap();
    let mut input = bytes.as_slice();
    let decoded = Request::read_from(&mut input).unwrap().unwrap();
    assert!(input.is_empty(), "{} left bytes behind", request.name());
    decoded
}

fn round_trip_message(message: Message) {
    let mut bytes = Vec::new();
    message.write_to(&mut bytes).unwrap();
    let mut input = bytes.as_slice();
    assert_eq!(Message::read_from(&mut input).unwrap(), Some(message));
    assert!(input.is_empty());
}

#[test]
fn simple_requests_round_trip() {
    for request in [
        Request::Stop,
        Request::Restore,
        Request::ReadDisplay,
        Request::SetBrightness(65),
        Request::ListDisplays,
        Request::SelectDisplay(KEY.into()),
    ] {
        let decoded = round_trip_request(&request);
        assert_eq!(decoded.name(), request.name());
        match (&request, &decoded) {
            (Request::SetBrightness(a), Request::SetBrightness(b)) => assert_eq!(a, b),
            (Request::SelectDisplay(a), Request::SelectDisplay(b)) => assert_eq!(a, b),
            _ => {}
        }
    }
}

#[test]
fn media_requests_carry_the_layout_and_keep_flag() {
    let media = Prepared::new(0, Target::FULL, vec![0, 0, 0, 1, 0x65, 0x88]).unwrap();
    let decoded = round_trip_request(&Request::Apply {
        layout: std::sync::Arc::new(Layout::Full(media)),
        keep: true,
    });
    let Request::Apply { layout, keep } = decoded else {
        panic!("expected an Apply request");
    };
    assert!(keep);
    assert_eq!(layout.wire_len(), 21 + 6);
}

#[test]
fn malformed_requests_are_rejected() {
    let reject = |bytes: &[u8]| Request::read_from(bytes).is_err();
    assert!(reject(&[request_tag::SET_BRIGHTNESS, 1, 0, 0, 0, 101]));
    assert!(reject(&[request_tag::STOP, 1, 0, 0, 0, 0]));
    assert!(reject(&[99, 0, 0, 0, 0]));
    let mut select = vec![request_tag::SELECT_DISPLAY, 7, 0, 0, 0];
    select.extend(b"C:\\a.exe");
    assert!(reject(&select));
    assert!(reject(&[request_tag::STOP, 0, 0]));
    assert!(Request::read_from([].as_slice()).unwrap().is_none());
}

#[test]
fn every_reply_and_link_message_round_trips() {
    round_trip_message(Message::Reply(Ok(Response::Done)));
    round_trip_message(Message::Reply(Ok(Response::Brightness(40))));
    round_trip_message(Message::Reply(Ok(Response::Display(DisplayStatus {
        product_id: "1021".into(),
        brightness: 80,
        firmware: "1.2\tbeta".into(),
        app: String::new(),
        media: vec!["left.h264".into(), "right.h264".into()],
    }))));
    round_trip_message(Message::Reply(Ok(Response::Displays(DisplayList {
        selected: Some(KEY.into()),
        active: None,
        verified: vec![VerifiedDisplay {
            id: "1021".into(),
            key: KEY.into(),
        }],
    }))));
    round_trip_message(Message::Reply(Err(Error::new(
        ErrorKind::DisplayNotIdentified,
        "Code 43",
    ))));
    round_trip_message(Message::Link(Link::Ready));
    round_trip_message(Message::Link(Link::Idle));
    round_trip_message(Message::Link(Link::Retrying(
        "USB read failed.\nRetrying".into(),
    )));
}

fn overlay_config() -> OverlayConfig {
    use crate::overlay::model::tests::{sensor, text};
    use crate::overlay::model::{ClockFormat, TextKind};
    OverlayConfig {
        enabled: true,
        interval_seconds: 2,
        sensor_source: "http://127.0.0.1:8785/data.json".into(),
        layout: OverlayLayout {
            texts: vec![
                sensor(1, "cpu.temperature"),
                text(
                    2,
                    TextKind::Clock {
                        format: ClockFormat::Time24,
                    },
                ),
            ],
            shapes: Vec::new(),
        },
        web_sources: Vec::new(),
    }
}

#[test]
fn set_overlay_round_trips() {
    let config = overlay_config();
    match round_trip_request(&Request::SetOverlay(config.clone())) {
        Request::SetOverlay(decoded) => assert_eq!(decoded, config),
        other => panic!("decoded {}", other.name()),
    }
}

#[cfg(windows)]
#[test]
fn remote_sensor_sources_are_rejected() {
    let mut config = overlay_config();
    config.sensor_source = "https://example.com/data.json".into();
    let mut bytes = Vec::new();
    Request::SetOverlay(config).write_to(&mut bytes).unwrap();
    assert!(Request::read_from(bytes.as_slice()).is_err());
}

#[test]
fn overlay_without_web_sources_loads() {
    let mut json = serde_json::to_value(overlay_config()).unwrap();
    json.as_object_mut().unwrap().remove("web-sources");
    let config: OverlayConfig = serde_json::from_value(json).unwrap();
    assert!(config.web_sources.is_empty());
}

#[test]
fn largest_web_sources_fit_the_pipe() {
    use crate::overlay::model::{
        Header, MAX_HEADERS, MAX_REQUEST_BODY, MAX_SOURCE_NAME, MAX_SOURCES, MAX_URL, Method,
        WebSource,
    };
    let mut config = overlay_config();
    config.web_sources = (0..MAX_SOURCES)
        .map(|index| WebSource {
            name: format!("{index:0>width$}", width = MAX_SOURCE_NAME),
            method: Method::Post,
            url: format!("https://{}", "a".repeat(MAX_URL - 8)),
            headers: vec![
                Header {
                    name: "X-Key".into(),
                    value: "v".repeat(256),
                    secret: true,
                };
                MAX_HEADERS
            ],
            body: "b".repeat(MAX_REQUEST_BODY),
            ..WebSource::default()
        })
        .collect();
    match round_trip_request(&Request::SetOverlay(config.clone())) {
        Request::SetOverlay(decoded) => assert_eq!(decoded, config),
        other => panic!("decoded {}", other.name()),
    }
}

#[test]
fn oversized_overlay_is_rejected() {
    let size = (MAX_BODY as u32 + 1).to_le_bytes();
    let mut bytes = vec![request_tag::SET_OVERLAY];
    bytes.extend(size);
    bytes.resize(bytes.len() + MAX_BODY + 1, b' ');
    assert!(Request::read_from(bytes.as_slice()).is_err());
    // Invalid JSON and layouts over the limits are rejected too.
    let mut bytes = vec![request_tag::SET_OVERLAY, 1, 0, 0, 0, b'{'];
    assert!(Request::read_from(bytes.as_slice()).is_err());
    let mut config = overlay_config();
    config.layout.texts = vec![config.layout.texts[0].clone(); 65];
    bytes.clear();
    Request::SetOverlay(config).write_to(&mut bytes).unwrap();
    assert!(Request::read_from(bytes.as_slice()).is_err());
}

#[test]
fn replies_with_unknown_displays_or_trailing_bytes_are_rejected() {
    let mut bytes = Vec::new();
    Message::Reply(Ok(Response::Display(DisplayStatus {
        product_id: "9999".into(),
        ..DisplayStatus::default()
    })))
    .write_to(&mut bytes)
    .unwrap();
    assert!(Message::read_from(bytes.as_slice()).is_err());

    let mut bytes = Vec::new();
    Message::Reply(Ok(Response::Brightness(10)))
        .write_to(&mut bytes)
        .unwrap();
    bytes[1] = 2;
    bytes.push(0);
    assert!(Message::read_from(bytes.as_slice()).is_err());
}
