//! The properties panel. It follows the selection, and shows the layout
//! settings when nothing is selected.

use eframe::egui::{
    self, Color32, DragValue, Mesh, Pos2, Rect, RichText, Sense, Shape, Slider, Stroke, StrokeKind,
    Ui, pos2, vec2,
};

use super::editor::Editor;
use super::geometry::ElementRef;
use super::library::{clock_label, shape_label};
use super::sensor_picker;
use crate::desktop::app::view::{ACCENT, AMBER, BORDER, GREEN, INSET, MUTED, TEXT, segmented};
use crate::overlay::model::{
    Align, Anchor, ClockFormat, Direction, Fill, Font, Layout, MAX_ANGLE, MAX_CORNER_RADIUS,
    MAX_LINE_THICKNESS, MAX_OUTLINE, MAX_SHAPES, MAX_STATIC_CHARS, MAX_TEXT_SIZE, MAX_TEXTS,
    MIN_TEXT_SIZE, Rect as ElementRect, Rgb, ShapeElement, ShapeKind, Stop, TextBackground,
    TextElement, TextKind, Title, UnitMode,
};
use crate::overlay::text::clock;
use crate::playback::media::Format;
use crate::sensors::Sensor;

const LABEL_WIDTH: f32 = 70.0;
const CLOCK_FORMATS: [ClockFormat; 7] = [
    ClockFormat::Time24,
    ClockFormat::Time24Seconds,
    ClockFormat::Time12,
    ClockFormat::DateIso,
    ClockFormat::DateDayMonthYear,
    ClockFormat::DateMonthDayYear,
    ClockFormat::Weekday,
];
/// The fill of a new gradient's end stop.
const GRADIENT_END: Rgb = Rgb(0xf4535b);
/// The color of a new title.
const TITLE_COLOR: Rgb = Rgb(0x9da4b2);

/// What the panel needs besides the layout.
pub struct PanelContext<'a> {
    pub display_name: &'a str,
    pub format: Format,
    pub sensors: &'a [Sensor],
    pub sensors_error: Option<&'a str>,
    /// The LibreHardwareMonitor address. Shown on Windows only.
    pub sensor_source: &'a mut String,
}

/// What the panel did in one frame.
#[derive(Default)]
pub struct PanelResponse {
    pub text_changed: bool,
    pub shapes_changed: bool,
    pub import: bool,
    pub export: bool,
    pub reset: bool,
    /// The sensor address was saved and should be read now.
    pub test_source: bool,
    pub error: Option<String>,
}

enum HeaderAction {
    Duplicate,
    Delete,
}

pub fn show(
    ui: &mut Ui,
    editor: &mut Editor,
    layout: &mut Layout,
    context: PanelContext<'_>,
) -> PanelResponse {
    let display = context.format.dimensions();
    let before = layout.clone();
    let mut response = PanelResponse::default();
    let mut action = None;
    match editor.selection {
        None => layout_section(ui, editor, layout, context, &mut response),
        Some(ElementRef::Text(id)) => {
            if let Some(text) = layout.texts.iter_mut().find(|text| text.id == id) {
                action = header(ui, text_type(&text.kind), true);
                text_sections(ui, editor, text, &context, display);
            }
        }
        Some(ElementRef::Shape(id)) => {
            if let Some(shape) = layout.shapes.iter_mut().find(|shape| shape.id == id) {
                action = header(ui, shape_label(shape.kind), false);
                shape_sections(ui, shape, display);
            }
        }
    }
    if *layout != before {
        layout.sanitize(display);
        if editor.panel_edit.is_none() {
            editor.panel_edit = Some(before.clone());
        }
    }
    // A field edit ends when no field has focus and no button is held.
    let editing = ui.ctx().wants_keyboard_input() || ui.input(|input| input.pointer.any_down());
    if !editing {
        editor.flush_edit(layout);
    }
    match action {
        Some(HeaderAction::Duplicate) => {
            editor.flush_edit(layout);
            if let Err(error) = editor.duplicate(layout, display) {
                response.error = Some(error);
            }
        }
        Some(HeaderAction::Delete) => {
            editor.flush_edit(layout);
            editor.delete(layout);
        }
        None => {}
    }
    response.text_changed = layout.texts != before.texts;
    response.shapes_changed = layout.shapes != before.shapes;
    response
}

