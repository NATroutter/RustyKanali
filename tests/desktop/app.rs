use super::*;

fn models(ids: &[&str]) -> Vec<&'static Model> {
    ids.iter()
        .map(|id| device::model(id).expect("a supported product ID"))
        .collect()
}

fn status(product_id: &str, brightness: u8) -> DisplayStatus {
    DisplayStatus {
        product_id: product_id.into(),
        brightness,
        firmware: "firmware".into(),
        app: "app".into(),
        media: Vec::new(),
    }
}

#[test]
fn the_topbar_names_one_playback_state() {
    use ServiceState::*;
    let cases = [
        (Running, false, "Service running"),
        (Starting, false, "Service starting"),
        (Stopping, false, "Service stopping"),
        (Unavailable, false, "Service unavailable"),
        (Stopped, true, "Standalone"),
        (Stopped, false, "Service stopped"),
        (Absent, true, "Standalone"),
        (Absent, false, "Standalone"),
    ];
    for (state, standalone, expected) in cases {
        assert_eq!(
            view::topbar_service(state, standalone),
            expected,
            "{state:?} standalone {standalone}"
        );
    }
}

#[test]
fn about_opens_from_the_bottom_of_the_sidebar_and_links_to_github() {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::with_context(&ctx);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(700.0, 510.0));
    let mut render = |events| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ctx| desktop.render_window(ctx),
        )
    };
    let text_center = |output: &egui::FullOutput, label: &str| {
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    Some(egui::Rect::from_min_size(text.pos, text.galley.size()).center())
                }
                _ => None,
            })
            .expect("expected text in the About workflow")
    };
    let pointer = |pos, pressed| {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    };
    let output = render(Vec::new());
    let about = text_center(&output, "About");
    assert!(about.x < 186.0 && about.y > 450.0 && about.y < 495.0);
    let _ = render(pointer(about, true));
    let page = render(pointer(about, false));
    let version = text_center(&page, concat!("v", env!("CARGO_PKG_VERSION")));
    assert!(version.x > 186.0);
    let source = text_center(&page, "Source code on GitHub");
    let _ = render(pointer(source, true));
    let output = render(pointer(source, false));
    assert!(output.platform_output.commands.iter().any(|command| {
        matches!(command, egui::OutputCommand::OpenUrl(url) if url.url == env!("CARGO_PKG_REPOSITORY"))
    }));
}

#[test]
fn closing_the_desktop_exits_playback_children() {
    use crate::process::CommandExt;
    use std::process::Command;

    let ctx = egui::Context::default();
    let desktop = Desktop::with_context(&ctx);
    let events = desktop.events.clone();
    #[cfg(windows)]
    let mut command = {
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        let mut command =
            Command::new(system.join("System32/WindowsPowerShell/v1.0/powershell.exe"));
        command.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Start-Sleep -Seconds 30",
        ]);
        command
    };
    #[cfg(not(windows))]
    let mut command = {
        let mut command = Command::new("sleep");
        command.arg("30");
        command
    };
    command.no_window();
    let mut child = events.spawn_owned(&mut command).unwrap();
    assert!(child.try_wait().unwrap().is_none());
    drop(desktop);
    let deadline = Instant::now() + Duration::from_secs(5);
    while child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "the child outlived the desktop");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(events.spawn_owned(&mut command).is_err());
}

/// The texts the Settings page draws in one frame of `size`, with their
/// positions.
fn settings_texts(
    ctx: &egui::Context,
    desktop: &mut Desktop,
    size: egui::Vec2,
    events: Vec<egui::Event>,
) -> Vec<(String, egui::Pos2)> {
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            events,
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| desktop.settings_page(ui));
        },
    );
    output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some((text.galley.text().to_owned(), text.pos)),
            _ => None,
        })
        .collect()
}

fn text_at(texts: &[(String, egui::Pos2)], label: &str) -> Option<egui::Pos2> {
    texts
        .iter()
        .find(|(text, _)| text == label)
        .map(|(_, pos)| *pos)
}

fn settings_desktop(ctx: &egui::Context) -> Desktop {
    let mut desktop = Desktop::with_context(ctx);
    desktop.page = Page::Settings;
    desktop.service = ServiceState::Absent;
    desktop
}

#[test]
fn settings_opens_on_the_display_tab() {
    let ctx = egui::Context::default();
    let mut desktop = settings_desktop(&ctx);
    assert!(desktop.logo.is_some());
    assert_eq!(desktop.settings_tab, SettingsTab::Display);
    let texts = settings_texts(&ctx, &mut desktop, vec2(900.0, 800.0), Vec::new());
    for label in ["Display", "Playback", "App", "Displays"] {
        assert!(text_at(&texts, label).is_some(), "{label}");
    }
    assert!(text_at(&texts, "FFmpeg").is_none());
    assert!(text_at(&texts, "Backup and restore").is_none());
}

#[test]
fn the_playback_tab_holds_the_service_and_ffmpeg() {
    let ctx = egui::Context::default();
    let mut desktop = settings_desktop(&ctx);
    desktop.settings_tab = SettingsTab::Playback;
    let texts = settings_texts(&ctx, &mut desktop, vec2(900.0, 800.0), Vec::new());
    let at = |label| text_at(&texts, label).unwrap_or_else(|| panic!("{label} missing"));
    let (service, install) = if cfg!(windows) {
        ("Background service", "Install service")
    } else {
        ("System service", "Enable service")
    };
    assert!(at(service).y < at("Service").y);
    assert!(
        text_at(
            &texts,
            "Keeps the display playing when this window is closed"
        )
        .is_some()
    );
    assert!(at(install).x > at("Installation").x);
    assert!(at(service).y < at("FFmpeg").y);
    assert!(at("FFmpeg").y < at("Find FFmpeg automatically").y);
    #[cfg(windows)]
    assert!(at("Start with Windows").y < at("FFmpeg").y);
    assert!(text_at(&texts, "General").is_none());
}

