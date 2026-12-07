use std::io::{self, Read};
use std::time::Duration;

use windows_sys::Win32::Networking::WinHttp::{
    ERROR_WINHTTP_NAME_NOT_RESOLVED, ERROR_WINHTTP_SECURE_INVALID_CA, ERROR_WINHTTP_TIMEOUT,
};

use super::{describe, get};

fn winhttp(code: u32) -> io::Error {
    io::Error::from_raw_os_error(code as i32)
}

#[test]
fn winhttp_errors_get_messages_for_the_user() {
    let timeout = describe("example.com", winhttp(ERROR_WINHTTP_TIMEOUT));
    assert_eq!(timeout.kind(), io::ErrorKind::TimedOut);
    assert_eq!(timeout.to_string(), "example.com did not respond in time.");
    assert!(
        describe("example.com", winhttp(ERROR_WINHTTP_NAME_NOT_RESOLVED))
            .to_string()
            .starts_with("Could not connect to example.com.")
    );
    assert!(
        describe("example.com", winhttp(ERROR_WINHTTP_SECURE_INVALID_CA))
            .to_string()
            .contains("secure connection")
    );
    assert!(
        describe("example.com", winhttp(12_099))
            .to_string()
            .contains("12099")
    );
}

#[test]
fn other_errors_are_kept() {
    let error = describe("example.com", io::Error::other("disk full"));
    assert_eq!(error.to_string(), "disk full");
}

#[test]
#[ignore = "needs internet access"]
fn fetches_a_page_over_https() {
    let mut response = get(
        "api.github.com",
        "/repos/NATroutter/RustyKanali",
        "application/vnd.github+json",
        Duration::from_secs(15),
    )
    .unwrap();
    assert_eq!(response.status(), 200);
    let mut body = String::new();
    response.read_to_string(&mut body).unwrap();
    assert!(body.contains("\"full_name\""));
}
