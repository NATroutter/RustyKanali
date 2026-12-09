use crate::error::ErrorKind;
use crate::overlay::model::format_key;
use crate::overlay::text::Values;

use super::super::system_info::canvas::Background;
use super::super::system_info::page::ApplyState;
use super::super::system_info::web_sources;
use super::super::system_info::widgets::{Icon, paint_icon};

/// How long "Shapes applied to the display." stays.
const SHAPES_APPLIED_NOTICE: Duration = Duration::from_secs(4);
use eframe::egui::{
    self, Align, Align2, Color32, CursorIcon, FontId, Frame, Image, Pos2, Rect, Response, RichText,
    ScrollArea, Sense, Stroke, StrokeKind, TextureHandle, Ui, Vec2, pos2, vec2,
};

use super::{
    Desktop, Layout, Page, PlaybackStatus, Recent, ServiceState, Slot, card, heading, section,
};
use std::time::{Duration, Instant};

pub(in crate::desktop) const ACCENT: Color32 = Color32::from_rgb(244, 83, 91);
pub(in crate::desktop) const SURFACE: Color32 = Color32::from_rgb(26, 28, 35);
pub(in crate::desktop) const BORDER: Color32 = Color32::from_rgb(40, 43, 53);
pub(in crate::desktop) const MUTED: Color32 = Color32::from_rgb(157, 164, 178);
pub(in crate::desktop) const GREEN: Color32 = Color32::from_rgb(87, 211, 153);
pub(in crate::desktop) const AMBER: Color32 = Color32::from_rgb(241, 179, 97);
const NAV: Color32 = Color32::from_rgb(16, 17, 22);
pub(in crate::desktop) const CANVAS: Color32 = Color32::from_rgb(20, 22, 28);
pub(in crate::desktop) const INSET: Color32 = Color32::from_rgb(19, 21, 27);
pub(in crate::desktop) const TEXT: Color32 = Color32::from_rgb(245, 246, 249);
pub(in crate::desktop) const HOVER: Color32 = Color32::from_rgb(34, 37, 46);
pub(in crate::desktop) const SELECTED: Color32 = Color32::from_rgb(43, 28, 35);
const RED_BUTTON: Color32 = Color32::from_rgb(167, 40, 52);
/// Space between a media slot's border and its preview.
const SLOT_PADDING: f32 = 5.0;
/// Media slots taller than this are narrowed to keep their shape.
const MAX_SLOT_HEIGHT: f32 = 320.0;

/// The fonts the display firmware has, so the editor preview matches it.
const FIRMWARE_FONTS: [(&str, &[u8]); 4] = [
    (
        "roboto-regular",
        include_bytes!("../../assets/fonts/Roboto-Regular.ttf"),
    ),
    (
        "roboto-bold",
        include_bytes!("../../assets/fonts/Roboto-Bold.ttf"),
    ),
    (
        "roboto-medium",
        include_bytes!("../../assets/fonts/Roboto-Medium.ttf"),
    ),
    (
        "roboto-light",
        include_bytes!("../../assets/fonts/Roboto-Light.ttf"),
    ),
];

/// System fonts with symbols such as ✓ that the built-in fonts lack. The
/// first one found is used.
const SYMBOL_FONTS: [&str; 3] = [
    "C:\\Windows\\Fonts\\seguisym.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf",
];

/// Adds each firmware font as a named family next to the default fonts.
/// Every family falls back to the default fonts and a system symbol font.
fn register_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let mut fallback = fonts
        .families
        .get(&egui::FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    if let Some(bytes) = SYMBOL_FONTS
        .iter()
        .find_map(|path| std::fs::read(path).ok())
    {
        fonts.font_data.insert(
            "symbols".to_owned(),
            std::sync::Arc::new(egui::FontData::from_owned(bytes)),
        );
        fallback.push("symbols".to_owned());
        for family in fonts.families.values_mut() {
            family.push("symbols".to_owned());
        }
    }
    for (name, bytes) in FIRMWARE_FONTS {
        fonts.font_data.insert(
            name.to_owned(),
            std::sync::Arc::new(egui::FontData::from_static(bytes)),
        );
        let mut family = vec![name.to_owned()];
        family.extend(fallback.iter().cloned());
        fonts
            .families
            .insert(egui::FontFamily::Name(name.into()), family);
    }
    ctx.set_fonts(fonts);
}

pub(super) fn configure_style(ctx: &egui::Context) {
    register_fonts(ctx);
    let mut visuals = egui::Visuals::dark();
    visuals.override_text_color = Some(TEXT);
    visuals.panel_fill = CANVAS;
    visuals.window_fill = SURFACE;
    visuals.window_stroke = Stroke::new(1.0_f32, BORDER);
    visuals.extreme_bg_color = INSET;
    visuals.selection.bg_fill = SELECTED;
    visuals.selection.stroke.color = ACCENT;
    for (widget, color) in [
        (&mut visuals.widgets.inactive, HOVER),
        (&mut visuals.widgets.hovered, Color32::from_rgb(47, 51, 62)),
        (&mut visuals.widgets.active, Color32::from_rgb(58, 61, 73)),
        (&mut visuals.widgets.open, HOVER),
    ] {
        widget.corner_radius = 8.into();
        widget.bg_stroke = Stroke::new(1.0_f32, BORDER);
        widget.bg_fill = color;
        widget.weak_bg_fill = color;
    }
    ctx.set_visuals(visuals);
    ctx.style_mut(|style| {
        style.spacing.item_spacing = vec2(10.0, 9.0);
        style.spacing.button_padding = vec2(14.0, 7.0);
        style.spacing.interact_size.y = 36.0;
        // Labels are interface text. Only toast messages opt back in, so
        // errors can be copied.
        style.interaction.selectable_labels = false;
        style
            .text_styles
            .insert(egui::TextStyle::Body, FontId::proportional(14.0));
        style
            .text_styles
            .insert(egui::TextStyle::Button, FontId::proportional(14.0));
    });
}

