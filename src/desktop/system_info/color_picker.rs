//! The color button and its picker: a saturation and value square, a hue
//! bar, a hex field and a row of preset colors.

use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontId, Id, Mesh, Popup, PopupCloseBehavior, Pos2, Rect,
    Response, Sense, Shape, Stroke, StrokeKind, Ui, pos2, vec2,
};

use super::widgets::CONTROL_HEIGHT;
use crate::desktop::app::view::{ACCENT, BORDER, INSET, SURFACE, TEXT};
use crate::overlay::model::Rgb;

/// Width of the picker's square and hue bar.
const PICKER_WIDTH: f32 = 224.0;
const SQUARE_HEIGHT: f32 = 150.0;
const HUE_HEIGHT: f32 = 14.0;
/// Two rows of quick choices: grays, then the hues of the app.
const PRESETS: [u32; 16] = [
    0xFFFFFF, 0xD7DBE3, 0x9DA4B2, 0x5F6675, 0x353945, 0x1A1C23, 0x0E0F13, 0x000000, 0xF4535B,
    0xFF8A3D, 0xFFD43B, 0x4ADE80, 0x2DD4BF, 0x38BDF8, 0x6C8CFF, 0xC084FC,
];

/// The color as an egui color.
pub fn color32(rgb: Rgb) -> Color32 {
    let [_, red, green, blue] = rgb.0.to_be_bytes();
    Color32::from_rgb(red, green, blue)
}

/// A button with the color and its hex code. A click opens the picker.
/// The response reports a change while the color is being picked.
/// `wide` adds the hex code and fills the rest of the row. A row that also
/// holds a slider leaves it out.
pub fn button(ui: &mut Ui, rgb: &mut Rgb, wide: bool) -> Response {
    let width = if wide {
        ui.available_width().max(104.0)
    } else {
        CONTROL_HEIGHT + 8.0
    };
    let (rect, response) = ui.allocate_exact_size(vec2(width, CONTROL_HEIGHT), Sense::click());
    let code = hex(*rgb);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::ColorButton, true, &code));
    let popup_id = Popup::default_response_id(&response);
    let open = Popup::is_id_open(ui.ctx(), popup_id);
    let painter = ui.painter();
    let stroke = if open || response.hovered() {
        ACCENT.gamma_multiply(0.7)
    } else {
        BORDER
    };
    painter.rect(
        rect,
        6,
        INSET,
        Stroke::new(1.0_f32, stroke),
        StrokeKind::Inside,
    );
    let chip_center = if wide {
        pos2(rect.left() + 15.0, rect.center().y)
    } else {
        rect.center()
    };
    let chip = Rect::from_center_size(chip_center, vec2(18.0, 18.0));
    painter.rect(
        chip,
        4,
        color32(*rgb),
        Stroke::new(1.0_f32, Color32::from_white_alpha(50)),
        StrokeKind::Inside,
    );
    if wide {
        painter.text(
            pos2(chip.right() + 8.0, rect.center().y),
            Align2::LEFT_CENTER,
            &code,
            FontId::monospace(12.0),
            TEXT,
        );
    }
    let response = response
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(code);
    let changed = Popup::from_toggle_button_response(&response)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .frame(
            egui::Frame::new()
                .fill(SURFACE)
                .stroke(Stroke::new(1.0_f32, BORDER))
                .corner_radius(8)
                .inner_margin(12)
                .shadow(egui::epaint::Shadow {
                    offset: [0, 8],
                    blur: 24,
                    spread: 0,
                    color: Color32::from_black_alpha(120),
                }),
        )
        .show(|ui| picker(ui, rgb, popup_id.with("state")))
        .is_some_and(|inner| inner.inner);
    let mut response = response;
    if changed {
        response.mark_changed();
    }
    response
}

/// Hue, saturation and value kept while the picker is open, so gray and
/// black keep the hue the user chose. Stored with the color they make.
#[derive(Clone, Copy)]
struct PickerState {
    hsv: (f32, f32, f32),
    rgb: u32,
}