fn text_type(kind: &TextKind) -> &'static str {
    match kind {
        TextKind::Sensor { .. } => "Sensor",
        TextKind::Static { .. } => "Text",
        TextKind::Clock { .. } => "Clock / date",
    }
}

fn header(ui: &mut Ui, name: &str, live: bool) -> Option<HeaderAction> {
    let mut action = None;
    ui.horizontal(|ui| {
        ui.label(RichText::new(name).size(15.0).strong());
        if live {
            ui.label(RichText::new("Live").size(11.0).color(GREEN));
        } else {
            ui.label(RichText::new("Baked").size(11.0).color(AMBER));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("Delete").on_hover_text("Del").clicked() {
                action = Some(HeaderAction::Delete);
            }
            if ui
                .small_button("Duplicate")
                .on_hover_text("Ctrl+D")
                .clicked()
            {
                action = Some(HeaderAction::Duplicate);
            }
        });
    });
    action
}

fn section(ui: &mut Ui, title: &str) {
    ui.add_space(6.0);
    ui.separator();
    ui.label(RichText::new(title).size(13.0).strong());
}

fn row<R>(ui: &mut Ui, label: &str, content: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal(|ui| {
        ui.add_sized(
            [LABEL_WIDTH, 20.0],
            egui::Label::new(RichText::new(label).color(MUTED)),
        );
        content(ui)
    })
    .inner
}

fn hint(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(12.0).color(MUTED));
}

fn color_button(ui: &mut Ui, rgb: &mut Rgb) {
    let [_, red, green, blue] = rgb.0.to_be_bytes();
    let mut bytes = [red, green, blue];
    if egui::color_picker::color_edit_button_srgb(ui, &mut bytes).changed() {
        *rgb = Rgb(u32::from_be_bytes([0, bytes[0], bytes[1], bytes[2]]));
    }
}

fn color(rgb: Rgb, opacity: u8) -> Color32 {
    let [_, red, green, blue] = rgb.0.to_be_bytes();
    let alpha = (u16::from(opacity.min(100)) * 255 / 100) as u8;
    Color32::from_rgba_unmultiplied(red, green, blue, alpha)
}

fn layout_section(
    ui: &mut Ui,
    editor: &mut Editor,
    layout: &Layout,
    context: PanelContext<'_>,
    response: &mut PanelResponse,
) {
    let display = context.format.dimensions();
    ui.label(RichText::new("Layout").size(15.0).strong());
    hint(ui, "Select an element to edit it.");
    ui.add_space(4.0);
    row(ui, "Display", |ui| {
        ui.label(format!(
            "{} · {} × {}",
            context.display_name, display.0, display.1
        ));
    });
    row(ui, "Text", |ui| {
        ui.label(format!("{} / {MAX_TEXTS}", layout.texts.len()));
    });
    row(ui, "Shapes", |ui| {
        ui.label(format!("{} / {MAX_SHAPES}", layout.shapes.len()));
    });
    section(ui, "Preview");
    row(ui, "Values", |ui| {
        let mut placeholder = !editor.preview_live;
        segmented(ui, 150.0, ["Live", "88"], &mut placeholder);
        editor.preview_live = !placeholder;
    });
    row(ui, "Background", |ui| {
        ui.checkbox(&mut editor.show_media, "Active media");
    });
    if cfg!(windows) {
        section(ui, "Sensor address");
        hint(
            ui,
            "The LibreHardwareMonitor web server. Turn it on in LibreHardwareMonitor under Options, Remote Web Server.",
        );
        let draft = editor
            .source_draft
            .get_or_insert_with(|| context.sensor_source.clone());
        let mut test = false;
        ui.horizontal(|ui| {
            let field = ui.add(
                egui::TextEdit::singleline(draft)
                    .hint_text(crate::sensors::DEFAULT_SOURCE)
                    .desired_width(ui.available_width() - 60.0),
            );
            test = field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            test |= ui.button("Test").clicked();
        });
        if test {
            match crate::sensors::check_source(draft.trim()) {
                Ok(()) => {
                    *context.sensor_source = draft.trim().to_owned();
                    editor.source_error = None;
                    response.test_source = true;
                }
                Err(error) => editor.source_error = Some(error),
            }
        }
        if let Some(error) = &editor.source_error {
            ui.label(RichText::new(error).size(12.0).color(ACCENT));
        } else if let Some(error) = context.sensors_error {
            ui.label(RichText::new(error).size(12.0).color(AMBER));
        } else if !context.sensors.is_empty() {
            ui.label(
                RichText::new(format!("{} sensors found", context.sensors.len()))
                    .size(12.0)
                    .color(GREEN),
            );
        }
    }
    section(ui, "File");
    ui.horizontal(|ui| {
        response.import = ui
            .button("Import")
            .on_hover_text("Replace this layout with one from a JSON file")
            .clicked();
        response.export = ui
            .button("Export")
            .on_hover_text("Save this layout as a JSON file")
            .clicked();
        response.reset = ui
            .button(RichText::new("Reset").color(ACCENT))
            .on_hover_text("Remove every element of this layout")
            .clicked();
    });
}