impl Desktop {
    pub(super) fn render_window(&mut self, ctx: &egui::Context) {
        // The left panel reserves its full height before the top bar is laid out.
        egui::SidePanel::left("sidebar")
            .resizable(false)
            .exact_width(186.0)
            .show_separator_line(false)
            .frame(
                Frame::new()
                    .fill(NAV)
                    .inner_margin(egui::Margin::symmetric(14, 15)),
            )
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    if let Some(logo) = &self.logo {
                        ui.add(Image::new((logo.id(), vec2(151.0, 26.0))).alt_text("RustyKanali"));
                    } else {
                        section(ui, "RustyKanali");
                    }
                });
                ui.add_space(24.0);
                for (page, label) in [
                    (Page::Playback, "Playback"),
                    (Page::SystemInfo, "System info"),
                    (Page::Settings, "Settings"),
                ] {
                    if nav_item(ui, page, label, self.page == page).clicked() {
                        self.page = page;
                    }
                }
                ui.with_layout(egui::Layout::bottom_up(Align::Min), |ui| {
                    if nav_item(ui, Page::About, "About", self.page == Page::About).clicked() {
                        self.page = Page::About;
                    }
                });
            });
        egui::TopBottomPanel::top("service-status")
            .exact_height(54.0)
            .show_separator_line(false)
            .frame(
                Frame::new()
                    .fill(NAV)
                    .inner_margin(egui::Margin::symmetric(30, 0)),
            )
            .show(ctx, |ui| self.topbar(ui));
        egui::CentralPanel::default()
            .frame(Frame::new().fill(CANVAS))
            .show(ctx, |ui| {
                // Dragging in the editor moves elements, so the page does not
                // scroll by dragging there.
                let source = if self.page == Page::SystemInfo {
                    super::super::system_info::widgets::NO_DRAG
                } else {
                    egui::scroll_area::ScrollSource::ALL
                };
                ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .scroll_source(source)
                    .show(ui, |ui| {
                        Frame::new()
                            .inner_margin(egui::Margin::symmetric(30, 24))
                            .show(ui, |ui| {
                                // The editor uses the whole width for its canvas.
                                let width = if self.page == Page::SystemInfo {
                                    ui.available_width()
                                } else {
                                    ui.available_width().min(1040.0)
                                };
                                ui.with_layout(egui::Layout::top_down(Align::Center), |ui| {
                                    ui.allocate_ui_with_layout(
                                        vec2(width, 0.0),
                                        egui::Layout::top_down(Align::Min),
                                        |ui| {
                                            ui.set_width(width);
                                            self.update_notice(ui);
                                            match self.page {
                                                Page::Playback => self.playback_page(ui),
                                                Page::SystemInfo => self.system_info_page(ui),
                                                Page::Settings => self.settings_page(ui),
                                                Page::About => self.about_page(ui),
                                            }
                                        },
                                    );
                                });
                            });
                    });
            });
    }

    fn system_info_page(&mut self, ui: &mut Ui) {
        let format = self.playback_format();
        if format != self.editor_format {
            // Undo steps belong to the layout of the previous format.
            self.editor.forget();
            self.editor_format = format;
        }
        if !self.web_requested {
            // Each source of the layout once when the page opens, so the
            // preview and the fields tree have data.
            self.web_requested = true;
            let used: Vec<_> = self
                .system_info
                .layouts
                .get(format_key(format))
                .map(|layout| {
                    web_sources::used_by(&self.system_info.web_sources, layout)
                        .into_iter()
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            for source in used {
                self.request_source(source);
            }
        }
        let display_name = self
            .devices
            .as_ref()
            .ok()
            .and_then(|models| models.iter().find(|model| model.format == format))
            .map_or_else(|| format_name(format), |model| model.name);
        let live = self.sensors_error.is_none() && !self.sensors.is_empty();
        // Placeholder values only show until the first sensor reading.
        let values = if !self.readings.is_empty() {
            Values::Live(&self.readings)
        } else {
            Values::Placeholder
        };
        // The thumbnails of the active media, one per side for split media.
        let background = match &self.active {
            Some(Layout::Full(item)) => {
                thumbnail(&self.recent, item.id).map_or(Background::None, Background::Full)
            }
            Some(Layout::Split(left, right)) => Background::Split(
                thumbnail(&self.recent, left.id),
                thumbnail(&self.recent, right.id),
            ),
            None => Background::None,
        };
        let apply = if self.shapes_applying {
            match &self.playback_status {
                PlaybackStatus::Working(message, fraction) => {
                    ApplyState::Working(message.clone(), *fraction)
                }
                _ => ApplyState::Working("Waiting for the display…".into(), None),
            }
        } else if let Some(applied) = self.shapes_applied
            && applied.elapsed() < SHAPES_APPLIED_NOTICE
        {
            ui.ctx()
                .request_repaint_after(SHAPES_APPLIED_NOTICE.saturating_sub(applied.elapsed()));
            ApplyState::Applied
        } else {
            ApplyState::Idle
        };
        let text_status = if !self.system_info.enabled {
            Ok("Text off".to_owned())
        } else if let Some(error) = &self.overlay_error {
            Err(format!("Text not sent: {error}"))
        } else if !self.can_control_display() {
            Err("Text not sent: no display is connected".to_owned())
        } else if self.overlay_push || self.overlay_dirty.is_some() {
            Ok("Sending text…".to_owned())
        } else {
            Ok("Text sent".to_owned())
        };
        let playing = self.active.is_some();
        let outcome = super::super::system_info::page::show(
            ui,
            super::super::system_info::page::PageState {
                info: &mut self.system_info,
                editor: &mut self.editor,
                format,
                display_name,
                live,
                background,
                values,
                sensors: &self.sensors,
                sensors_error: self.sensors_error.as_deref(),
                playing,
                apply,
                text_status,
                web_responses: &self.web_responses,
                web_values: &self.web_values,
            },
        );
        for name in outcome.request_sources {
            if let Some(source) = web_sources::find(&self.system_info.web_sources, &name) {
                self.request_source(source.clone());
            }
        }
        for source in outcome.request_drafts {
            self.request_source(source);
        }
        if outcome.apply_shapes {
            self.apply_shapes();
        }
        if outcome.changed {
            self.overlay_dirty = Some(Instant::now());
        }
        if outcome.test_source {
            // Read the new address on the next update.
            self.next_sensors = Instant::now();
            ui.ctx().request_repaint();
        }
        for error in outcome.errors {
            self.toasts.push(super::Level::Error, error);
        }
    }

    fn update_notice(&mut self, ui: &mut Ui) {
        let Some(release) = &self.update_available else {
            return;
        };
        let version = release.version.clone();
        let installable = release.installer.is_some() && super::update::can_install();
        let mut ignore = false;
        let mut install = false;
        card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(format!("RustyKanali v{version} is available")).strong());
                let idle = self.update_download.is_none();
                ignore = ui.add_enabled(idle, egui::Button::new("Ignore")).clicked();
                if installable {
                    install = ui
                        .add_enabled(idle, primary("Install update"))
                        .on_hover_text(
                            "Download, verify and install the update, then reopen RustyKanali",
                        )
                        .clicked();
                } else if ui.add(primary("Open latest release")).clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(concat!(
                        env!("CARGO_PKG_REPOSITORY"),
                        "/releases/latest"
                    )));
                }
            });
            if let Some(progress) = &self.update_download {
                let (label, fraction) = super::update_progress(progress.as_ref());
                ui.label(RichText::new(label).color(MUTED));
                show_progress(ui, fraction);
            }
        });
        if install {
            self.download_update();
        }
        if ignore {
            match crate::settings::ignore_release(&version) {
                Ok(()) => self.update_available = None,
                Err(error) => self.toasts.push(super::Level::Error, error.to_string()),
            }
        }
    }

    fn about_page(&self, ui: &mut Ui) {
        heading(ui, "About");
        ui.add_space(4.0);
        card(ui, |ui| {
            ui.horizontal(|ui| {
                if let Some(logo) = &self.logo {
                    ui.add(Image::new((logo.id(), vec2(186.0, 32.0))).alt_text("RustyKanali"));
                } else {
                    section(ui, "RustyKanali");
                }
                Frame::new()
                    .fill(INSET)
                    .corner_radius(6)
                    .stroke(Stroke::new(1.0_f32, BORDER))
                    .inner_margin(egui::Margin::symmetric(8, 4))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(concat!("v", env!("CARGO_PKG_VERSION")))
                                .monospace()
                                .color(MUTED),
                        );
                    });
            });
            ui.label(concat!(env!("CARGO_PKG_DESCRIPTION"), " on Windows."));
            ui.label(RichText::new(concat!("By ", env!("CARGO_PKG_AUTHORS"))).color(MUTED));
        });
        card(ui, |ui| {
            section(ui, "Project links");
            let repository = env!("CARGO_PKG_REPOSITORY");
            ui.hyperlink_to("Source code on GitHub", repository);
            ui.hyperlink_to("Releases", format!("{repository}/releases"));
            ui.hyperlink_to("Report an issue", format!("{repository}/issues/new"));
        });
        card(ui, |ui| {
            section(ui, "Credits");
            ui.hyperlink_to("FFmpeg · Media processing", "https://ffmpeg.org/");
            ui.hyperlink_to(
                "TRYX Linux GUI · USB protocol reference",
                "https://github.com/DXVSI/Tryx-Linux-GUI/tree/production/protocol/wire-v1",
            );
        });
    }

    fn topbar(&self, ui: &mut Ui) {
        let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 54.0), Sense::hover());
        let service_color = match self.service {
            ServiceState::Running => GREEN,
            ServiceState::Absent | ServiceState::Stopped if self.standalone_active => GREEN,
            ServiceState::Absent => MUTED,
            _ => AMBER,
        };
        let painter = ui.painter();
        let service = painter.text(
            bar.right_center(),
            Align2::RIGHT_CENTER,
            topbar_service(self.service, self.standalone_active),
            FontId::proportional(13.0),
            MUTED,
        );
        painter.circle_filled(
            pos2(service.left() - 10.0, bar.center().y),
            3.5,
            service_color,
        );

        let usb_error = self
            .devices
            .as_ref()
            .err()
            .filter(|error| error.kind() == ErrorKind::DisplayNotIdentified);
        let waiting = self.pending.is_some() && !self.can_control_display();
        let (color, message) = match &self.playback_status {
            PlaybackStatus::Working(_, _) => (ACCENT, "Processing media".into()),
            _ if usb_error.is_some() => (AMBER, "Display USB error".into()),
            _ if waiting => (AMBER, "Media queued".into()),
            PlaybackStatus::Idle => (MUTED, "Playback idle".into()),
            PlaybackStatus::Playing if !self.can_control_display() => {
                (AMBER, "Display unavailable".into())
            }
            PlaybackStatus::Playing => (
                GREEN,
                self.active.as_ref().map_or_else(
                    || "Playing".into(),
                    |layout| format!("Playing · {}", layout_name(layout)),
                ),
            ),
            PlaybackStatus::Recovering(_) => (AMBER, "Reconnecting display".into()),
            PlaybackStatus::Failed(_) => (AMBER, "Playback failed".into()),
        };
        let status = Rect::from_min_max(bar.min, pos2(service.left() - 30.0, bar.bottom()));
        let line = Rect::from_center_size(
            pos2((status.left() + status.right()) / 2.0 + 8.0, bar.center().y),
            vec2((status.width() - 16.0).max(0.0), 22.0),
        );
        painter.circle_filled(pos2(status.left() + 4.0, bar.center().y), 3.5, color);
        paint_label(ui, line, &message, 13.0);
        let mut tooltip = match (&self.playback_status, usb_error) {
            (PlaybackStatus::Working(detail, _), _) => detail.clone(),
            (_, Some(error)) => error.to_string(),
            (PlaybackStatus::Failed(detail) | PlaybackStatus::Recovering(detail), _) => {
                detail.clone()
            }
            _ => message,
        };
        if waiting {
            tooltip.push_str("\nThe selected media will apply when the display is available.");
        } else if self.work_busy && self.pending.is_some() {
            tooltip.push_str("\nNext selection queued");
        }
        ui.interact(status, ui.id().with("playback-status"), Sense::hover())
            .on_hover_text(tooltip);
    }

    fn playback_page(&mut self, ui: &mut Ui) {
        heading(ui, "Playback");
        ui.add_space(4.0);
        card(ui, |ui| {
            let supports_split = self.playback_format().supports_split();
            if !supports_split {
                self.split = false;
            }
            let previous_mode = self.split;
            ui.horizontal(|ui| {
                section(ui, "Display");
                if supports_split {
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        segmented(ui, 225.0, ["Full screen", "Split screen"], &mut self.split);
                    });
                }
            });
            if self.split != previous_mode {
                self.queue_layout(self.split);
            }
            ui.add_space(4.0);
            // Each slot has the shape of the screen area its media fills. Both
            // modes use the same height, so the two split slots side by side
            // have the shape of the whole display.
            let (width, height) = self.playback_format().dimensions();
            let aspect = width as f32 / height as f32;
            let mut room = ui.available_width() - 2.0 * SLOT_PADDING;
            if supports_split {
                room -= ui.spacing().item_spacing.x + 2.0 * SLOT_PADDING;
            }
            let slot_height = (room / aspect + 2.0 * SLOT_PADDING).min(MAX_SLOT_HEIGHT);
            let media = if self.split {
                let aspect = aspect / 2.0;
                ui.columns(2, |columns| {
                    let left = self.media_slot(&mut columns[0], Slot::Left, slot_height, aspect);
                    let right = self.media_slot(&mut columns[1], Slot::Right, slot_height, aspect);
                    left.union(right)
                })
            } else {
                self.media_slot(ui, Slot::Full, slot_height, aspect)
            };
            if let PlaybackStatus::Working(message, fraction) = &self.playback_status {
                media_progress(ui, media, message, *fraction);
            }
        });
        card(ui, |ui| self.brightness_control(ui));
        card(ui, |ui| self.recent_card(ui));
    }

    /// Draws a media slot whose preview has the `aspect` ratio of the screen
    /// area it fills. The slots of a split hug the middle of the card.
    fn media_slot(&mut self, ui: &mut Ui, slot: Slot, height: f32, aspect: f32) -> Rect {
        let index = slot as usize;
        let name = self.choices[index]
            .as_ref()
            .map(|choice| choice.recent().name.as_str());
        let width =
            ((height - 2.0 * SLOT_PADDING) * aspect + 2.0 * SLOT_PADDING).min(ui.available_width());
        let align = match slot {
            Slot::Full => Align::Center,
            Slot::Left => Align::Max,
            Slot::Right => Align::Min,
        };
        let (rect, response) = ui
            .with_layout(egui::Layout::top_down(align), |ui| {
                ui.allocate_exact_size(vec2(width, height), Sense::click())
            })
            .inner;
        let response = response.on_hover_cursor(CursorIcon::PointingHand);
        response.widget_info(|| {
            let action = if name.is_some() {
                "Replace media"
            } else {
                "Choose media"
            };
            egui::WidgetInfo::labeled(
                egui::WidgetType::Button,
                true,
                format!("{} · {action}", slot.label()),
            )
        });
        let p = ui.painter();
        let surface = if response.hovered() { HOVER } else { INSET };
        p.rect_filled(rect, 9, surface);
        if let Some(texture) = &self.previews[index] {
            paint_photo(ui, rect.shrink(SLOT_PADDING), texture, true);
        }
        let processing = matches!(self.playback_status, PlaybackStatus::Working(_, _));
        if let Some(name) = name {
            if !processing {
                let footer = Rect::from_min_max(
                    pos2(rect.left() + 1.0, rect.bottom() - 34.0),
                    rect.max - vec2(1.0, 1.0),
                );
                let rounding = egui::CornerRadius {
                    nw: 0,
                    ne: 0,
                    ..9.into()
                };
                p.rect_filled(footer, rounding, Color32::from_black_alpha(212));
                paint_label(ui, footer.shrink2(vec2(12.0, 5.0)), name, 14.0);
            }
            if response.hovered() {
                media_picker_icon(ui, rect.center(), 22.0);
            }
        } else {
            let center = rect.center() - vec2(0.0, if processing { 20.0 } else { 9.0 });
            media_picker_icon(ui, center, 16.0);
            p.text(
                center + vec2(0.0, 28.0),
                Align2::CENTER_CENTER,
                "Choose media",
                FontId::proportional(14.0),
                TEXT,
            );
        }
        let line = if response.hovered() || response.has_focus() {
            ACCENT
        } else {
            BORDER
        };
        p.rect_stroke(rect, 9, Stroke::new(1.0_f32, line), StrokeKind::Inside);
        if response.clicked() {
            self.choose_media(slot);
        }
        rect
    }

    fn brightness_control(&mut self, ui: &mut Ui) {
        let width = ui.available_width();
        let value_width = if self.brightness.is_some() {
            43.0
        } else {
            77.0
        };
        let label_width = 119.0;
        let rail_width =
            (width - label_width - value_width - ui.spacing().item_spacing.x * 2.0).max(1.0);
        let mut level = self.brightness.unwrap_or(0);
        let enabled = self.brightness.is_some();
        ui.allocate_ui_with_layout(
            vec2(width, 31.0),
            egui::Layout::left_to_right(Align::Center),
            |ui| {
                let (label, _) = ui.allocate_exact_size(vec2(label_width, 31.0), Sense::hover());
                sun_icon(ui, pos2(label.left() + 9.0, label.center().y), MUTED);
                ui.painter().text(
                    pos2(label.left() + 28.0, label.center().y),
                    Align2::LEFT_CENTER,
                    "Brightness",
                    FontId::proportional(16.0),
                    TEXT,
                );
                if brightness_slider(ui, &mut level, enabled, rail_width).changed() {
                    self.brightness = Some(level);
                    self.brightness_write =
                        Some((level, Instant::now() + Duration::from_millis(300)));
                }
                ui.allocate_ui_with_layout(
                    vec2(value_width, 31.0),
                    egui::Layout::right_to_left(Align::Center),
                    |ui| {
                        if enabled {
                            let (badge, _) =
                                ui.allocate_exact_size(vec2(42.0, 25.0), Sense::hover());
                            ui.painter().rect_filled(badge, 6, INSET);
                            ui.painter().text(
                                badge.center(),
                                Align2::CENTER_CENTER,
                                format!("{level}%"),
                                FontId::monospace(12.0),
                                TEXT,
                            );
                        } else if self.can_control_display()
                            && (self.read_display || self.work_busy)
                        {
                            ui.spinner();
                        } else if self.can_control_display() {
                            if ui.button("Refresh").clicked() {
                                self.read_display = true;
                            }
                        } else {
                            ui.label(RichText::new("Offline").color(MUTED));
                        }
                    },
                );
            },
        );
        if let Some(error) = &self.display_error {
            ui.label(RichText::new(error).color(AMBER));
        }
    }

    fn recent_card(&mut self, ui: &mut Ui) {
        section(ui, "Recent media");
        let format = self.playback_format();
        let compatible =
            |tile: &RecentTile| tile.layout.items().all(|item| item.target.format == format);
        if !self.recent.iter().any(compatible) {
            let hint = if format.supports_split() {
                "Media and split presets you apply will appear here."
            } else {
                "Media you apply will appear here."
            };
            ui.label(RichText::new(hint).color(MUTED));
            return;
        }
        let spacing = ui.spacing().item_spacing.x;
        let width = ui.available_width();
        let viewport = (width - 2.0 * (ARROW_WIDTH + spacing)).max(1.0);
        let step = (viewport / (RecentTile::WIDTH + spacing)).floor().max(1.0)
            * (RecentTile::WIDTH + spacing);
        let row_height = RecentTile::HEIGHT + 2.0;
        let mut selected = None;
        let mut removing = None;
        ui.allocate_ui_with_layout(
            vec2(width, row_height),
            egui::Layout::left_to_right(Align::Center),
            |ui| {
                if carousel_arrow(ui, -1.0, row_height, self.recent_offset > 1.0).clicked() {
                    self.move_recent = Some(CarouselMotion::new(
                        self.recent_offset,
                        (self.recent_offset - step).max(0.0),
                    ));
                }
                let mut scroll = ScrollArea::horizontal()
                    .id_salt("recent-media")
                    .max_width(viewport)
                    .max_height(row_height)
                    .auto_shrink([false, false])
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
                if let Some(motion) = &self.move_recent {
                    let (offset, done) = motion.position();
                    scroll = scroll.horizontal_scroll_offset(offset);
                    if done {
                        self.move_recent = None;
                    } else {
                        ui.ctx().request_repaint();
                    }
                }
                let output = scroll.show(ui, |ui| {
                    ui.allocate_ui_with_layout(
                        vec2(0.0, row_height),
                        egui::Layout::left_to_right(Align::Center),
                        |ui| {
                            for tile in self.recent.iter().filter(|tile| compatible(tile)) {
                                let active = self.active.as_ref().is_some_and(|active| {
                                    active
                                        .items()
                                        .map(|item| item.id)
                                        .eq(tile.layout.items().map(|item| item.id))
                                });
                                match tile.show(ui, active) {
                                    Some(TileClick::Play) => {
                                        selected = Some(tile.layout.clone());
                                    }
                                    Some(TileClick::Remove) => {
                                        removing = Some(tile.layout.clone());
                                    }
                                    None => {}
                                }
                            }
                        },
                    );
                });
                self.recent_offset = output.state.offset.x;
                let max_offset = (output.content_size.x - output.inner_rect.width()).max(0.0);
                if carousel_arrow(ui, 1.0, row_height, self.recent_offset + 1.0 < max_offset)
                    .clicked()
                {
                    self.move_recent = Some(CarouselMotion::new(
                        self.recent_offset,
                        (self.recent_offset + step).min(max_offset),
                    ));
                    ui.ctx().request_repaint();
                }
            },
        );
        if let Some(layout) = selected {
            self.play_recent(layout);
        }
        if removing.is_some() {
            self.remove_recent = removing;
        }
    }
}

