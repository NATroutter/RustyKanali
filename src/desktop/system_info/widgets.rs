//! Small widgets and the compact style of the System info editor.

use eframe::egui::{
    self, Align2, Color32, CursorIcon, DragValue, FontId, Frame, Painter, Pos2, Rect, Response,
    RichText, Sense, Shape, Slider, Stroke, StrokeKind, Ui, emath::Numeric, pos2, vec2,
};

use crate::desktop::app::view::{ACCENT, BORDER, HOVER, INSET, MUTED, SELECTED, SURFACE, TEXT};
use crate::overlay::model::Rgb;

/// Width of the label column in the properties panel.
pub const LABEL_WIDTH: f32 = 92.0;
/// Height of buttons, fields and selects in the editor.
pub const CONTROL_HEIGHT: f32 = 28.0;
/// Scrolling by wheel and scroll bar only. Dragging is for the elements.
pub const NO_DRAG: egui::scroll_area::ScrollSource = egui::scroll_area::ScrollSource {
    scroll_bar: true,
    drag: false,
    mouse_wheel: true,
};
/// Width of the value shown after a slider.
const OUTPUT_WIDTH: f32 = 46.0;

/// Smaller controls and spacing than the rest of the app, so the three
/// editor columns fit next to the canvas.
pub fn compact(ui: &mut Ui) {
    let style = ui.style_mut();
    style.spacing.item_spacing = vec2(6.0, 6.0);
    style.spacing.button_padding = vec2(9.0, 4.0);
    style.spacing.interact_size = vec2(32.0, CONTROL_HEIGHT);
    style.spacing.combo_height = 320.0;
    style
        .text_styles
        .insert(egui::TextStyle::Body, FontId::proportional(13.0));
    style
        .text_styles
        .insert(egui::TextStyle::Button, FontId::proportional(13.0));
    let visuals = &mut style.visuals;
    // Selected text keeps a light color over a dimmed accent, so it stays
    // readable while the whole value is selected.
    visuals.selection.bg_fill = ACCENT.gamma_multiply(0.55);
    // A field being edited also draws its border with this stroke. No
    // width keeps it without a ring, the color still paints selected text.
    visuals.selection.stroke = Stroke::new(0.0_f32, Color32::WHITE);
    for widget in [
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
    ] {
        widget.corner_radius = 6.into();
    }
    visuals.widgets.inactive.bg_fill = INSET;
    visuals.widgets.inactive.weak_bg_fill = INSET;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT.gamma_multiply(0.6));
}

/// A checkbox: a rounded box, filled with the accent and a check mark when
/// on, and a label. The box and the label both toggle it.
pub fn check(ui: &mut Ui, on: &mut bool, label: &str, size: f32) -> Response {
    const BOX: f32 = 16.0;
    const GAP: f32 = 8.0;
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), FontId::proportional(size), TEXT);
    let width = BOX + GAP + galley.size().x;
    let (rect, mut response) = ui.allocate_exact_size(vec2(width, CONTROL_HEIGHT), Sense::click());
    response = response.on_hover_cursor(CursorIcon::PointingHand);
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    let checked = *on;
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, true, checked, label)
    });
    let painter = ui.painter();
    let mark = Rect::from_min_size(
        pos2(rect.left(), rect.center().y - BOX / 2.0),
        vec2(BOX, BOX),
    );
    if checked {
        painter.rect_filled(mark, 4, ACCENT);
        let point = |x: f32, y: f32| mark.min + vec2(x, y) * BOX;
        painter.add(Shape::line(
            vec![point(0.25, 0.52), point(0.43, 0.7), point(0.76, 0.32)],
            Stroke::new(1.8_f32, Color32::WHITE),
        ));
    } else {
        let border = if response.hovered() {
            ACCENT
        } else {
            MUTED.gamma_multiply(0.8)
        };
        painter.rect(
            mark,
            4,
            INSET,
            Stroke::new(1.5_f32, border),
            StrokeKind::Inside,
        );
    }
    let text = pos2(mark.right() + GAP, rect.center().y - galley.size().y / 2.0);
    let color = if response.hovered() || checked {
        TEXT
    } else {
        TEXT.gamma_multiply(0.85)
    };
    painter.galley(text, galley, color);
    response
}

/// A rounded box with the editor's surface color.
pub fn card<R>(ui: &mut Ui, content: impl FnOnce(&mut Ui) -> R) -> R {
    Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(8)
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            content(ui)
        })
        .inner
}

/// A rounded group in the page header.
pub fn pill<R>(ui: &mut Ui, content: impl FnOnce(&mut Ui) -> R) -> R {
    Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(18)
        .inner_margin(egui::Margin::symmetric(12, 3))
        .show(ui, |ui| ui.horizontal(content).inner)
        .inner
}