fn text_sections(
    ui: &mut Ui,
    editor: &mut Editor,
    text: &mut TextElement,
    context: &PanelContext<'_>,
    display: (u32, u32),
) {
    match &mut text.kind {
        TextKind::Sensor {
            metric,
            decimals,
            unit,
            title,
        } => {
            section(ui, "Sensor");
            sensor_picker::show(ui, metric, &mut editor.sensor_filter, context.sensors);
            if sensor_picker::missing(metric, context.sensors) {
                ui.label(
                    RichText::new("Not found on this PC")
                        .size(12.0)
                        .color(AMBER),
                );
            }
            row(ui, "Decimals", |ui| {
                for value in 0..=3 {
                    ui.selectable_value(decimals, value, value.to_string());
                }
            });
            row(ui, "Unit", |ui| {
                for (mode, label) in [
                    (UnitMode::Auto, "Auto"),
                    (UnitMode::Hidden, "Hidden"),
                    (UnitMode::Celsius, "°C"),
                    (UnitMode::Fahrenheit, "°F"),
                ] {
                    ui.selectable_value(unit, mode, label);
                }
            });
            let mut shown = title.is_some();
            row(ui, "Title", |ui| ui.checkbox(&mut shown, "Show"));
            if shown != title.is_some() {
                *title = shown.then(|| Title {
                    text: sensor_picker::metric_label(metric, context.sensors),
                    size: 36,
                    color: TITLE_COLOR,
                });
            }
            if let Some(title) = title {
                row(ui, "Text", |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut title.text)
                            .char_limit(MAX_STATIC_CHARS)
                            .desired_width(f32::INFINITY),
                    );
                });
                row(ui, "Size", |ui| {
                    ui.add(DragValue::new(&mut title.size).range(MIN_TEXT_SIZE..=MAX_TEXT_SIZE));
                    color_button(ui, &mut title.color);
                });
            }
        }
        TextKind::Static { text } => {
            section(ui, "Text");
            ui.add(
                egui::TextEdit::singleline(text)
                    .char_limit(MAX_STATIC_CHARS)
                    .desired_width(f32::INFINITY),
            );
            hint(
                ui,
                &format!("{} / {MAX_STATIC_CHARS}", text.chars().count()),
            );
        }
        TextKind::Clock { format } => {
            section(ui, "Clock / date");
            let now = chrono::Local::now().naive_local();
            egui::ComboBox::from_id_salt("system-info-clock")
                .width(ui.available_width())
                .selected_text(format!(
                    "{} · {}",
                    clock_label(*format),
                    clock(*format, now)
                ))
                .show_ui(ui, |ui| {
                    for option in CLOCK_FORMATS {
                        ui.selectable_value(
                            format,
                            option,
                            format!("{} · {}", clock_label(option), clock(option, now)),
                        );
                    }
                });
        }
    }

    section(ui, "Text style");
    row(ui, "Font", |ui| {
        egui::ComboBox::from_id_salt("system-info-font")
            .selected_text(font_label(text.style.font))
            .show_ui(ui, |ui| {
                for font in Font::ALL {
                    ui.selectable_value(&mut text.style.font, font, font_label(font));
                }
            });
    });
    row(ui, "Size", |ui| {
        ui.add(DragValue::new(&mut text.style.size).range(MIN_TEXT_SIZE..=MAX_TEXT_SIZE));
        color_button(ui, &mut text.style.color);
    });
    row(ui, "Align", |ui| {
        for (align, label) in [
            (Align::Left, "Left"),
            (Align::Center, "Center"),
            (Align::Right, "Right"),
        ] {
            ui.selectable_value(&mut text.style.align, align, label);
        }
    });

    section(ui, "Text background");
    let kind = match text.background {
        TextBackground::None => 0,
        TextBackground::Solid { .. } => 1,
        TextBackground::Gradient { .. } => 2,
    };
    let mut chosen = kind;
    ui.horizontal(|ui| {
        for (index, label) in ["None", "Solid", "Gradient"].into_iter().enumerate() {
            ui.selectable_value(&mut chosen, index, label);
        }
    });
    if chosen != kind {
        let base = match text.background {
            TextBackground::Solid { color } => color,
            TextBackground::Gradient { start, .. } => start,
            TextBackground::None => Rgb(0x1a1c23),
        };
        text.background = match chosen {
            1 => TextBackground::Solid { color: base },
            2 => TextBackground::Gradient {
                start: base,
                end: GRADIENT_END,
                direction: Direction::Horizontal,
            },
            _ => TextBackground::None,
        };
    }
    match &mut text.background {
        TextBackground::None => {}
        TextBackground::Solid { color } => {
            row(ui, "Color", |ui| color_button(ui, color));
        }
        TextBackground::Gradient {
            start,
            end,
            direction,
        } => {
            let (rect, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), 14.0), Sense::hover());
            let (first, second) = (color(*start, 100), color(*end, 100));
            match direction {
                Direction::Horizontal => quad(ui, rect, [first, second, second, first]),
                Direction::Vertical => quad(ui, rect, [first, first, second, second]),
            }
            row(ui, "Start", |ui| color_button(ui, start));
            row(ui, "End", |ui| color_button(ui, end));
            row(ui, "Direction", |ui| {
                ui.selectable_value(direction, Direction::Horizontal, "Horizontal");
                ui.selectable_value(direction, Direction::Vertical, "Vertical");
            });
            hint(
                ui,
                "The display supports two-color gradients, horizontal or vertical only.",
            );
        }
    }

    section(ui, "Position");
    position(ui, &mut text.rect, display, true);
}