pub(in crate::desktop) fn toggle_switch(ui: &mut Ui, label: &str, on: bool, enabled: bool) -> bool {
    ui.add_enabled_ui(enabled, |ui| {
        let (_, row) = ui.allocate_space(vec2(44.0, 36.0));
        let switch = Rect::from_center_size(row.center(), vec2(44.0, 24.0));
        let response = ui.interact(switch, ui.id().with(label), Sense::click());
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::Checkbox, enabled, on, label)
        });
        let hovered = response.hovered() && ui.rect_contains_pointer(switch);
        let fill = if on {
            RED_BUTTON
        } else if hovered {
            HOVER
        } else {
            INSET
        };
        let stroke = if response.has_focus() || (on && hovered) {
            ACCENT
        } else {
            BORDER
        };
        let thumb_x = if on {
            switch.right() - 12.0
        } else {
            switch.left() + 12.0
        };
        let painter = ui.painter();
        painter.rect(
            switch,
            12,
            fill,
            Stroke::new(1.0_f32, stroke),
            StrokeKind::Inside,
        );
        painter.circle_filled(
            pos2(thumb_x, switch.center().y),
            7.5,
            if on { TEXT } else { MUTED },
        );
        if hovered {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        // Egui looks for nearby widgets just outside their bounds. For a pointer
        // click, require the release to be on the switch itself.
        response.clicked()
            && (!response.clicked_by(egui::PointerButton::Primary)
                || response
                    .interact_pointer_pos()
                    .is_some_and(|pos| switch.contains(pos)))
    })
    .inner
}

