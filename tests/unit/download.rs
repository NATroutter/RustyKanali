use super::{hex, split_url};

#[test]
fn only_plain_https_urls_are_split() {
    assert_eq!(
        split_url("https://github.com/NATroutter/RustyKanali/releases/download/v1.0.0/a.msi"),
        Some((
            "github.com",
            "/NATroutter/RustyKanali/releases/download/v1.0.0/a.msi"
        ))
    );
    for url in [
        "http://github.com/a",
        "https://github.com",
        "https:///path",
        "https://user@github.com/a",
        "https://github.com:8443/a",
        "ftp://github.com/a",
    ] {
        assert_eq!(split_url(url), None, "{url}");
    }
}

#[test]
fn digests_are_lowercase_hex() {
    assert_eq!(hex(&[0x00, 0xab, 0x7f, 0xff]), "00ab7fff");
}