#[test]
fn the_app_tab_holds_general_and_backup() {
    let ctx = egui::Context::default();
    let mut desktop = settings_desktop(&ctx);
    desktop.settings_tab = SettingsTab::App;
    let texts = settings_texts(&ctx, &mut desktop, vec2(1500.0, 900.0), Vec::new());
    let at = |label| text_at(&texts, label).unwrap_or_else(|| panic!("{label} missing"));
    let order = [
        "General",
        "Check for updates",
        "Keep running in the tray",
        "Backup and restore",
        "Back up everything",
        "Restore from backup",
    ];
    for pair in order.windows(2) {
        assert!(
            at(pair[0]).y < at(pair[1]).y,
            "{} above {}",
            pair[0],
            pair[1]
        );
    }
    assert!(at("Check now").x > at("Check for updates").x);
    let create = at("Create backup…").x;
    let title = at("Back up everything").x;
    assert!(create > title);
    assert!(create - title <= 760.0, "rows stay at most 760 wide");
    #[cfg(windows)]
    assert!(at("Create shortcut…").x > at("App shortcut").x);
    assert!(text_at(&texts, "FFmpeg").is_none());
}

#[test]
fn clicking_a_tab_opens_it() {
    let ctx = egui::Context::default();
    let mut desktop = settings_desktop(&ctx);
    let size = vec2(900.0, 800.0);
    let texts = settings_texts(&ctx, &mut desktop, size, Vec::new());
    let tab = text_at(&texts, "App").unwrap() + vec2(4.0, 6.0);
    for pressed in [true, false] {
        settings_texts(
            &ctx,
            &mut desktop,
            size,
            vec![
                egui::Event::PointerMoved(tab),
                egui::Event::PointerButton {
                    pos: tab,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
    }
    assert_eq!(desktop.settings_tab, SettingsTab::App);
}

#[test]
fn service_actions_follow_the_state() {
    assert_eq!(ServiceState::Absent.action(), Some(true));
    assert_eq!(ServiceState::Running.action(), Some(false));
    assert_eq!(ServiceState::Stopping.action(), None);
}

#[test]
fn display_descriptor_failure_is_shown_in_settings_and_the_top_bar() {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::with_context(&ctx);
    desktop.page = Page::Settings;
    desktop.service = ServiceState::Running;
    desktop.devices = Err(device::display_not_identified());
    assert!(!desktop.can_control_display());

    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(1000.0, 800.0),
            )),
            ..Default::default()
        },
        |ctx| desktop.render_window(ctx),
    );
    let has_text = |label| {
        output.shapes.iter().any(
            |shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == label),
        )
    };
    assert!(has_text("Display USB error"));
    let not_identified = device::display_not_identified();
    assert!(has_text(not_identified.message()));
    assert!(!has_text("No supported TRYX display connected"));
}

#[test]
fn settings_switch_only_handles_pointer_clicks_on_the_control() {
    let ctx = egui::Context::default();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(430.0, 130.0));
    let mut activated = false;
    let mut render = |events| {
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    setting(ui, "Automatic detection", None, |ui| {
                        activated = toggle_switch(ui, "Automatic detection", false, true);
                    });
                });
            },
        );
        (output, activated)
    };
    let (output, _) = render(Vec::new());
    let switch = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Rect(shape) if shape.rect.size() == vec2(44.0, 24.0) => Some(shape.rect),
            _ => None,
        })
        .unwrap();
    let click = |render: &mut dyn FnMut(Vec<egui::Event>) -> (egui::FullOutput, bool), pos| {
        for pressed in [true, false] {
            let (_, activated) = render(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
            if !pressed {
                return activated;
            }
        }
        unreachable!()
    };
    assert!(!click(&mut render, egui::pos2(45.0, switch.center().y)));
    assert!(!click(&mut render, egui::pos2(220.0, switch.center().y)));
    assert!(!click(&mut render, switch.left_center() - vec2(1.0, 0.0)));
    assert!(!click(&mut render, switch.center_top() - vec2(0.0, 1.0)));
    assert!(click(&mut render, switch.center()));
    let press_key = |key| egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    let _ = render(vec![press_key(egui::Key::Tab)]);
    let (_, activated) = render(vec![press_key(egui::Key::Space)]);
    assert!(activated);
}

#[test]
fn manual_update_results_work_with_automatic_checks_disabled() {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::with_context(&ctx);
    desktop.update_checks = false;
    desktop.update_busy = true;
    desktop.event(Event::UpdateChecked {
        manual: false,
        result: Ok(Some(super::update::Release {
            version: "99.0.0".into(),
            installer: None,
        })),
    });
    assert!(desktop.update_available.is_none());
    assert!(!desktop.update_busy);
    desktop.event(Event::UpdateChecked {
        manual: true,
        result: Ok(Some(super::update::Release {
            version: "99.0.0".into(),
            installer: None,
        })),
    });
    assert_eq!(
        desktop
            .update_available
            .as_ref()
            .map(|release| release.version.as_str()),
        Some("99.0.0")
    );
    desktop.event(Event::UpdateChecked {
        manual: true,
        result: Ok(None),
    });
    assert!(desktop.update_available.is_none());
}

#[test]
fn download_progress_tracks_bytes_and_verification() {
    let progress = DownloadProgress::Transfer {
        received: 1024,
        total: Some(4096),
    };
    assert_eq!(download_progress(Some(&progress)).1, Some(0.25));
    assert_eq!(
        download_progress(Some(&DownloadProgress::Verifying)).1,
        Some(1.0)
    );
    assert_eq!(download_progress(None).1, None);
}

