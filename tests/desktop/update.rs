use super::{Asset, find_installer};

fn asset(name: &str, digest: Option<&str>) -> Asset {
    Asset {
        name: name.into(),
        browser_download_url: format!(
            "https://github.com/NATroutter/RustyKanali/releases/download/v1.2.0/{name}"
        ),
        digest: digest.map(Into::into),
    }
}

const HASH: &str = "60F467265B1E312373DBCD92200C2618A74850F98D3D078E94296BB3FA2047BA";

fn architecture() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    }
}

#[test]
fn the_installer_for_this_computer_is_found_with_its_digest() {
    let arch = architecture();
    let other = if arch == "x64" { "arm64" } else { "x64" };
    let assets = [
        asset(&format!("RustyKanali-1.2.0-{other}.msi"), None),
        asset(
            &format!("RustyKanali-1.2.0-{arch}.msi"),
            Some(&format!("sha256:{HASH}")),
        ),
        asset("RustyKanali.exe", None),
    ];
    let installer = find_installer("1.2.0", &assets).expect("expected an installer");
    assert_eq!(installer.name, format!("RustyKanali-1.2.0-{arch}.msi"));
    assert_eq!(
        installer.sha256.as_deref(),
        Some(&*HASH.to_ascii_lowercase())
    );
    assert_eq!(installer.checksum_url, None);
}

#[test]
fn a_checksum_file_stands_in_for_a_missing_digest() {
    let name = format!("RustyKanali-1.2.0-{}.msi", architecture());
    let assets = [
        asset(&name, Some("md5:abc")),
        asset(&format!("{name}.sha256"), None),
    ];
    let installer = find_installer("1.2.0", &assets).expect("expected an installer");
    assert_eq!(installer.sha256, None);
    assert!(installer.checksum_url.unwrap().ends_with(".msi.sha256"));
    // Without any checksum there is nothing to verify, so nothing is offered.
    assert_eq!(find_installer("1.2.0", &[asset(&name, None)]), None);
    // Other versions do not match.
    assert_eq!(find_installer("1.3.0", &assets), None);
}