/// An upper case section label.
pub fn caps(text: &str) -> RichText {
    RichText::new(text.to_uppercase())
        .size(10.5)
        .color(MUTED)
        .extra_letter_spacing(0.7)
}

/// A section label in the properties panel.
pub fn section(ui: &mut Ui, text: &str) {
    ui.add_space(6.0);
    ui.label(caps(text));
}

/// A small tinted tag, such as "live" or "baked".
pub fn tag(ui: &mut Ui, text: &str, color: Color32) {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_uppercase(), FontId::proportional(9.5), color);
    let size = galley.size() + vec2(12.0, 4.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter()
        .rect_filled(rect, 8, color.gamma_multiply(0.15));
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, color);
}

/// Muted help text that wraps.
pub fn hint(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(11.5).color(MUTED));
}

/// A label column and a control, like a form row.
pub fn field<R>(ui: &mut Ui, label: &str, content: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(LABEL_WIDTH, CONTROL_HEIGHT), Sense::hover());
        ui.painter_at(rect).text(
            rect.left_center(),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(13.0),
            MUTED,
        );
        content(ui)
    })
    .inner
}

/// A number box of a fixed width.
pub fn number<N: Numeric>(
    ui: &mut Ui,
    value: &mut N,
    range: std::ops::RangeInclusive<N>,
    width: f32,
) -> Response {
    ui.add_sized(
        [width, CONTROL_HEIGHT],
        DragValue::new(value).range(range).speed(1.0),
    )
}

/// A color button for a 0xRRGGBB color.
pub fn swatch(ui: &mut Ui, rgb: &mut Rgb) -> Response {
    super::color_picker::button(ui, rgb, true)
}

/// A slider that fills the row, followed by its value.
pub fn slider<N: Numeric>(
    ui: &mut Ui,
    value: &mut N,
    range: std::ops::RangeInclusive<N>,
    suffix: &str,
) -> Response {
    let spacing = ui.spacing().item_spacing.x;
    ui.spacing_mut().slider_width = (ui.available_width() - OUTPUT_WIDTH - spacing).max(40.0);
    let response = ui.add(
        Slider::new(value, range)
            .show_value(false)
            .trailing_fill(true),
    );
    let (rect, _) = ui.allocate_exact_size(vec2(OUTPUT_WIDTH, CONTROL_HEIGHT), Sense::hover());
    ui.painter_at(rect).text(
        rect.right_center(),
        Align2::RIGHT_CENTER,
        format!("{}{suffix}", value.to_f64().round()),
        FontId::proportional(12.0),
        MUTED,
    );
    response
}

/// Buttons side by side, one of them chosen. Returns whether the choice
/// changed.
pub fn segmented<T: PartialEq + Copy>(ui: &mut Ui, value: &mut T, options: &[(T, &str)]) -> bool {
    let font = FontId::proportional(12.5);
    let widths: Vec<f32> = options
        .iter()
        .map(|(_, label)| {
            ui.painter()
                .layout_no_wrap((*label).to_owned(), font.clone(), TEXT)
                .size()
                .x
                + 20.0
        })
        .collect();
    let total: f32 = widths.iter().sum();
    let (rect, _) = ui.allocate_exact_size(vec2(total, CONTROL_HEIGHT), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 6, INSET);
    let mut changed = false;
    let mut left = rect.left();
    for (index, ((option, label), width)) in options.iter().zip(&widths).enumerate() {
        let segment = Rect::from_min_size(pos2(left, rect.top()), vec2(*width, rect.height()));
        left += width;
        let selected = *value == *option;
        let response = ui
            .interact(segment, ui.id().with(("segment", index)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, selected, *label)
        });
        if selected {
            painter.rect_filled(segment, 0, SELECTED);
            painter.line_segment(
                [
                    pos2(segment.left(), segment.bottom() - 1.0),
                    pos2(segment.right(), segment.bottom() - 1.0),
                ],
                Stroke::new(2.0_f32, ACCENT),
            );
        } else if response.hovered() {
            painter.rect_filled(segment, 0, HOVER);
        }
        painter.text(
            segment.center(),
            Align2::CENTER_CENTER,
            *label,
            font.clone(),
            if selected { TEXT } else { MUTED },
        );
        if response.clicked() && !selected {
            *value = *option;
            changed = true;
        }
    }
    painter.rect_stroke(rect, 6, Stroke::new(1.0_f32, BORDER), StrokeKind::Inside);
    changed
}

/// The editor's line icons, drawn on a 24 by 24 grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Sensor,
    Text,
    Clock,
    Rectangle,
    Ellipse,
    Line,
    Duplicate,
    Delete,
    Undo,
    Redo,
    Grid,
}