#[test]
fn split_edits_apply_automatically_once_both_sides_are_selected() {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::with_context(&ctx);
    desktop.split = true;
    let choice = |id| {
        Choice::Cached(Recent {
            id,
            name: format!("Media {id}"),
            target: Target::HALF,
            thumbnail: std::sync::Arc::from([]),
        })
    };
    desktop.select(Slot::Left, choice(1));
    assert!(desktop.pending.is_none());
    desktop.select(Slot::Right, choice(2));
    let Some(Layout::Split(left, right)) = desktop.pending.take() else {
        panic!("expected both sides to apply as soon as the pair was complete");
    };
    assert_eq!(left.recent().id, 1);
    assert_eq!(right.recent().id, 2);

    desktop.select(Slot::Left, choice(3));
    let Some(Layout::Split(left, right)) = desktop.pending.take() else {
        panic!("expected the updated side to apply with the existing side");
    };
    assert_eq!(left.recent().id, 3);
    assert_eq!(right.recent().id, 2);

    desktop.split = false;
    desktop.play_recent(Layout::Split(left.recent().clone(), right.recent().clone()));
    assert!(desktop.split);
    assert_eq!(
        desktop
            .pending
            .unwrap()
            .items()
            .map(|item| item.recent().id)
            .collect::<Vec<_>>(),
        [3, 2]
    );
}

#[test]
fn settings_show_display_selection_only_for_multiple_verified_displays() {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::with_context(&ctx);
    desktop.devices = Ok(models(&["1021", "2011"]));
    let render = |desktop: &mut Desktop| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(870.0, 620.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| desktop.settings_page(ui));
            },
        )
    };
    let has_text = |output: &egui::FullOutput, label| {
        output.shapes.iter().any(
            |shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == label),
        )
    };
    assert!(!has_text(&render(&mut desktop), "Choose a display"));
    desktop.display_list.verified.push(device::VerifiedDisplay {
        id: "1021".into(),
        key: r"\\?\usb#vid_391a&pid_1021#one".into(),
    });
    assert!(!has_text(&render(&mut desktop), "Choose a display"));
    desktop.display_list.verified.push(device::VerifiedDisplay {
        id: "2011".into(),
        key: r"\\?\usb#vid_391a&pid_2011#two".into(),
    });
    assert!(has_text(&render(&mut desktop), "Choose a display"));
    desktop.display_list.selected = Some(desktop.display_list.verified[1].key.clone());
    assert_eq!(desktop.playback_format(), Format::Turris);
    assert!(has_text(&render(&mut desktop), "TURRIS 620 · 2011"));
}

#[test]
fn service_controls_follow_installation_and_running_state() {
    use egui::accesskit::Role;

    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let mut desktop = Desktop::with_context(&ctx);
    let mut render = |service, installed| {
        desktop.service = service;
        desktop.installed_copy = installed;
        desktop.service_autostart = Some(false);
        ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| desktop.service_card(ui));
        })
    };
    let (install, uninstall) = if cfg!(windows) {
        ("Install service", "Uninstall service")
    } else {
        ("Enable service", "Disable service")
    };
    let disabled = |output: &egui::FullOutput, label, role| {
        output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find_map(|(_, node)| {
                (node.label() == Some(label) && node.role() == role).then_some(node.is_disabled())
            })
            .unwrap_or_else(|| panic!("expected a service control named {label}"))
    };
    let portable = render(ServiceState::Absent, false);
    assert!(disabled(&portable, install, Role::Button));
    let absent = render(ServiceState::Absent, true);
    assert!(!disabled(&absent, install, Role::Button));
    assert!(disabled(&absent, "Start service", Role::Button));
    #[cfg(windows)]
    assert!(disabled(&absent, "Start with Windows", Role::CheckBox));
    let stopped = render(ServiceState::Stopped, true);
    assert!(!disabled(&stopped, "Start service", Role::Button));
    #[cfg(windows)]
    assert!(!disabled(&stopped, "Start with Windows", Role::CheckBox));
    let running = render(ServiceState::Running, true);
    assert!(!disabled(&running, "Stop service", Role::Button));
    assert!(!disabled(&running, uninstall, Role::Button));
}

#[test]
fn verified_usb_identity_sets_playback_format_when_candidates_disagree() {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::with_context(&ctx);
    desktop.devices = Ok(models(&["1021", "1051"]));
    desktop.service = ServiceState::Absent;
    desktop.split = true;
    assert!(desktop.can_control_display());
    assert!(desktop.connected_format().is_none());
    desktop.update_display_details(status("1051", 70));
    assert_eq!(desktop.playback_format(), Format::Holo);
    assert_eq!(desktop.brightness, Some(70));
    assert!(!desktop.split);
}

#[test]
fn split_controls_follow_the_connected_display_model() {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::with_context(&ctx);
    for (id, split) in [
        ("1011", true),
        ("1041", true),
        ("1051", false),
        ("2011", false),
    ] {
        desktop.devices = Ok(models(&[id]));
        desktop.service = ServiceState::Absent;
        desktop.split = true;
        assert!(desktop.can_control_display());
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(900.0, 650.0),
                )),
                ..Default::default()
            },
            |ctx| desktop.render_window(ctx),
        );
        let split_button = output.shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == "Split screen")
        });
        assert_eq!(split_button, split, "{id}");
        assert_eq!(desktop.split, split, "{id}");
    }
}