fn font_label(font: Font) -> &'static str {
    match font {
        Font::Regular => "Regular",
        Font::Bold => "Bold",
        Font::Medium => "Medium",
        Font::Light => "Light",
    }
}

fn position(ui: &mut Ui, rect: &mut ElementRect, display: (u32, u32), height: bool) {
    let max_x = i32::try_from(display.0).unwrap_or(i32::MAX);
    let max_y = i32::try_from(display.1).unwrap_or(i32::MAX);
    row(ui, "Position", |ui| {
        ui.label("X");
        ui.add(DragValue::new(&mut rect.x).range(0..=max_x));
        ui.label("Y");
        ui.add(DragValue::new(&mut rect.y).range(0..=max_y));
    });
    row(ui, "Size", |ui| {
        ui.label("W");
        ui.add(DragValue::new(&mut rect.width).range(1..=display.0));
        if height {
            ui.label("H");
            ui.add(DragValue::new(&mut rect.height).range(1..=display.1));
        }
    });
}

fn shape_sections(ui: &mut Ui, shape: &mut ShapeElement, display: (u32, u32)) {
    section(ui, "Type");
    let mut kind = shape.kind;
    ui.horizontal(|ui| {
        for (option, label) in [
            (ShapeKind::Rectangle { corner_radius: 24 }, "Rectangle"),
            (ShapeKind::Ellipse, "Ellipse"),
            (ShapeKind::Line { thickness: 4 }, "Line"),
        ] {
            let selected = std::mem::discriminant(&kind) == std::mem::discriminant(&option);
            if ui.add(egui::Button::selectable(selected, label)).clicked() && !selected {
                kind = option;
            }
        }
    });
    if kind != shape.kind {
        shape.kind = kind;
        if matches!(kind, ShapeKind::Line { .. }) && !matches!(shape.fill, Fill::Solid { .. }) {
            shape.fill = Fill::Solid {
                color: Rgb(0xFFFFFF),
                opacity: 100,
            };
        }
    }

    if let ShapeKind::Line { thickness } = &mut shape.kind {
        section(ui, "Line");
        if let Fill::Solid { color, .. } = &mut shape.fill {
            row(ui, "Color", |ui| color_button(ui, color));
        }
        row(ui, "Thickness", |ui| {
            ui.add(DragValue::new(thickness).range(1..=MAX_LINE_THICKNESS));
        });
        row(ui, "Opacity", |ui| {
            ui.add(Slider::new(&mut shape.opacity, 0..=100).suffix(" %"));
        });
        section(ui, "Position");
        position(ui, &mut shape.rect, display, false);
        return;
    }

    section(ui, "Fill");
    fill_section(ui, &mut shape.fill);
    row(ui, "Opacity", |ui| {
        ui.add(Slider::new(&mut shape.opacity, 0..=100).suffix(" %"));
    });

    section(ui, "Outline");
    row(ui, "Width", |ui| {
        ui.add(DragValue::new(&mut shape.outline.width).range(0..=MAX_OUTLINE));
        color_button(ui, &mut shape.outline.color);
    });
    if let ShapeKind::Rectangle { corner_radius } = &mut shape.kind {
        row(ui, "Corners", |ui| {
            ui.add(DragValue::new(corner_radius).range(0..=MAX_CORNER_RADIUS));
        });
    }

    section(ui, "Position");
    position(ui, &mut shape.rect, display, true);
}