fn media_progress(ui: &Ui, media: Rect, message: &str, fraction: Option<f32>) {
    let bounds = media.shrink(5.0);
    let footer = Rect::from_min_max(pos2(bounds.left(), bounds.bottom() - 39.0), bounds.max);
    let painter = ui.painter();
    painter.rect_filled(footer, 7, INSET);
    painter.rect_stroke(footer, 7, Stroke::new(1.0_f32, BORDER), StrokeKind::Inside);

    let left = footer.left() + 11.0;
    let right = footer.right() - 11.0;
    let label_right = if let Some(value) = fraction {
        painter
            .text(
                pos2(right, footer.top() + 13.0),
                Align2::RIGHT_CENTER,
                format!("{:.0}%", value * 100.0),
                FontId::monospace(12.0),
                MUTED,
            )
            .left()
            - 10.0
    } else {
        right
    };
    paint_label(
        ui,
        Rect::from_min_max(
            pos2(left, footer.top() + 3.0),
            pos2(label_right, footer.top() + 23.0),
        ),
        message,
        13.0,
    );
    let track = Rect::from_min_max(
        pos2(left, footer.bottom() - 13.0),
        pos2(right, footer.bottom() - 7.0),
    );
    paint_progress(ui, track, fraction);
}

fn media_picker_icon(ui: &Ui, center: Pos2, radius: f32) {
    let painter = ui.painter();
    painter.circle_filled(
        center,
        radius,
        Color32::from_rgba_unmultiplied(19, 21, 27, 225),
    );
    painter.circle_stroke(
        center,
        radius,
        Stroke::new(1.0_f32, Color32::from_white_alpha(48)),
    );
    let points = [
        vec2(-8.0, 6.0),
        vec2(-8.0, -6.0),
        vec2(-3.0, -6.0),
        vec2(-1.0, -3.0),
        vec2(7.0, -3.0),
        vec2(7.0, -0.5),
        vec2(9.0, -0.5),
        vec2(6.5, 6.0),
        vec2(-8.0, 6.0),
        vec2(-5.5, -0.5),
        vec2(7.0, -0.5),
    ];
    painter.add(egui::Shape::line(
        points.map(|offset| center + offset).to_vec(),
        Stroke::new(1.5_f32, TEXT),
    ));
}