#[test]
fn incomplete_layouts_leave_the_active_media_playing() {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::with_context(&ctx);
    let item = |id, target| Recent {
        id,
        name: format!("Media {id}"),
        target,
        thumbnail: std::sync::Arc::from([]),
    };
    desktop.active = Some(Layout::Full(item(1, Target::FULL)));
    desktop.playback_status = PlaybackStatus::Playing;
    desktop.split = true;
    desktop.queue_layout(true);
    assert!(desktop.pending.is_none());
    desktop.select(Slot::Left, Choice::Cached(item(2, Target::HALF)));
    assert!(desktop.pending.is_none());
    assert!(matches!(desktop.active, Some(Layout::Full(item)) if item.id == 1));
    assert!(matches!(desktop.playback_status, PlaybackStatus::Playing));

    desktop.active = Some(Layout::Split(item(2, Target::HALF), item(3, Target::HALF)));
    desktop.split = false;
    desktop.queue_layout(false);
    assert!(desktop.pending.is_none());
    assert!(
        matches!(desktop.active, Some(Layout::Split(left, right)) if left.id == 2 && right.id == 3)
    );
    assert!(matches!(desktop.playback_status, PlaybackStatus::Playing));
}

#[test]
fn the_desktop_takes_over_playback_when_the_service_stops_or_is_removed() {
    let ctx = egui::Context::default();
    let item = |id| Recent {
        id,
        name: format!("Media {id}"),
        target: Target::FULL,
        thumbnail: std::sync::Arc::from([]),
    };
    for (previous, now, takes_over) in [
        (ServiceState::Running, ServiceState::Stopped, true),
        (ServiceState::Stopping, ServiceState::Stopped, true),
        (ServiceState::Running, ServiceState::Absent, true),
        (ServiceState::Stopping, ServiceState::Absent, true),
        // Starting, or a service that never played, hands nothing over.
        (ServiceState::Stopped, ServiceState::Running, false),
        (ServiceState::Absent, ServiceState::Stopped, false),
        (ServiceState::Running, ServiceState::Stopping, false),
    ] {
        let mut desktop = Desktop::with_context(&ctx);
        desktop.active = Some(Layout::Full(item(7)));
        desktop.service = now;
        desktop.take_over_playback(previous);
        let queued = matches!(
            &desktop.pending,
            Some(Layout::Full(Choice::Cached(recent))) if recent.id == 7
        );
        assert_eq!(queued, takes_over, "{previous:?} to {now:?}");
    }

    // A stopped service still lets the desktop drive the display.
    let mut desktop = Desktop::with_context(&ctx);
    desktop.devices = Ok(models(&["1021"]));
    desktop.service = ServiceState::Stopped;
    assert!(desktop.can_control_display());
    // Nothing is queued without media that was playing.
    desktop.take_over_playback(ServiceState::Running);
    assert!(desktop.pending.is_none());
}

#[test]
fn media_waits_for_the_display_and_applies_only_the_latest_selection() {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::with_context(&ctx);
    desktop.service = ServiceState::Running;
    desktop.devices = Err(device::display_not_identified());
    let (worker, requests) = mpsc::channel();
    desktop.worker = worker;

    for id in [1, 2] {
        desktop.play_recent(Layout::Full(Recent {
            id,
            name: format!("Media {id}"),
            target: Target::FULL,
            thumbnail: std::sync::Arc::from([]),
        }));
        desktop.dispatch();
        assert!(requests.try_recv().is_err());
        assert!(!desktop.work_busy);
    }

    desktop.devices = Ok(models(&["1021"]));
    desktop.dispatch();
    let Ok(Work::Apply(layout)) = requests.try_recv() else {
        panic!("the queued selection should apply when the display returns");
    };
    assert!(matches!(*layout, Layout::Full(choice) if choice.recent().id == 2));
    assert!(desktop.pending.is_none());
}

#[test]
fn display_status_retries_after_a_usb_timeout() {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::with_context(&ctx);
    desktop.service = ServiceState::Running;
    desktop.devices = Ok(models(&["1021"]));
    let (worker, requests) = mpsc::channel();
    desktop.worker = worker;

    desktop.event(Event::DisplayRead(Err(Error::new(
        ErrorKind::TimedOut,
        "Could not verify TRYX USB ID 391A:1021. USB transfer timed out.",
    ))));
    desktop.dispatch();
    assert!(requests.try_recv().is_err());
    assert!(desktop.display_retry.is_some());

    desktop.display_retry = Some(Instant::now());
    desktop.dispatch();
    assert!(matches!(requests.try_recv(), Ok(Work::ReadDisplay)));
    desktop.event(Event::DisplayRead(Ok(status("1021", 70))));
    assert!(desktop.display_error.is_none());
    assert!(desktop.display_retry.is_none());
    assert_eq!(desktop.brightness, Some(70));

    desktop.event(Event::DisplayRead(Err(
        "The reported TRYX product does not match this USB ID.".into(),
    )));
    assert!(desktop.display_retry.is_none());
}

#[test]
fn tray_menu_controls_brightness_recent_media_and_the_window() {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::with_context(&ctx);
    desktop.service = ServiceState::Running;
    desktop.devices = Err(device::display_not_identified());
    let target = Target::new(desktop.playback_format(), false).unwrap();
    desktop.recent = (0..12)
        .map(|id| {
            RecentTile::new(
                &ctx,
                Layout::Full(Recent {
                    id,
                    name: format!("Media {id}"),
                    target,
                    thumbnail: std::sync::Arc::from([]),
                }),
            )
        })
        .collect();

    let menu = desktop.tray_menu();
    assert!(!menu.can_control);
    assert_eq!(menu.recent.len(), tray::RECENT_ITEMS);
    assert_eq!(menu.recent[0], "Media 0");
    desktop.tray_action(tray::Action::Brightness(50));
    desktop.tray_action(tray::Action::Play(2));
    assert!(desktop.brightness_write.is_none());
    assert!(desktop.pending.is_none());

    desktop.devices = Ok(models(&["1021"]));
    assert!(desktop.tray_menu().can_control);
    desktop.tray_action(tray::Action::Brightness(75));
    assert_eq!(desktop.brightness, Some(75));
    assert!(matches!(desktop.brightness_write, Some((75, _))));
    desktop.tray_action(tray::Action::Play(2));
    assert!(matches!(&desktop.pending, Some(Layout::Full(choice)) if choice.recent().id == 2));

    desktop.tray_action(tray::Action::Open);
    assert!(desktop.show_window);
    assert!(!desktop.quitting);
    desktop.tray_action(tray::Action::Quit);
    assert!(desktop.quitting);
}