fn fill_section(ui: &mut Ui, fill: &mut Fill) {
    let kind = fill_kind(fill);
    let mut chosen = kind;
    ui.horizontal_wrapped(|ui| {
        for (index, label) in ["None", "Solid", "Linear", "Radial"]
            .into_iter()
            .enumerate()
        {
            ui.selectable_value(&mut chosen, index, label);
        }
    });
    if chosen != kind {
        *fill = convert_fill(*fill, chosen);
    }
    let mut swap = false;
    match fill {
        Fill::None => {}
        Fill::Solid { color, opacity } => {
            row(ui, "Color", |ui| color_button(ui, color));
            row(ui, "Opacity", |ui| {
                ui.add(Slider::new(opacity, 0..=100).suffix(" %"));
            });
        }
        Fill::Linear { start, end, angle } => {
            stops(ui, start, end);
            swap = ui.button("Swap stops").clicked();
            row(ui, "Angle", |ui| {
                ui.add(Slider::new(angle, 0..=MAX_ANGLE).suffix("°"));
            });
            ui.horizontal(|ui| {
                ui.add_space(LABEL_WIDTH + 8.0);
                for index in 0..8 {
                    let preset = preset_angle(index);
                    if angle_button(ui, preset, *angle == preset) {
                        *angle = preset;
                    }
                }
            });
        }
        Fill::Radial { start, end, center } => {
            stops(ui, start, end);
            swap = ui.button("Swap stops").clicked();
            row(ui, "Center", |ui| anchor_grid(ui, center));
        }
    }
    if swap {
        swap_stops(fill);
    }
}

fn fill_kind(fill: &Fill) -> usize {
    match fill {
        Fill::None => 0,
        Fill::Solid { .. } => 1,
        Fill::Linear { .. } => 2,
        Fill::Radial { .. } => 3,
    }
}

