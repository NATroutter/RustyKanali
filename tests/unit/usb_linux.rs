use super::*;

#[test]
fn address_key_names_bus_port_chain_and_interface() {
    let address = Address {
        bus: "1".into(),
        ports: vec![2, 3],
        interface: 0,
    };
    assert_eq!(address.key(), "usb:1-2.3:0");
    assert!(valid_key(&address.key()));
}

#[test]
fn valid_key_rejects_other_forms() {
    assert!(valid_key("usb:3-1:1"));
    assert!(!valid_key("usb:"));
    assert!(!valid_key("1-2.3:0"));
    assert!(!valid_key("usb:1-2/3:0"));
    assert!(!valid_key("usb:1 2:0"));
    assert!(!valid_key("\\\\?\\usb#vid_391a"));
}

#[test]
fn enumeration_failures_are_never_reported_on_linux() {
    assert!(!descriptor_failed_on_display_port());
}
