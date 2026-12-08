use super::*;

fn unit(loaded: bool, enabled: bool, active: &str, pid: u32) -> Unit {
    Unit {
        loaded,
        enabled,
        active: active.into(),
        pid,
    }
}

#[test]
fn parse_unit_reads_systemctl_show_output() {
    let text = "LoadState=loaded\nUnitFileState=enabled\nActiveState=active\nMainPID=4242\n";
    assert_eq!(parse_unit(text), unit(true, true, "active", 4242));
    let text = "LoadState=not-found\nUnitFileState=\nActiveState=inactive\nMainPID=0\n";
    assert_eq!(parse_unit(text), unit(false, false, "inactive", 0));
    // Runtime enablement still starts the unit at boot until reboot.
    let text = "UnitFileState=enabled-runtime\nMainPID=x\n";
    assert_eq!(parse_unit(text), unit(false, true, "", 0));
}

#[test]
fn a_missing_or_disabled_stopped_unit_counts_as_not_installed() {
    assert_eq!(state_of(&unit(false, false, "inactive", 0)), None);
    assert_eq!(state_of(&unit(true, false, "inactive", 0)), None);
}

#[test]
fn state_of_maps_active_states() {
    assert_eq!(
        state_of(&unit(true, true, "active", 7)),
        Some(State::Running { pid: 7 })
    );
    assert_eq!(
        state_of(&unit(true, true, "active", 0)),
        Some(State::Starting)
    );
    assert_eq!(
        state_of(&unit(true, true, "activating", 0)),
        Some(State::Starting)
    );
    assert_eq!(
        state_of(&unit(true, false, "deactivating", 7)),
        Some(State::Stopping)
    );
    assert_eq!(
        state_of(&unit(true, true, "inactive", 0)),
        Some(State::Stopped)
    );
    assert_eq!(
        state_of(&unit(true, true, "failed", 0)),
        Some(State::Stopped)
    );
    assert_eq!(
        state_of(&unit(true, true, "maintenance", 0)),
        Some(State::Other)
    );
}

#[test]
fn a_running_but_disabled_unit_counts_as_installed() {
    assert_eq!(
        state_of(&unit(true, false, "active", 9)),
        Some(State::Running { pid: 9 })
    );
}