#[test]
fn standalone_lost_keepalive_is_reported_and_worker_failure_is_retried_once() {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::with_context(&ctx);
    desktop.service = ServiceState::Absent;
    desktop.devices = Ok(models(&["1021"]));
    desktop.event(Event::StandaloneLink(Link::Ready));
    assert!(matches!(desktop.playback_status, PlaybackStatus::Playing));
    desktop.event(Event::StandaloneLink(Link::Retrying(
        "USB ping failed".into(),
    )));
    assert!(
        matches!(desktop.playback_status, PlaybackStatus::Recovering(ref error) if error == "USB ping failed")
    );

    desktop.event(Event::StandaloneExited { unexpected: true });
    assert!(desktop.read_display);
    assert!(!desktop.standalone_retry);
    desktop.read_display = false;
    desktop.event(Event::StandaloneLink(Link::Ready));
    assert!(matches!(desktop.playback_status, PlaybackStatus::Playing));
    desktop.event(Event::StandaloneExited { unexpected: true });
    assert!(!desktop.read_display);
    assert!(matches!(desktop.playback_status, PlaybackStatus::Failed(_)));
}

#[test]
fn carousel_arrows_share_a_centerline_and_brightness_fills_available_width() {
    fn render(width: f32, click_controls: bool) -> f32 {
        let ctx = egui::Context::default();
        let mut desktop = Desktop::with_context(&ctx);
        desktop.brightness = Some(50);
        desktop.split = true;
        desktop.recent = (0..6)
            .map(|id| {
                RecentTile::new(
                    &ctx,
                    Layout::Full(Recent {
                        id,
                        name: format!("Media {id}"),
                        target: Target::FULL,
                        thumbnail: std::sync::Arc::from([]),
                    }),
                )
            })
            .collect();
        for (slot, id) in [(Slot::Left, 10), (Slot::Right, 11)] {
            desktop.store_choice(
                slot,
                Choice::Cached(Recent {
                    id,
                    name: slot.label().into(),
                    target: Target::HALF,
                    thumbnail: std::sync::Arc::from([]),
                }),
            );
        }
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 804.0));
        let input = |events| egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        let output = ctx.run(input(Vec::new()), |ctx| desktop.render_window(ctx));
        let mut arrows: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Circle(circle)
                    if circle.radius == 16.0 && circle.fill != egui::Color32::TRANSPARENT =>
                {
                    Some(circle.center)
                }
                _ => None,
            })
            .collect();
        arrows.sort_unstable_by(|a, b| a.x.total_cmp(&b.x));
        let [left, right] = arrows.as_slice() else {
            panic!("expected two carousel arrows")
        };
        assert!((left.y - right.y).abs() < 1.0);
        assert!(right.x < width - 18.0 && right.x - left.x > 300.0);
        let fill = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Rect(rect) if rect.fill == ACCENT && rect.rect.height() == 4.0 => {
                    Some(rect.rect)
                }
                _ => None,
            })
            .expect("expected the brightness rail");
        if click_controls {
            let mut click = |position| {
                for pressed in [true, false] {
                    let _ = ctx.run(
                        input(vec![
                            egui::Event::PointerMoved(position),
                            egui::Event::PointerButton {
                                pos: position,
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ]),
                        |ctx| desktop.render_window(ctx),
                    );
                }
            };
            click(egui::pos2(
                fill.left() + fill.width() * 1.5,
                fill.center().y,
            ));
            click(*right);
            assert!(desktop.brightness.unwrap() > 60);
            assert!(desktop.move_recent.is_some());
        }
        fill.width()
    }

    let compact = render(700.0, false);
    let wide = render(1056.0, true);
    assert!(wide > compact + 150.0);
}

