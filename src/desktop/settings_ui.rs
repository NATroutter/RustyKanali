//! Widgets of the Settings page: tabs, cards with a heading, and rows with a
//! title, a short explanation and a control on the right.

use eframe::egui::{
    self, Align, Color32, CursorIcon, FontId, Frame, Margin, Rect, Response, RichText, Sense,
    Stroke, Ui, UiBuilder, pos2, vec2,
};

use super::app::view::{ACCENT, BORDER, INSET, MUTED, SURFACE, TEXT};

/// The widest the tab content gets, so rows do not stretch across a wide
/// window.
pub const MAX_WIDTH: f32 = 760.0;
/// Height of buttons in the rows.
const BUTTON_HEIGHT: f32 = 30.0;
/// Space between a card's heading or a row and the next row.
const ROW_PADDING: f32 = 10.0;
/// The faint line between rows.
const DIVIDER: Color32 = Color32::from_rgb(35, 38, 47);

/// The parts of the Settings page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsTab {
    #[default]
    Display,
    Playback,
    App,
}

impl SettingsTab {
    const ALL: [Self; 3] = [Self::Display, Self::Playback, Self::App];

    fn label(self) -> &'static str {
        match self {
            Self::Display => "Display",
            Self::Playback => "Playback",
            Self::App => "App",
        }
    }
}

/// Text tabs over a divider, with an accent line under the open one.
pub fn tabs(ui: &mut Ui, tab: &mut SettingsTab) {
    let font = FontId::proportional(13.5);
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::hover());
    ui.painter().line_segment(
        [row.left_bottom(), row.right_bottom()],
        Stroke::new(1.0_f32, BORDER),
    );
    let mut left = row.left();
    for option in SettingsTab::ALL {
        let width = ui
            .painter()
            .layout_no_wrap(option.label().to_owned(), font.clone(), TEXT)
            .size()
            .x
            + 32.0;
        let rect = Rect::from_min_size(pos2(left, row.top()), vec2(width, row.height()));
        left = rect.right() + 4.0;
        let response = ui
            .interact(
                rect,
                ui.id().with(("settings-tab", option.label())),
                Sense::click(),
            )
            .on_hover_cursor(CursorIcon::PointingHand);
        let open = *tab == option;
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::SelectableLabel,
                true,
                open,
                option.label(),
            )
        });
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            option.label(),
            font.clone(),
            if open || response.hovered() {
                TEXT
            } else {
                MUTED
            },
        );
        if open {
            let line = Rect::from_min_max(
                pos2(rect.left(), rect.bottom() - 2.0),
                pos2(rect.right(), rect.bottom()),
            );
            ui.painter().rect_filled(line, 0, ACCENT);
        }
        if response.clicked() {
            *tab = option;
        }
    }
    ui.add_space(14.0);
}

/// A rounded card of the Settings page.
pub fn card(ui: &mut Ui, content: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(14)
        .inner_margin(Margin::symmetric(20, 14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            content(ui);
        });
    ui.add_space(12.0);
}

/// A card's name with an optional status chip, and `extra` controls at the
/// right end.
pub fn card_heading(
    ui: &mut Ui,
    title: &str,
    chip: Option<(&str, Color32)>,
    extra: impl FnOnce(&mut Ui),
) {
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), BUTTON_HEIGHT),
        egui::Layout::left_to_right(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(RichText::new(title).size(17.0).strong().color(TEXT));
            if let Some((text, color)) = chip {
                super::system_info::widgets::tag(ui, text, color);
            }
            ui.with_layout(egui::Layout::right_to_left(Align::Center), extra);
        },
    );
    ui.add_space(4.0);
}

/// A line between rows.
pub fn divider(ui: &mut Ui) {
    let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(line, 0, DIVIDER);
}

/// One setting: a divider above, the title with an explanation under it on
/// the left, and the control on the right.
pub fn setting(ui: &mut Ui, title: &str, explanation: Option<&str>, control: impl FnOnce(&mut Ui)) {
    divider(ui);
    let height = if explanation.is_some() { 44.0 } else { 36.0 } + ROW_PADDING;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let painter = ui.painter();
    // The texts may take up to two thirds of the row, the control the rest.
    let room = rect.width() * 0.66;
    let single = |text: &str, size: f32, color: Color32| {
        let mut job = egui::text::LayoutJob::simple_singleline(
            text.to_owned(),
            FontId::proportional(size),
            color,
        );
        job.wrap = egui::text::TextWrapping::truncate_at_width(room);
        painter.layout_job(job)
    };
    let title = single(title, 13.5, TEXT);
    let explanation = explanation.map(|text| single(text, 11.5, MUTED));
    let total = title.size().y
        + explanation
            .as_ref()
            .map_or(0.0, |galley| galley.size().y + 2.0);
    let top = rect.center().y - total / 2.0;
    let below = top + title.size().y + 2.0;
    painter.galley(pos2(rect.left(), top), title, TEXT);
    if let Some(explanation) = explanation {
        painter.galley(pos2(rect.left(), below), explanation, MUTED);
    }
    let mut controls = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::right_to_left(Align::Center)),
    );
    controls.spacing_mut().item_spacing.x = 10.0;
    control(&mut controls);
}

/// The Settings page button: a dark field with a border.
pub fn button(ui: &mut Ui, text: &str, enabled: bool) -> Response {
    let response = ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(text).size(12.5).color(TEXT))
            .fill(INSET)
            .stroke(Stroke::new(1.0_f32, BORDER))
            .corner_radius(7)
            .min_size(vec2(0.0, BUTTON_HEIGHT)),
    );
    if enabled {
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        response
    }
}

/// Details as names and values in a sunken box.
pub fn details(ui: &mut Ui, id: impl std::hash::Hash, rows: &[(&str, String)]) {
    Frame::new()
        .fill(INSET)
        .corner_radius(8)
        .inner_margin(Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::Grid::new(id)
                .num_columns(2)
                .spacing(vec2(24.0, 6.0))
                .show(ui, |ui| {
                    for (name, value) in rows {
                        ui.label(RichText::new(*name).size(12.5).color(MUTED));
                        ui.label(RichText::new(value).size(12.5).color(TEXT));
                        ui.end_row();
                    }
                });
        });
    ui.add_space(6.0);
}