pub fn paint_icon(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let scale = rect.width().min(rect.height()) / 24.0;
    let origin = rect.center() - vec2(12.0, 12.0) * scale;
    let at = |x: f32, y: f32| -> Pos2 { origin + vec2(x, y) * scale };
    let stroke = Stroke::new(1.7 * scale.max(0.7), color);
    let line = |points: &[(f32, f32)]| {
        painter.add(Shape::line(
            points.iter().map(|&(x, y)| at(x, y)).collect(),
            stroke,
        ));
    };
    match icon {
        Icon::Sensor => {
            painter.rect_stroke(
                Rect::from_min_max(at(10.0, 3.0), at(14.0, 14.5)),
                2.0 * scale,
                stroke,
                StrokeKind::Middle,
            );
            painter.circle_stroke(at(12.0, 17.5), 3.4 * scale, stroke);
            painter.circle_filled(at(12.0, 17.5), 1.6 * scale, color);
        }
        Icon::Text => {
            line(&[(5.0, 7.0), (5.0, 4.0), (19.0, 4.0), (19.0, 7.0)]);
            line(&[(12.0, 4.0), (12.0, 20.0)]);
            line(&[(9.0, 20.0), (15.0, 20.0)]);
        }
        Icon::Clock => {
            painter.circle_stroke(at(12.0, 12.0), 8.5 * scale, stroke);
            line(&[(12.0, 7.0), (12.0, 12.0), (15.0, 14.0)]);
        }
        Icon::Rectangle => {
            painter.rect_stroke(
                Rect::from_min_max(at(4.0, 6.0), at(20.0, 18.0)),
                3.5 * scale,
                stroke,
                StrokeKind::Middle,
            );
        }
        Icon::Ellipse => {
            painter.add(Shape::ellipse_stroke(
                at(12.0, 12.0),
                vec2(8.0, 6.5) * scale,
                stroke,
            ));
        }
        Icon::Line => line(&[(4.0, 12.0), (20.0, 12.0)]),
        Icon::Duplicate => {
            painter.rect_stroke(
                Rect::from_min_max(at(8.0, 8.0), at(19.0, 19.0)),
                2.0 * scale,
                stroke,
                StrokeKind::Middle,
            );
            line(&[(5.0, 15.0), (5.0, 5.0), (15.0, 5.0)]);
        }
        Icon::Delete => {
            line(&[(5.0, 7.0), (19.0, 7.0)]);
            line(&[(10.0, 7.0), (10.0, 4.5), (14.0, 4.5), (14.0, 7.0)]);
            line(&[(7.0, 7.0), (8.0, 19.5), (16.0, 19.5), (17.0, 7.0)]);
        }
        Icon::Undo | Icon::Redo => {
            let flip = |x: f32| if icon == Icon::Redo { 24.0 - x } else { x };
            let mut points = vec![(flip(5.0), 11.0), (flip(14.0), 11.0)];
            for step in 1..=8 {
                let angle = -std::f32::consts::FRAC_PI_2 + std::f32::consts::PI * step as f32 / 8.0;
                points.push((flip(14.0 + 4.5 * angle.cos()), 15.5 + 4.5 * angle.sin()));
            }
            points.push((flip(11.0), 20.0));
            line(&points);
            line(&[(flip(9.0), 7.0), (flip(5.0), 11.0), (flip(9.0), 15.0)]);
        }
        Icon::Grid => {
            line(&[(4.0, 9.0), (20.0, 9.0)]);
            line(&[(4.0, 15.0), (20.0, 15.0)]);
            line(&[(9.0, 4.0), (9.0, 20.0)]);
            line(&[(15.0, 4.0), (15.0, 20.0)]);
        }
    }
}

/// A square button with an icon and a tooltip.
pub fn icon_button(ui: &mut Ui, icon: Icon, tip: &str, enabled: bool, size: f32) -> Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(size, size), sense);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, tip));
    let hovered = enabled && response.hovered();
    if hovered {
        ui.painter().rect_filled(rect, 6, BORDER);
    }
    let color = if !enabled {
        MUTED.gamma_multiply(0.4)
    } else if hovered {
        TEXT
    } else {
        MUTED
    };
    paint_icon(ui.painter(), rect.shrink(size * 0.2), icon, color);
    let response = response.on_hover_text(tip);
    if enabled {
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        response
    }
}

/// A tinted square with an icon, in front of an element's name.
pub fn kind_icon(ui: &mut Ui, icon: Icon, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
    ui.painter()
        .rect_filled(rect, 5, color.gamma_multiply(0.15));
    paint_icon(ui.painter(), rect.shrink(4.0), icon, color);
}

/// A colored dot with muted text.
pub fn dot_label(ui: &mut Ui, color: Color32, text: &str, text_color: Color32) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (rect, _) = ui.allocate_exact_size(vec2(8.0, CONTROL_HEIGHT), Sense::hover());
        ui.painter().circle_filled(rect.center(), 4.0, color);
        ui.label(RichText::new(text).size(12.0).color(text_color));
    });
}