#[test]
fn recent_tiles_replace_display_previews_and_switch_modes_on_click() {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::with_context(&ctx);
    let media = |id, name: &str, target| {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            4,
            4,
            image::Rgba([id as u8, 40, 100, 255]),
        ))
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
        Recent {
            id,
            name: name.into(),
            target,
            thumbnail: bytes.into_inner().into(),
        }
    };
    desktop.store_choice(
        Slot::Full,
        Choice::Cached(media(1, "Previous.png", Target::FULL)),
    );
    desktop.recent = [
        Layout::Split(
            media(2, "Left.png", Target::HALF),
            media(3, "Right.png", Target::HALF),
        ),
        Layout::Full(media(4, "New.png", Target::FULL)),
    ]
    .into_iter()
    .map(|layout| RecentTile::new(&ctx, layout))
    .collect();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1056.0, 804.0));
    let mut render = |events| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ctx| desktop.render_window(ctx),
        )
    };
    let text = |output: &egui::FullOutput, name: &str, before: f32| {
        output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == name && text.pos.y < before => {
                Some(egui::Rect::from_min_size(text.pos, text.galley.size()).center())
            }
            _ => None,
        })
    };
    let pointer = |pos, pressed| {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    };
    let first = render(Vec::new());
    let split = text(&first, "Left.png + Right.png", 804.0).unwrap();
    let _ = render(pointer(split, true));
    let split_view = render(pointer(split, false));
    // Text above the Recent media heading belongs to the Display card.
    let display = |output: &egui::FullOutput| text(output, "Recent media", f32::MAX).unwrap().y;
    let bottom = display(&split_view);
    let left = text(&split_view, "Left.png", bottom).expect("left slot updated in the click frame");
    assert!(text(&split_view, "Right.png", bottom).is_some());
    assert!(text(&split_view, "Apply split", bottom).is_none());
    assert!(text(&split_view, "Previous.png", bottom).is_none());
    for label in ["Replace", "Side A", "Side B"] {
        assert!(text(&split_view, label, bottom).is_none());
    }

    let hover = render(vec![egui::Event::PointerMoved(left - vec2(0.0, 45.0))]);
    assert!(hover.shapes.iter().any(|shape| matches!(
        &shape.shape, egui::Shape::Circle(circle) if circle.radius == 22.0
            && circle.center.x > left.x + 25.0 && circle.center.y < left.y
    )));
    let full = text(&hover, "New.png", 804.0).unwrap();
    let away = render(vec![egui::Event::PointerMoved(full)]);
    assert!(!away.shapes.iter().any(|shape| matches!(
        &shape.shape, egui::Shape::Circle(circle) if circle.radius == 22.0
    )));
    let _ = render(pointer(full, true));
    let full_view = render(pointer(full, false));
    let bottom = display(&full_view);
    assert!(text(&full_view, "New.png", bottom).is_some());
    assert!(text(&full_view, "Apply split", bottom).is_none());
    let tab = text(&full_view, "Split screen", 200.0).unwrap();
    let _ = render(pointer(tab, true));
    let switched = render(pointer(tab, false));
    assert!(text(&switched, "Left.png", display(&switched)).is_some());
    assert!(desktop.split);
    assert!(
        matches!(desktop.pending, Some(Layout::Split(left, right)) if left.recent().id == 2 && right.recent().id == 3)
    );
}

#[test]
fn processing_progress_is_at_the_bottom_of_the_display_card() {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::with_context(&ctx);
    desktop.service = ServiceState::Running;
    desktop.playback_status = PlaybackStatus::Working("Encoding media…".into(), Some(0.5));
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(700.0, 510.0),
            )),
            ..Default::default()
        },
        |ctx| desktop.render_window(ctx),
    );
    let text_position = |output: &egui::FullOutput, text: &str| {
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(shape) if shape.galley.text() == text => Some(shape.pos),
                _ => None,
            })
            .expect("expected status text")
    };
    let playback = text_position(&output, "Processing media");
    let service = text_position(&output, "Service running");
    assert!(playback.x > 186.0 && service.x > 550.0);
    assert!((playback.y - service.y).abs() < 1.0 && service.y < 54.0);
    let display_card = |output: &egui::FullOutput| {
        let heading = text_position(output, "Display");
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Rect(rect) if rect.fill == SURFACE && rect.rect.contains(heading) => {
                    Some(rect.rect)
                }
                _ => None,
            })
            .expect("expected the Display card")
    };
    let display = display_card(&output);
    let choose = text_position(&output, "Choose media");
    let slot = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Rect(rect) if rect.fill == view::INSET && rect.rect.contains(choose) => {
                Some(rect.rect)
            }
            _ => None,
        })
        .expect("expected the full-screen media slot");
    assert!(display.bottom() - slot.bottom() <= 16.0);
    let progress = |output: &egui::FullOutput, display: egui::Rect| {
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Rect(rect)
                    if rect.fill == ACCENT
                        && rect.rect.height() == 6.0
                        && rect.rect.top() >= display.bottom() - 44.0
                        && rect.rect.bottom() <= display.bottom() - 23.0 =>
                {
                    Some(rect.rect)
                }
                _ => None,
            })
            .expect("expected the progress bar inside the existing media preview")
    };
    let track = progress(&output, display);
    let label = text_position(&output, "Encoding media…");
    let percentage = text_position(&output, "50%");
    assert!(slot.contains(label) && slot.contains(percentage) && slot.contains_rect(track));
    assert!(label.y < track.top() && percentage.x > label.x);
    assert!(!output.shapes.iter().any(|shape| matches!(
        &shape.shape, egui::Shape::Rect(rect) if rect.fill == ACCENT && rect.rect.top() < 54.0
            && rect.rect.left() > 186.0
    )));

    desktop.split = true;
    desktop.service = ServiceState::Absent;
    desktop.playback_status = PlaybackStatus::Working("Applying media…".into(), None);
    let split = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(700.0, 510.0),
            )),
            ..Default::default()
        },
        |ctx| desktop.render_window(ctx),
    );
    let split_display = display_card(&split);
    assert!((split_display.bottom() - display.bottom()).abs() < 1.0);
    let label = text_position(&split, "Applying media…");
    assert!(split_display.contains(label) && label.y < progress(&split, split_display).top());
    assert!(text_position(&split, "Standalone").x > 550.0);
}