/// The fill of another kind, keeping the colors it can.
fn convert_fill(fill: Fill, kind: usize) -> Fill {
    let end = Stop {
        color: GRADIENT_END,
        position: 100,
        opacity: 100,
    };
    let (start, end) = match fill {
        Fill::Linear { start, end, .. } | Fill::Radial { start, end, .. } => (start, end),
        Fill::Solid { color, opacity } => (
            Stop {
                color,
                position: 0,
                opacity,
            },
            end,
        ),
        Fill::None => (
            Stop {
                color: Rgb(0x1a1c23),
                position: 0,
                opacity: 100,
            },
            end,
        ),
    };
    match kind {
        1 => Fill::Solid {
            color: start.color,
            opacity: start.opacity,
        },
        2 => Fill::Linear {
            start,
            end,
            angle: 0,
        },
        3 => Fill::Radial {
            start,
            end,
            center: Anchor::Center,
        },
        _ => Fill::None,
    }
}

fn stops(ui: &mut Ui, start: &mut Stop, end: &mut Stop) {
    gradient_preview(ui, *start, *end);
    for (label, stop) in [("Start", start), ("End", end)] {
        row(ui, label, |ui| {
            color_button(ui, &mut stop.color);
            ui.add(Slider::new(&mut stop.position, 0..=100).suffix(" %"))
                .on_hover_text("Place along the gradient");
        });
        row(ui, "", |ui| {
            ui.add(Slider::new(&mut stop.opacity, 0..=100).text("opacity"));
        });
    }
}

/// The two stops over a checkerboard, so transparency shows.
fn gradient_preview(ui: &mut Ui, start: Stop, end: Stop) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::hover());
    let painter = ui.painter_at(rect);
    let cell = 6.0;
    let mut y = rect.top();
    let mut odd_row = false;
    while y < rect.bottom() {
        let mut x = rect.left();
        let mut odd = odd_row;
        while x < rect.right() {
            let square = Rect::from_min_size(pos2(x, y), vec2(cell, cell)).intersect(rect);
            painter.rect_filled(
                square,
                0,
                if odd {
                    Color32::from_gray(92)
                } else {
                    Color32::from_gray(58)
                },
            );
            odd = !odd;
            x += cell;
        }
        odd_row = !odd_row;
        y += cell;
    }
    let place = |position: u8| rect.left() + rect.width() * f32::from(position.min(100)) / 100.0;
    let (first, second) = if start.position <= end.position {
        (start, end)
    } else {
        (end, start)
    };
    let (left, right) = (place(first.position), place(second.position));
    let (a, b) = (
        color(first.color, first.opacity),
        color(second.color, second.opacity),
    );
    quad(
        ui,
        Rect::from_x_y_ranges(rect.left()..=left, rect.y_range()),
        [a, a, a, a],
    );
    quad(
        ui,
        Rect::from_x_y_ranges(left..=right, rect.y_range()),
        [a, b, b, a],
    );
    quad(
        ui,
        Rect::from_x_y_ranges(right..=rect.right(), rect.y_range()),
        [b, b, b, b],
    );
    painter.rect_stroke(rect, 0, Stroke::new(1.0_f32, BORDER), StrokeKind::Inside);
}

/// A rect with corner colors: top left, top right, bottom right, bottom left.
fn quad(ui: &Ui, rect: Rect, colors: [Color32; 4]) {
    let mut mesh = Mesh::default();
    for (corner, color) in [
        rect.left_top(),
        rect.right_top(),
        rect.right_bottom(),
        rect.left_bottom(),
    ]
    .into_iter()
    .zip(colors)
    {
        mesh.colored_vertex(corner, color);
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    ui.painter().add(Shape::mesh(mesh));
}

/// A button with an arrow at `angle`. Returns whether it was clicked.
fn angle_button(ui: &mut Ui, angle: u16, selected: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            true,
            selected,
            format!("{angle}°"),
        )
    });
    let painter = ui.painter();
    painter.rect(
        rect,
        4,
        if selected || response.hovered() {
            INSET
        } else {
            Color32::TRANSPARENT
        },
        Stroke::new(1.0_f32, if selected { ACCENT } else { BORDER }),
        StrokeKind::Inside,
    );
    let radians = f32::from(angle).to_radians();
    let direction = vec2(radians.cos(), radians.sin());
    let center = rect.center();
    let tip = center + direction * 7.0;
    let stroke = Stroke::new(1.5_f32, if selected { ACCENT } else { TEXT });
    painter.line_segment([center - direction * 7.0, tip], stroke);
    let side = vec2(-direction.y, direction.x);
    painter.line_segment([tip, tip - direction * 4.0 + side * 3.0], stroke);
    painter.line_segment([tip, tip - direction * 4.0 - side * 3.0], stroke);
    response.clicked()
}