/// A display name for a format when no display of it is connected.
fn format_name(format: crate::playback::media::Format) -> &'static str {
    use crate::playback::media::Format;
    match format {
        Format::Panorama => "PANORAMA",
        Format::Stage => "STAGE",
        Format::Holo => "HOLO",
        Format::Turris => "TURRIS",
    }
}

fn nav_item(ui: &mut Ui, page: Page, label: &str, selected: bool) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 43.0), Sense::click());
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, selected, label)
    });
    let p = ui.painter();
    if selected || response.hovered() || response.has_focus() {
        p.rect_filled(rect, 8, if selected { SELECTED } else { SURFACE });
    }
    if selected {
        p.rect_filled(
            Rect::from_center_size(pos2(rect.left() + 3.0, rect.center().y), vec2(3.0, 21.0)),
            2,
            ACCENT,
        );
    }
    let icon_color = if selected { ACCENT } else { MUTED };
    let icon = pos2(rect.left() + 23.0, rect.center().y);
    match page {
        Page::Playback => {
            p.add(egui::Shape::convex_polygon(
                vec![
                    icon + vec2(-5.0, -7.0),
                    icon + vec2(7.0, 0.0),
                    icon + vec2(-5.0, 7.0),
                ],
                icon_color,
                Stroke::NONE,
            ));
        }
        Page::SystemInfo => {
            for (x, height) in [(-5.0, 6.0), (0.0, 12.0), (5.0, 9.0)] {
                p.rect_filled(
                    Rect::from_min_max(
                        icon + vec2(x - 1.5, 7.0 - height),
                        icon + vec2(x + 1.5, 7.0),
                    ),
                    1,
                    icon_color,
                );
            }
        }
        Page::Settings => {
            for (y, x) in [(-5.0, 2.5), (0.0, -2.5), (5.0, 2.5)] {
                p.line_segment(
                    [icon + vec2(-7.0, y), icon + vec2(7.0, y)],
                    Stroke::new(1.3_f32, icon_color),
                );
                p.circle_filled(icon + vec2(x, y), 2.15, icon_color);
            }
        }
        Page::About => {
            let stroke = Stroke::new(1.4_f32, icon_color);
            p.circle_stroke(icon, 7.0, stroke);
            p.circle_filled(icon - vec2(0.0, 3.0), 0.9, icon_color);
            p.line_segment([icon - vec2(0.0, 0.5), icon + vec2(0.0, 3.5)], stroke);
        }
    }
    p.text(
        pos2(rect.left() + 42.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(14.0),
        if selected { TEXT } else { MUTED },
    );
    response
}