#[test]
fn vertical_scrollbar_stays_at_the_edge_of_the_content_pane() {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::with_context(&ctx);
    desktop.page = Page::Settings;
    // The tallest tab, so a short window must scroll.
    desktop.settings_tab = SettingsTab::Playback;
    desktop.devices = Ok(models(&["1021", "1011"]));
    ctx.style_mut(|style| style.animation_time = 0.0);

    let mut render = |width, height| {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(width, height));
        ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![egui::Event::PointerMoved(egui::pos2(
                    width - 1.0,
                    height / 2.0,
                ))],
                ..Default::default()
            },
            |ctx| desktop.render_window(ctx),
        )
    };
    let scroll_track = |output: &egui::FullOutput, height: f32| {
        output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Rect(shape)
                if shape.rect.width() <= 10.0 && shape.rect.height() >= height - 60.0 =>
            {
                Some(shape.rect)
            }
            _ => None,
        })
    };
    for width in [700.0, 1500.0] {
        // Egui uses the previous frame's overflow state while laying out the scroll area.
        let _ = render(width, 1600.0);
        let tall = render(width, 1600.0);
        assert!(scroll_track(&tall, 1600.0).is_none());
        let _ = render(width, 510.0);
        let short = render(width, 510.0);
        let track = scroll_track(&short, 510.0).expect("short window should show a scroll track");
        assert_eq!(track.right(), width);
        assert_eq!(track.top(), 54.0);
        assert_eq!(track.bottom(), 510.0);
    }
}

#[test]
fn processing_keeps_playback_cards_in_place_through_all_phases() {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::with_context(&ctx);
    desktop.recent.clear();
    let mut card_positions = |split, status| {
        desktop.split = split;
        desktop.playback_status = status;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(700.0, 804.0),
                )),
                ..Default::default()
            },
            |ctx| desktop.render_window(ctx),
        );
        ["Brightness", "Recent media"].map(|label| {
            output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => Some(text.pos.y),
                    _ => None,
                })
                .unwrap()
        })
    };
    for split in [false, true] {
        let idle = card_positions(split, PlaybackStatus::Idle);
        for status in [
            PlaybackStatus::Working("Encoding media…".into(), Some(0.5)),
            PlaybackStatus::Working("Applying media…".into(), None),
            PlaybackStatus::Playing,
            PlaybackStatus::Failed("Playback error".into()),
        ] {
            assert_eq!(card_positions(split, status), idle);
        }
    }
}

#[test]
fn media_slots_have_the_shape_of_the_display_area() {
    use crate::playback::media::Format;
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let mut desktop = Desktop::with_context(&ctx);
    desktop.recent.clear();
    let cases = [
        (Format::Panorama, false, "Full screen", 2240.0 / 1080.0),
        (Format::Panorama, true, "Side A", 1120.0 / 1080.0),
        (Format::Stage, true, "Side B", 720.0 / 720.0),
        (Format::Holo, false, "Full screen", 640.0 / 480.0),
        (Format::Turris, false, "Full screen", 1280.0 / 720.0),
    ];
    let mut slot_bounds = |format, split, slot: &str| {
        desktop.display_format = format;
        desktop.split = split;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(1056.0, 804.0),
                )),
                ..Default::default()
            },
            |ctx| desktop.render_window(ctx),
        );
        let label = format!("{slot} · Choose media");
        output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find_map(|(_, node)| (node.label() == Some(label.as_str())).then(|| node.bounds()))
            .flatten()
            .unwrap_or_else(|| panic!("expected a media slot named {label}"))
    };
    for (format, split, slot, aspect) in cases {
        let bounds = slot_bounds(format, split, slot);
        // The preview fills the slot inside a 5 point padding.
        let shown = (bounds.width() - 10.0) / (bounds.height() - 10.0);
        assert!(
            (shown - aspect).abs() < 0.01,
            "{format:?} split={split}: slot aspect {shown}, display aspect {aspect}"
        );
        assert!(bounds.height() <= 320.0);
    }
    // Switching modes keeps the height, and the two halves side by side have
    // the shape of the whole display.
    let full = slot_bounds(Format::Panorama, false, "Full screen");
    let left = slot_bounds(Format::Panorama, true, "Side A");
    let right = slot_bounds(Format::Panorama, true, "Side B");
    assert!((full.height() - left.height()).abs() < 0.5);
    assert!(left.x1 <= right.x0);
    let pair = (left.width() - 10.0 + right.width() - 10.0) / (left.height() - 10.0);
    assert!((pair - 2240.0 / 1080.0).abs() < 0.01);
}

#[test]
fn crop_dialog_keeps_done_visible_at_the_right_and_confirms_the_selection() {
    let ctx = egui::Context::default();
    let _desktop = Desktop::with_context(&ctx);
    let mut editor = crop::Editor::new(
        &ctx,
        PathBuf::from("Media.png"),
        Target::HALF,
        render::Preview {
            image: image::RgbaImage::new(480, 270),
            duration: None,
            animated: false,
        },
        [0, 0, 0],
    );
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(700.0, 510.0));
    let input = |events| egui::RawInput {
        screen_rect: Some(screen),
        events,
        ..Default::default()
    };
    let _ = ctx.run(input(Vec::new()), |ctx| {
        editor.show(ctx);
    });
    let output = ctx.run(input(Vec::new()), |ctx| {
        editor.show(ctx);
    });
    let button = |label: &str| {
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    Some(egui::Rect::from_min_size(text.pos, text.galley.size()).center())
                }
                _ => None,
            })
            .expect("expected crop control")
    };
    let done = button("Done");
    let cancel = button("Cancel");
    assert!(done.x > cancel.x + 55.0 && done.x > 525.0);
    assert!(done.y > 400.0 && done.y < 486.0);
    assert!(button("Crop media").y > 24.0);
    let crop_center = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Rect(rect)
                if rect.stroke.color == egui::Color32::from_white_alpha(175) =>
            {
                Some(rect.rect.center())
            }
            _ => None,
        })
        .expect("expected the crop outline");
    let moved = crop_center + vec2(45.0, 0.0);
    for event in [
        egui::Event::PointerButton {
            pos: crop_center,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        },
        egui::Event::PointerMoved(moved),
        egui::Event::PointerButton {
            pos: moved,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        },
    ] {
        let _ = ctx.run(input(vec![event]), |ctx| {
            editor.show(ctx);
        });
    }
    let mut result = None;
    for pressed in [true, false] {
        let _ = ctx.run(
            input(vec![
                egui::Event::PointerMoved(done),
                egui::Event::PointerButton {
                    pos: done,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]),
            |ctx| result = editor.show(ctx),
        );
    }
    let Some(Some(source)) = result else {
        panic!("expected Done to confirm the crop")
    };
    assert_eq!(source.recent.target, Target::HALF);
    let render::Framing::Crop(crop) = source.framing else {
        panic!("expected a crop")
    };
    assert!(crop.left > 2_500);
}