fn picker(ui: &mut Ui, rgb: &mut Rgb, state_id: Id) -> bool {
    let kept: Option<PickerState> = ui.data(|data| data.get_temp(state_id));
    let (mut hue, mut saturation, mut value) = kept
        .filter(|state| state.rgb == rgb.0)
        .map_or_else(|| rgb_to_hsv(*rgb), |state| state.hsv);
    let mut changed = false;
    ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
    ui.set_width(PICKER_WIDTH);

    // Saturation from left to right, value from top to bottom.
    let (square, response) =
        ui.allocate_exact_size(vec2(PICKER_WIDTH, SQUARE_HEIGHT), Sense::click_and_drag());
    let pure = color32(hsv_to_rgb(hue, 1.0, 1.0));
    gradient(ui, square, [Color32::WHITE, pure, pure, Color32::WHITE]);
    gradient(
        ui,
        square,
        [
            Color32::TRANSPARENT,
            Color32::TRANSPARENT,
            Color32::BLACK,
            Color32::BLACK,
        ],
    );
    ui.painter()
        .rect_stroke(square, 0, Stroke::new(1.0_f32, BORDER), StrokeKind::Outside);
    if (response.dragged() || response.clicked())
        && let Some(pointer) = response.interact_pointer_pos()
    {
        saturation = ((pointer.x - square.left()) / square.width()).clamp(0.0, 1.0);
        value = 1.0 - ((pointer.y - square.top()) / square.height()).clamp(0.0, 1.0);
        changed = true;
    }
    let handle = pos2(
        square.left() + saturation * square.width(),
        square.top() + (1.0 - value) * square.height(),
    );
    ui.painter().circle_stroke(
        handle,
        6.0,
        Stroke::new(1.0_f32, Color32::from_black_alpha(160)),
    );
    ui.painter()
        .circle_stroke(handle, 5.0, Stroke::new(2.0_f32, Color32::WHITE));

    // The hue bar.
    let (bar, response) =
        ui.allocate_exact_size(vec2(PICKER_WIDTH, HUE_HEIGHT), Sense::click_and_drag());
    for step in 0..12 {
        let (from, to) = (step as f32 / 12.0, (step + 1) as f32 / 12.0);
        let part = Rect::from_x_y_ranges(
            bar.left() + from * bar.width()..=bar.left() + to * bar.width(),
            bar.y_range(),
        );
        let (a, b) = (
            color32(hsv_to_rgb(from, 1.0, 1.0)),
            color32(hsv_to_rgb(to, 1.0, 1.0)),
        );
        gradient(ui, part, [a, b, b, a]);
    }
    if (response.dragged() || response.clicked())
        && let Some(pointer) = response.interact_pointer_pos()
    {
        hue = ((pointer.x - bar.left()) / bar.width()).clamp(0.0, 0.999);
        changed = true;
    }
    let marker = Rect::from_center_size(
        pos2(bar.left() + hue * bar.width(), bar.center().y),
        vec2(6.0, HUE_HEIGHT + 4.0),
    );
    ui.painter().rect(
        marker,
        2,
        Color32::WHITE,
        Stroke::new(1.0_f32, Color32::from_black_alpha(160)),
        StrokeKind::Outside,
    );

    if changed {
        *rgb = hsv_to_rgb(hue, saturation, value);
    }

    // The hex code. The text is kept while it is being typed.
    let text_id = state_id.with("hex");
    ui.horizontal(|ui| {
        let mut text: String = ui
            .data(|data| data.get_temp(text_id))
            .unwrap_or_else(|| hex(*rgb));
        let field = ui.add_sized(
            [PICKER_WIDTH - CONTROL_HEIGHT - 8.0, CONTROL_HEIGHT],
            egui::TextEdit::singleline(&mut text)
                .font(FontId::monospace(13.0))
                .char_limit(7)
                .vertical_align(egui::Align::Center),
        );
        if field.changed()
            && let Some(parsed) = parse_hex(&text)
            && parsed != *rgb
        {
            *rgb = parsed;
            (hue, saturation, value) = rgb_to_hsv(parsed);
            changed = true;
        }
        if field.has_focus() {
            ui.data_mut(|data| data.insert_temp(text_id, text));
        } else {
            ui.data_mut(|data| data.remove::<String>(text_id));
        }
        let (chip, _) =
            ui.allocate_exact_size(vec2(CONTROL_HEIGHT, CONTROL_HEIGHT), Sense::hover());
        ui.painter().rect(
            chip,
            6,
            color32(*rgb),
            Stroke::new(1.0_f32, Color32::from_white_alpha(50)),
            StrokeKind::Inside,
        );
    });

    // Presets.
    let size = (PICKER_WIDTH - 7.0 * 4.0) / 8.0;
    for row in PRESETS.chunks(8) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for &preset in row {
                let (chip, response) = ui.allocate_exact_size(vec2(size, size), Sense::click());
                let chosen = rgb.0 == preset;
                ui.painter().rect(
                    chip,
                    5,
                    color32(Rgb(preset)),
                    Stroke::new(
                        if chosen { 2.0_f32 } else { 1.0_f32 },
                        if chosen || response.hovered() {
                            ACCENT
                        } else {
                            Color32::from_white_alpha(40)
                        },
                    ),
                    StrokeKind::Inside,
                );
                if response
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(hex(Rgb(preset)))
                    .clicked()
                    && !chosen
                {
                    *rgb = Rgb(preset);
                    (hue, saturation, value) = rgb_to_hsv(*rgb);
                    changed = true;
                }
            }
        });
    }
    ui.data_mut(|data| {
        data.insert_temp(
            state_id,
            PickerState {
                hsv: (hue, saturation, value),
                rgb: rgb.0,
            },
        );
    });
    changed
}