pub(in crate::desktop) fn segmented(ui: &mut Ui, width: f32, labels: [&str; 2], second: &mut bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(width, 36.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 8, INSET);
    p.rect_stroke(rect, 8, Stroke::new(1.0_f32, BORDER), StrokeKind::Inside);
    for (index, label) in labels.into_iter().enumerate() {
        let group = rect.shrink(3.0);
        let width = group.width() / 2.0;
        let segment = Rect::from_min_size(
            group.min + vec2(width * index as f32, 0.0),
            vec2(width, group.height()),
        );
        let selected = *second == (index == 1);
        let response = ui
            .interact(segment, ui.id().with(("mode", index)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, selected, label)
        });
        if selected || response.hovered() || response.has_focus() {
            p.rect_filled(segment, 6, if selected { HOVER } else { SURFACE });
            if selected {
                p.rect_stroke(segment, 6, Stroke::new(1.0_f32, BORDER), StrokeKind::Inside);
            }
        }
        p.text(
            segment.center(),
            Align2::CENTER_CENTER,
            label,
            FontId::proportional(13.0),
            if selected { TEXT } else { MUTED },
        );
        if response.clicked() {
            *second = index == 1;
        }
    }
}

pub(super) fn brightness_slider(
    ui: &mut Ui,
    level: &mut u8,
    enabled: bool,
    width: f32,
) -> Response {
    let response = ui
        .scope(|ui| {
            let spacing = ui.spacing_mut();
            spacing.slider_width = width;
            spacing.interact_size.y = 26.0;
            // Keep the native slider's pointer, keyboard, and accessibility behavior.
            ui.set_opacity(0.0);
            ui.add_enabled(
                enabled,
                egui::Slider::new(level, 0..=100)
                    .show_value(false)
                    .handle_shape(egui::style::HandleShape::Circle),
            )
        })
        .inner;
    response.widget_info(|| egui::WidgetInfo::slider(enabled, f64::from(*level), "Brightness"));
    let rect = response.rect;
    // The native circle slider insets its value endpoints by two fifths of its height.
    let range = rect.x_range().shrink(rect.height() / 2.5);
    let center = pos2(
        egui::lerp(range.min..=range.max, f32::from(*level) / 100.0),
        rect.center().y,
    );
    let rail = Rect::from_min_max(
        pos2(range.min, center.y - 2.0),
        pos2(range.max, center.y + 2.0),
    );
    let p = ui.painter();
    p.rect_filled(rail, 2, Color32::from_rgb(55, 59, 71));
    if enabled && *level > 0 {
        let filled = Rect::from_min_max(rail.min, pos2(center.x, rail.bottom()));
        p.rect_filled(filled, 2, ACCENT);
    }
    if enabled && (response.hovered() || response.has_focus() || response.dragged()) {
        p.circle_filled(
            center,
            10.0,
            Color32::from_rgba_unmultiplied(244, 83, 91, 48),
        );
    }
    if enabled {
        p.circle_filled(center + vec2(0.0, 1.0), 6.5, Color32::from_black_alpha(100));
    }
    p.circle_filled(center, 5.5, if enabled { TEXT } else { MUTED });
    response.on_hover_text("Screen brightness")
}