#[test]
fn trimming_a_video_moves_the_start_and_loads_its_frame() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let _desktop = Desktop::with_context(&ctx);
    let loads = std::sync::Arc::new(AtomicUsize::new(0));
    let counter = loads.clone();
    let mut editor = crop::Editor::new(
        &ctx,
        PathBuf::from("Clip.mp4"),
        Target::FULL,
        render::Preview {
            image: image::RgbaImage::new(480, 270),
            duration: Some(10.0),
            animated: true,
        },
        [0, 0, 0],
    )
    .with_frames(std::sync::Arc::new(move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
        Ok(image::RgbaImage::new(480, 270))
    }));
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(700.0, 510.0));
    let mut run = |events| {
        let mut result = None;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ctx| result = editor.show(ctx),
        );
        (output, result)
    };
    let _ = run(Vec::new());
    let (output, _) = run(Vec::new());
    let track = output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find_map(|(_, node)| {
            node.label()
                .is_some_and(|label| label.starts_with("Trim 0:00.0 – 0:10.0"))
                .then(|| node.bounds())
        })
        .flatten()
        .expect("expected the trim control");
    let start = egui::pos2(track.x0 as f32 + 7.0, ((track.y0 + track.y1) / 2.0) as f32);
    let middle = egui::pos2(((track.x0 + track.x1) / 2.0) as f32, start.y);
    for event in [
        egui::Event::PointerMoved(start),
        egui::Event::PointerButton {
            pos: start,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        },
        egui::Event::PointerMoved(middle),
        egui::Event::PointerButton {
            pos: middle,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        },
    ] {
        let _ = run(vec![event]);
    }
    // The frame loads on a worker thread.
    for _ in 0..100 {
        if loads.load(Ordering::SeqCst) > 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(loads.load(Ordering::SeqCst) > 0);
    let (output, _) = run(Vec::new());
    let done = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == "Done" => {
                Some(egui::Rect::from_min_size(text.pos, text.galley.size()).center())
            }
            _ => None,
        })
        .unwrap();
    let mut result = None;
    for pressed in [true, false] {
        let (_, value) = run(vec![
            egui::Event::PointerMoved(done),
            egui::Event::PointerButton {
                pos: done,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        result = result.or(value);
    }
    let Some(Some(source)) = result else {
        panic!("expected Done to confirm the trim")
    };
    assert!((source.clip.start - 5.0).abs() < 0.2, "{:?}", source.clip);
    assert_eq!(source.clip.end, None);
    assert_eq!(source.clip.length().map(f64::round), Some(5.0));
}

#[test]
fn interface_text_cannot_be_selected() {
    let ctx = egui::Context::default();
    let _desktop = Desktop::with_context(&ctx);
    assert!(!ctx.style().interaction.selectable_labels);
}

#[test]
fn fit_mode_picks_the_background_from_the_image() {
    let ctx = egui::Context::default();
    let _desktop = Desktop::with_context(&ctx);
    let teal = image::Rgba([0, 128, 128, 255]);
    let mut editor = crop::Editor::new(
        &ctx,
        PathBuf::from("Media.png"),
        Target::HALF,
        render::Preview {
            image: image::RgbaImage::from_pixel(480, 270, teal),
            duration: None,
            animated: false,
        },
        [0, 0, 0],
    );
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(700.0, 510.0));
    let run = |editor: &mut crop::Editor, events| {
        let mut result = None;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ctx| result = editor.show(ctx),
        );
        (output, result)
    };
    let text_at = |output: &egui::FullOutput, label: &str| {
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    Some(egui::Rect::from_min_size(text.pos, text.galley.size()).center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("expected {label}"))
    };
    let click = |at: egui::Pos2| {
        [true, false].map(|pressed| {
            vec![
                egui::Event::PointerMoved(at),
                egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        })
    };
    let _ = run(&mut editor, Vec::new());
    let (output, _) = run(&mut editor, Vec::new());
    for events in click(text_at(&output, "Fit to frame")) {
        let _ = run(&mut editor, events);
    }
    let (output, _) = run(&mut editor, Vec::new());
    for events in click(text_at(&output, "Pick from image")) {
        let _ = run(&mut editor, events);
    }
    // The preview fills the middle of the canvas, so its center is image.
    let (output, _) = run(&mut editor, Vec::new());
    let middle = text_at(&output, "Background").y + 150.0;
    for events in click(egui::pos2(350.0, middle)) {
        let _ = run(&mut editor, events);
    }
    let (output, _) = run(&mut editor, Vec::new());
    let mut result = None;
    for events in click(text_at(&output, "Done")) {
        result = run(&mut editor, events).1;
    }
    let Some(Some(source)) = result else {
        panic!("expected Done to confirm the framing")
    };
    assert_eq!(
        source.framing,
        render::Framing::Fit {
            background: [0, 128, 128]
        }
    );
}

#[test]
fn overlay_push_waits_for_the_edits_to_settle() {
    let edited = Instant::now();
    assert!(!overlay_due(None, edited));
    assert!(!overlay_due(
        Some(edited),
        edited + Duration::from_millis(499)
    ));
    assert!(overlay_due(
        Some(edited),
        edited + Duration::from_millis(500)
    ));
}