/// A rect with corner colors: top left, top right, bottom right, bottom left.
fn gradient(ui: &Ui, rect: Rect, colors: [Color32; 4]) {
    let mut mesh = Mesh::default();
    let corners: [Pos2; 4] = [
        rect.left_top(),
        rect.right_top(),
        rect.right_bottom(),
        rect.left_bottom(),
    ];
    for (corner, color) in corners.into_iter().zip(colors) {
        mesh.colored_vertex(corner, color);
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    ui.painter().add(Shape::mesh(mesh));
}

/// The color for hue, saturation and value in sRGB, each from 0 to 1.
pub fn hsv_to_rgb(hue: f32, saturation: f32, value: f32) -> Rgb {
    let hue = hue.rem_euclid(1.0) * 6.0;
    let (saturation, value) = (saturation.clamp(0.0, 1.0), value.clamp(0.0, 1.0));
    let chroma = value * saturation;
    let x = chroma * (1.0 - (hue % 2.0 - 1.0).abs());
    let (red, green, blue) = match hue as u8 {
        0 => (chroma, x, 0.0),
        1 => (x, chroma, 0.0),
        2 => (0.0, chroma, x),
        3 => (0.0, x, chroma),
        4 => (x, 0.0, chroma),
        _ => (chroma, 0.0, x),
    };
    let low = value - chroma;
    let byte = |part: f32| u32::from(((part + low) * 255.0).round().clamp(0.0, 255.0) as u8);
    Rgb(byte(red) << 16 | byte(green) << 8 | byte(blue))
}

/// Hue, saturation and value of `rgb`, each from 0 to 1. Gray has hue 0.
pub fn rgb_to_hsv(rgb: Rgb) -> (f32, f32, f32) {
    let [_, red, green, blue] = rgb.0.to_be_bytes().map(|byte| f32::from(byte) / 255.0);
    let high = red.max(green).max(blue);
    let chroma = high - red.min(green).min(blue);
    let hue = if chroma == 0.0 {
        0.0
    } else if high == red {
        ((green - blue) / chroma).rem_euclid(6.0)
    } else if high == green {
        (blue - red) / chroma + 2.0
    } else {
        (red - green) / chroma + 4.0
    };
    let saturation = if high == 0.0 { 0.0 } else { chroma / high };
    (hue / 6.0, saturation, high)
}

/// "#RRGGBB", "RRGGBB" or "#RGB", with spaces around allowed.
pub fn parse_hex(text: &str) -> Option<Rgb> {
    let digits = text.trim();
    let digits = digits.strip_prefix('#').unwrap_or(digits);
    if !digits.chars().all(|char| char.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(digits, 16).ok()?;
    match digits.len() {
        6 => Some(Rgb(value)),
        3 => {
            let (red, green, blue) = (value >> 8 & 0xF, value >> 4 & 0xF, value & 0xF);
            Some(Rgb(((red * 0x11) << 16)
                | ((green * 0x11) << 8)
                | (blue * 0x11)))
        }
        _ => None,
    }
}

/// "#RRGGBB" in upper case.
pub fn hex(rgb: Rgb) -> String {
    format!("#{:06X}", rgb.0 & 0xFF_FFFF)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primary_hues_and_grays_convert_to_rgb() {
        assert_eq!(hsv_to_rgb(0.0, 1.0, 1.0), Rgb(0xFF0000));
        assert_eq!(hsv_to_rgb(1.0 / 3.0, 1.0, 1.0), Rgb(0x00FF00));
        assert_eq!(hsv_to_rgb(2.0 / 3.0, 1.0, 1.0), Rgb(0x0000FF));
        assert_eq!(hsv_to_rgb(1.0, 1.0, 1.0), Rgb(0xFF0000));
        assert_eq!(hsv_to_rgb(0.4, 0.0, 1.0), Rgb(0xFFFFFF));
        assert_eq!(hsv_to_rgb(0.4, 1.0, 0.0), Rgb(0x000000));
    }

    #[test]
    fn colors_survive_a_round_trip_through_hsv() {
        for color in [0xf4535b, 0x1a1c23, 0x9da4b2, 0x00ff88, 0x123456, 0xffffff] {
            let (hue, saturation, value) = rgb_to_hsv(Rgb(color));
            assert_eq!(
                hsv_to_rgb(hue, saturation, value),
                Rgb(color),
                "{color:06x}"
            );
        }
        assert_eq!(rgb_to_hsv(Rgb(0x808080)).0, 0.0);
    }

    #[test]
    fn hex_text_parses_and_prints() {
        assert_eq!(parse_hex("#f4535b"), Some(Rgb(0xf4535b)));
        assert_eq!(parse_hex(" F4535B "), Some(Rgb(0xf4535b)));
        assert_eq!(parse_hex("#fa0"), Some(Rgb(0xffaa00)));
        assert_eq!(parse_hex("#12345"), None);
        assert_eq!(parse_hex("zzzzzz"), None);
        assert_eq!(parse_hex("+12345"), None);
        assert_eq!(hex(Rgb(0xf4535b)), "#F4535B");
        assert_eq!(hex(Rgb(0x00000a)), "#00000A");
    }
}