fn sun_icon(ui: &Ui, at: Pos2, color: Color32) {
    let painter = ui.painter();
    let stroke = Stroke::new(1.3_f32, color);
    painter.circle_stroke(at, 3.25, stroke);
    for i in 0..8 {
        let angle = i as f32 * std::f32::consts::FRAC_PI_4;
        let ray = Vec2::angled(angle);
        painter.line_segment([at + 5.8 * ray, at + 8.0 * ray], stroke);
    }
}

const ARROW_WIDTH: f32 = 34.0;

pub(super) struct CarouselMotion {
    from: f32,
    to: f32,
    start: Instant,
}

impl CarouselMotion {
    pub(super) fn new(from: f32, to: f32) -> Self {
        Self {
            from,
            to,
            start: Instant::now(),
        }
    }

    fn position(&self) -> (f32, bool) {
        let t = (self.start.elapsed().as_secs_f32() / 0.18).min(1.0);
        let eased = 1.0 - (1.0 - t).powi(3);
        (
            egui::lerp(self.from..=self.to, eased),
            t == 1.0 || self.from == self.to,
        )
    }
}

pub(super) fn carousel_arrow(ui: &mut Ui, direction: f32, height: f32, enabled: bool) -> Response {
    let (rect, _) = ui.allocate_exact_size(vec2(ARROW_WIDTH, height), Sense::hover());
    let center = rect.center();
    let button = Rect::from_center_size(center, Vec2::splat(ARROW_WIDTH));
    let response = ui.interact(
        button,
        ui.id().with(("carousel-arrow", direction > 0.0)),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let label = if direction < 0.0 {
        "Previous media"
    } else {
        "Next media"
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    let p = ui.painter();
    p.circle_filled(
        center,
        16.0,
        if enabled && response.hovered() {
            HOVER
        } else {
            INSET
        },
    );
    p.circle_stroke(
        center,
        16.0,
        Stroke::new(1.0_f32, if response.has_focus() { ACCENT } else { BORDER }),
    );
    let color = if enabled {
        TEXT
    } else {
        MUTED.gamma_multiply(0.55)
    };
    p.add(egui::Shape::line(
        vec![
            center + vec2(-3.0 * direction, -5.0),
            center + vec2(2.0 * direction, 0.0),
            center + vec2(-3.0 * direction, 5.0),
        ],
        Stroke::new(1.7_f32, color),
    ));
    if enabled {
        response
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(label)
    } else {
        response
    }
}

/// What a click on a Recent tile asks for.
pub(super) enum TileClick {
    Play,
    Remove,
}

pub(super) struct RecentTile {
    pub(super) layout: Layout<Recent>,
    images: Layout<Option<TextureHandle>>,
    title: String,
}

impl RecentTile {
    const WIDTH: f32 = 180.0;
    const HEIGHT: f32 = 133.0;

    pub(super) fn new(ctx: &egui::Context, layout: Layout<Recent>) -> Self {
        let images = match &layout {
            Layout::Full(item) => Layout::Full(load_thumbnail(ctx, item)),
            Layout::Split(left, right) => {
                Layout::Split(load_thumbnail(ctx, left), load_thumbnail(ctx, right))
            }
        };
        let title = layout_name(&layout);
        Self {
            layout,
            images,
            title,
        }
    }

    /// Size of the remove button and its gap to the picture's corner.
    const REMOVE_SIZE: f32 = 24.0;
    const REMOVE_INSET: f32 = 6.0;

    fn show(&self, ui: &mut Ui, active: bool) -> Option<TileClick> {
        let (rect, response) =
            ui.allocate_exact_size(vec2(Self::WIDTH, Self::HEIGHT), Sense::click());
        let response = response.on_hover_cursor(CursorIcon::PointingHand);
        response
            .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &self.title));
        if ui.is_rect_visible(rect) {
            let p = ui.painter();
            p.rect_filled(rect, 8, if response.hovered() { HOVER } else { INSET });
            p.rect_stroke(
                rect,
                8,
                Stroke::new(
                    1.0_f32,
                    if active || response.has_focus() {
                        ACCENT
                    } else {
                        BORDER
                    },
                ),
                StrokeKind::Inside,
            );
            let image =
                Rect::from_min_size(rect.min + vec2(5.0, 5.0), vec2(Self::WIDTH - 10.0, 79.0));
            p.rect_filled(image, 5, NAV);
            let kind = match &self.images {
                Layout::Full(texture) => {
                    if let Some(texture) = texture {
                        paint_photo(ui, image, texture, false);
                    }
                    "Full screen"
                }
                Layout::Split(left, right) => {
                    let middle = image.center().x;
                    let a = Rect::from_min_max(image.min, pos2(middle - 1.5, image.bottom()));
                    let b = Rect::from_min_max(pos2(middle + 1.5, image.top()), image.max);
                    for (rect, texture) in [(a, left), (b, right)] {
                        if let Some(texture) = texture {
                            paint_photo(ui, rect, texture, true);
                        }
                    }
                    "Split preset"
                }
            };
            paint_label(
                ui,
                Rect::from_min_size(rect.min + vec2(10.0, 87.0), vec2(Self::WIDTH - 20.0, 22.0)),
                &self.title,
                13.0,
            );
            p.text(
                pos2(rect.left() + 10.0, rect.top() + 116.0),
                Align2::LEFT_CENTER,
                kind,
                FontId::proportional(11.0),
                MUTED,
            );
        }
        let mut click = response
            .on_hover_text(&self.title)
            .clicked()
            .then_some(TileClick::Play);
        // The remove button sits over the picture while the pointer is on
        // the tile. Registered after the tile, it takes the click.
        if ui.rect_contains_pointer(rect) {
            let corner = rect.min + vec2(Self::WIDTH - 5.0, 5.0);
            let button = Rect::from_min_size(
                corner + vec2(-Self::REMOVE_INSET - Self::REMOVE_SIZE, Self::REMOVE_INSET),
                vec2(Self::REMOVE_SIZE, Self::REMOVE_SIZE),
            );
            let ids: Vec<u128> = self.layout.items().map(|item| item.id).collect();
            let remove = ui
                .interact(button, ui.id().with(("remove-recent", ids)), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text("Remove from Recent");
            let fill = if remove.hovered() {
                ACCENT
            } else {
                Color32::from_black_alpha(170)
            };
            ui.painter().rect_filled(button, 6, fill);
            paint_icon(
                ui.painter(),
                button.shrink(4.0),
                Icon::Delete,
                Color32::WHITE,
            );
            if remove.clicked() {
                click = Some(TileClick::Remove);
            }
        }
        click
    }
}

pub(super) fn load_thumbnail(ctx: &egui::Context, item: &Recent) -> Option<TextureHandle> {
    let png = image::load_from_memory_with_format(&item.thumbnail, image::ImageFormat::Png)
        .ok()?
        .to_rgba8();
    Some(ctx.load_texture(
        format!("media-{:032x}", item.id),
        egui::ColorImage::from_rgba_unmultiplied(
            [png.width() as usize, png.height() as usize],
            &png,
        ),
        egui::TextureOptions::LINEAR,
    ))
}

/// The thumbnail of a recent media item, on its own or as one side of a
/// split.
fn thumbnail(recent: &[RecentTile], id: u128) -> Option<&TextureHandle> {
    recent
        .iter()
        .find_map(|tile| match (&tile.layout, &tile.images) {
            (Layout::Full(item), Layout::Full(image)) if item.id == id => image.as_ref(),
            (Layout::Split(left, _), Layout::Split(image, _)) if left.id == id => image.as_ref(),
            (Layout::Split(_, right), Layout::Split(_, image)) if right.id == id => image.as_ref(),
            _ => None,
        })
}

/// The top bar's one phrase for what drives the display: the service, or
/// this app on its own ("Standalone").
pub(super) fn topbar_service(state: ServiceState, standalone: bool) -> &'static str {
    match state {
        ServiceState::Running => "Service running",
        ServiceState::Starting => "Service starting",
        ServiceState::Stopping => "Service stopping",
        ServiceState::Unavailable => "Service unavailable",
        // Without a service the app drives the display itself.
        ServiceState::Absent => "Standalone",
        ServiceState::Stopped if standalone => "Standalone",
        ServiceState::Stopped => "Service stopped",
    }
}