fn anchor_grid(ui: &mut Ui, center: &mut Anchor) {
    let (rect, _) = ui.allocate_exact_size(vec2(54.0, 54.0), Sense::hover());
    for (index, anchor) in Anchor::ALL.into_iter().enumerate() {
        let (x, y) = anchor.fraction();
        let cell = Rect::from_center_size(
            Pos2::new(rect.left() + 9.0 + x * 36.0, rect.top() + 9.0 + y * 36.0),
            vec2(14.0, 14.0),
        );
        let response = ui.interact(cell, ui.id().with(("anchor", index)), Sense::click());
        let selected = *center == anchor;
        ui.painter().rect(
            cell,
            3,
            if selected { ACCENT } else { INSET },
            Stroke::new(1.0_f32, if response.hovered() { ACCENT } else { BORDER }),
            StrokeKind::Inside,
        );
        if response.clicked() {
            *center = anchor;
        }
    }
}

/// Swaps the colors and opacities of the two gradient stops. Positions stay.
fn swap_stops(fill: &mut Fill) {
    if let Fill::Linear { start, end, .. } | Fill::Radial { start, end, .. } = fill {
        std::mem::swap(&mut start.color, &mut end.color);
        std::mem::swap(&mut start.opacity, &mut end.opacity);
    }
}

/// The angle of the preset arrow at `index`: 0, 45, 90 and so on to 315.
fn preset_angle(index: usize) -> u16 {
    u16::try_from(index % 8).unwrap_or(0) * 45
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stop(color: u32, position: u8, opacity: u8) -> Stop {
        Stop {
            color: Rgb(color),
            position,
            opacity,
        }
    }

    #[test]
    fn swap_stops_swaps_colors_and_opacity_but_keeps_positions() {
        let mut fill = Fill::Linear {
            start: stop(0xff0000, 10, 100),
            end: stop(0x0000ff, 90, 40),
            angle: 45,
        };
        swap_stops(&mut fill);
        assert_eq!(
            fill,
            Fill::Linear {
                start: stop(0x0000ff, 10, 40),
                end: stop(0xff0000, 90, 100),
                angle: 45,
            }
        );
        let mut radial = Fill::Radial {
            start: stop(1, 0, 100),
            end: stop(2, 100, 50),
            center: Anchor::Top,
        };
        swap_stops(&mut radial);
        assert_eq!(
            radial,
            Fill::Radial {
                start: stop(2, 0, 50),
                end: stop(1, 100, 100),
                center: Anchor::Top,
            }
        );
        let mut solid = Fill::Solid {
            color: Rgb(3),
            opacity: 70,
        };
        swap_stops(&mut solid);
        assert_eq!(
            solid,
            Fill::Solid {
                color: Rgb(3),
                opacity: 70
            }
        );
    }

    #[test]
    fn preset_angles_step_by_45_degrees() {
        let angles: Vec<u16> = (0..8).map(preset_angle).collect();
        assert_eq!(angles, [0, 45, 90, 135, 180, 225, 270, 315]);
    }

    #[test]
    fn fills_keep_their_colors_when_the_kind_changes() {
        let solid = Fill::Solid {
            color: Rgb(0x123456),
            opacity: 60,
        };
        let Fill::Linear { start, .. } = convert_fill(solid, 2) else {
            panic!("expected a linear gradient");
        };
        assert_eq!((start.color, start.opacity), (Rgb(0x123456), 60));
        assert_eq!(convert_fill(solid, 0), Fill::None);
    }
}