pub(super) fn layout_name(layout: &Layout<Recent>) -> String {
    match layout {
        Layout::Full(item) => item.name.clone(),
        Layout::Split(left, right) => format!("{} + {}", left.name, right.name),
    }
}

fn paint_label(ui: &Ui, rect: Rect, text: &str, size: f32) {
    let mut job =
        egui::text::LayoutJob::simple(text.into(), FontId::proportional(size), TEXT, rect.width());
    job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width());
    let galley = ui.painter().layout_job(job);
    let origin = pos2(rect.left(), rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(origin, galley, TEXT);
}

fn paint_photo(ui: &Ui, rect: Rect, texture: &TextureHandle, cover: bool) {
    let photo_aspect = texture.aspect_ratio();
    let unit = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
    let (display, uv) = if cover {
        let aspect = rect.aspect_ratio();
        let size = vec2(
            (aspect / photo_aspect).min(1.0),
            (photo_aspect / aspect).min(1.0),
        );
        (rect, Rect::from_center_size(pos2(0.5, 0.5), size))
    } else {
        let width = rect.width().min(rect.height() * photo_aspect);
        (
            Rect::from_center_size(rect.center(), vec2(width, width / photo_aspect)),
            unit,
        )
    };
    Image::new((texture.id(), display.size()))
        .corner_radius(4)
        .uv(uv)
        .paint_at(ui, display);
}

pub(in crate::desktop) fn status_dot(ui: &mut Ui, color: Color32, text: &str) {
    ui.horizontal(|ui| {
        let (dot, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
        ui.painter().circle_filled(dot.center(), 3.5, color);
        ui.label(RichText::new(text).size(13.0).color(MUTED));
    });
}

pub(in crate::desktop) fn primary(text: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).strong().color(TEXT))
        .fill(RED_BUTTON)
        .stroke(Stroke::NONE)
}

pub(in crate::desktop) fn editor_modal(id: &str) -> egui::Modal {
    let id = egui::Id::new(id);
    egui::Modal::new(id)
        .area(egui::Modal::default_area(id).fade_in(false))
        .backdrop_color(Color32::from_black_alpha(155))
        .frame(
            Frame::new()
                .fill(SURFACE)
                .stroke(Stroke::new(1.0_f32, BORDER))
                .corner_radius(16)
                .inner_margin(20)
                .shadow(egui::epaint::Shadow {
                    offset: [0, 12],
                    blur: 32,
                    spread: 0,
                    color: Color32::from_black_alpha(105),
                }),
        )
}

pub(super) fn show_progress(ui: &mut Ui, fraction: Option<f32>) {
    let (track, _) = ui.allocate_exact_size(vec2(ui.available_width(), 6.0), Sense::hover());
    paint_progress(ui, track, fraction);
}

fn paint_progress(ui: &Ui, track: Rect, fraction: Option<f32>) {
    let (position, width) = if let Some(fraction) = fraction {
        (0.0, track.width() * fraction.clamp(0.0, 1.0))
    } else {
        ui.ctx().request_repaint_after(Duration::from_millis(32));
        let position = ui.input(|input| ((input.time * 2.0).cos() * -0.5 + 0.5) as f32);
        (position, track.width() * 0.25)
    };
    ui.painter().rect_filled(track, 4, BORDER);
    let min = track.min + vec2((track.width() - width) * position, 0.0);
    ui.painter().rect_filled(
        Rect::from_min_size(min, vec2(width, track.height())),
        4,
        ACCENT,
    );
}
