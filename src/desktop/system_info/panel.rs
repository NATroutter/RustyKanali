//! The properties panel. It follows the selection, and shows the layout
//! settings when nothing is selected.

use eframe::egui::{
    self, Color32, Mesh, Pos2, Rect, RichText, ScrollArea, Sense, Shape, Stroke, StrokeKind, Ui,
    emath::Numeric, pos2, vec2,
};

use std::collections::HashMap;

use super::dropdown::{self, Look};
use super::editor::Editor;
use super::geometry::ElementRef;
use super::json_tree;
use super::library::{clock_label, shape_label};
use super::sensor_picker;
use super::web_sources::{self, WebResponse};
use super::widgets::{
    CONTROL_HEIGHT, Icon, LABEL_WIDTH, caps, check, field, field_with_button, hint, icon_button,
    kind_icon, number, number_fill, section, segmented, slider, swatch, tag,
};
use crate::desktop::app::view::{ACCENT, AMBER, BORDER, GREEN, INSET, MUTED, TEXT};
use crate::overlay::model::{
    Align, Anchor, ClockFormat, Direction, Fill, Font, Layout, MAX_ANGLE, MAX_CORNER_RADIUS,
    MAX_LINE_THICKNESS, MAX_OUTLINE, MAX_SHAPES, MAX_STATIC_CHARS, MAX_TEMPLATE, MAX_TEXT_SIZE,
    MAX_TEXTS, MIN_TEXT_SIZE, Rect as ElementRect, Rgb, ShapeElement, ShapeKind, Stop,
    TextBackground, TextElement, TextKind, Title, UnitMode, WebSource,
};
use crate::overlay::text::{WebValues, clock, web_body};
use crate::overlay::web_template::render;
use crate::playback::media::Format;
use crate::sensors::Sensor;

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
    pub web_sources: &'a [WebSource],
    /// The editor's last request of each web source.
    pub web_responses: &'a HashMap<String, WebResponse>,
    /// The last good body of each web source.
    pub web_values: &'a WebValues,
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
    /// A web source to request now, by name.
    pub request_source: Option<String>,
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
        None => {
            title_row(ui, Icon::Grid, MUTED, "Layout", None);
            body(ui, |ui| {
                layout_section(ui, editor, layout, context, &mut response);
            });
        }
        Some(ElementRef::Text(id)) => {
            if let Some(text) = layout.texts.iter_mut().find(|text| text.id == id) {
                let (icon, name) = text_type(&text.kind);
                action = title_row(ui, icon, GREEN, name, Some(("live", GREEN)));
                body(ui, |ui| {
                    text_sections(ui, editor, text, &context, display, &mut response)
                });
            }
        }
        Some(ElementRef::Shape(id)) => {
            if let Some(shape) = layout.shapes.iter_mut().find(|shape| shape.id == id) {
                let icon = shape_icon(shape.kind);
                action = title_row(
                    ui,
                    icon,
                    AMBER,
                    shape_label(shape.kind),
                    Some(("baked", AMBER)),
                );
                body(ui, |ui| shape_sections(ui, shape, display));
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

fn text_type(kind: &TextKind) -> (Icon, &'static str) {
    match kind {
        TextKind::Sensor { .. } => (Icon::Sensor, "Sensor"),
        TextKind::Static { .. } => (Icon::Text, "Text"),
        TextKind::Clock { .. } => (Icon::Clock, "Clock / date"),
        TextKind::Web { .. } => (Icon::Web, "Web data"),
    }
}

fn shape_icon(kind: ShapeKind) -> Icon {
    match kind {
        ShapeKind::Rectangle { .. } => Icon::Rectangle,
        ShapeKind::Ellipse => Icon::Ellipse,
        ShapeKind::Line { .. } => Icon::Line,
    }
}

/// The panel heading. Elements get a tag and the duplicate and delete
/// buttons.
fn title_row(
    ui: &mut Ui,
    icon: Icon,
    color: Color32,
    name: &str,
    label: Option<(&str, Color32)>,
) -> Option<HeaderAction> {
    let mut action = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        kind_icon(ui, icon, color);
        ui.label(RichText::new(name).size(15.0).strong().color(TEXT));
        let Some((text, tint)) = label else {
            ui.add_space(CONTROL_HEIGHT);
            return;
        };
        tag(ui, text, tint);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            if icon_button(ui, Icon::Delete, "Delete (Del)", true, 28.0).clicked() {
                action = Some(HeaderAction::Delete);
            }
            if icon_button(ui, Icon::Duplicate, "Duplicate (Ctrl+D)", true, 28.0).clicked() {
                action = Some(HeaderAction::Duplicate);
            }
        });
    });
    let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(line, 0, BORDER);
    action
}

/// The scrolling part of the panel under the heading.
fn body(ui: &mut Ui, content: impl FnOnce(&mut Ui)) {
    ScrollArea::vertical()
        .id_salt("system-info-properties")
        .auto_shrink([false, false])
        .max_height(ui.available_height())
        .scroll_source(super::widgets::NO_DRAG)
        .show(ui, |ui| {
            // Room for the scroll bar.
            ui.set_width(ui.available_width() - 8.0);
            content(ui);
            ui.add_space(4.0);
        });
}

/// A select that fills the rest of the row.
fn select<T: PartialEq + Copy>(ui: &mut Ui, id: &str, value: &mut T, options: &[(T, &str)]) {
    let width = ui.available_width();
    dropdown::select(ui, id, value, options, width, Look::Field);
}

/// A full width button.
fn wide_button(ui: &mut Ui, text: impl Into<egui::WidgetText>) -> egui::Response {
    ui.add_sized(
        [ui.available_width(), CONTROL_HEIGHT],
        egui::Button::new(text),
    )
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
    hint(
        ui,
        "Select an element on the canvas or in the layers to edit it.",
    );
    section(ui, "Display");
    field(ui, "Display", |ui| {
        ui.label(format!(
            "{} · {} × {}",
            context.display_name, display.0, display.1
        ));
    });
    field(ui, "Contents", |ui| {
        ui.label(format!(
            "{} live text, {} shapes",
            layout.texts.len(),
            layout.shapes.len()
        ))
        .on_hover_text(format!(
            "Up to {MAX_TEXTS} live text elements and {MAX_SHAPES} shapes"
        ));
    });
    section(ui, "Preview");
    field(ui, "Background", |ui| {
        select(
            ui,
            "system-info-background",
            &mut editor.show_media,
            &[(true, "Current media frame"), (false, "Black")],
        );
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
        let (field, mut test) =
            field_with_button(ui, draft, crate::sensors::DEFAULT_SOURCE, "Test");
        test |= field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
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
    section(ui, "Web sources");
    field(ui, "Sources", |ui| {
        ui.label(match context.web_sources.len() {
            0 => "None yet".to_owned(),
            1 => "1 source".to_owned(),
            count => format!("{count} sources"),
        });
    });
    if wide_button(ui, "Manage sources")
        .on_hover_text("Add and test the web requests that Web data elements read")
        .clicked()
    {
        editor.open_sources = Some(String::new());
    }
    section(ui, "Layout file");
    ui.columns(2, |columns| {
        response.import = wide_button(&mut columns[0], "Import")
            .on_hover_text("Replace this layout with one from a JSON file")
            .clicked();
        response.export = wide_button(&mut columns[1], "Export")
            .on_hover_text("Save this layout as a JSON file")
            .clicked();
    });
    response.reset = ui
        .add_sized(
            [ui.available_width(), CONTROL_HEIGHT],
            egui::Button::new(RichText::new("Reset to empty layout").color(ACCENT))
                .fill(Color32::TRANSPARENT)
                .stroke(Stroke::new(1.0_f32, ACCENT.gamma_multiply(0.5))),
        )
        .on_hover_text("Remove every element of this layout")
        .clicked();
    hint(
        ui,
        "A layout belongs to one display size. Export it to keep a copy or to move it to another PC.",
    );
}

/// The fields of a Web data element, borrowed from its kind.
struct WebFields<'a> {
    source: &'a mut String,
    template: &'a mut String,
    decimals: &'a mut Option<u8>,
    fallback: &'a mut String,
}

fn web_sections(
    ui: &mut Ui,
    editor: &mut Editor,
    fields: WebFields<'_>,
    context: &PanelContext<'_>,
    response: &mut PanelResponse,
) {
    let WebFields {
        source,
        template,
        decimals,
        fallback,
    } = fields;
    section(ui, "Web data");
    let found = web_sources::find(context.web_sources, source).map(|found| found.name.clone());
    field(ui, "Source", |ui| {
        let width = ui.available_width();
        let current = found.clone().unwrap_or_else(|| {
            if source.trim().is_empty() {
                "Choose a source".to_owned()
            } else {
                source.clone()
            }
        });
        dropdown::dropdown(
            ui,
            "system-info-web-source",
            current,
            width,
            dropdown::MIN_LIST_WIDTH,
            Look::Field,
            |ui| {
                dropdown::list(ui, |ui| {
                    for option in context.web_sources {
                        let selected = found.as_deref() == Some(option.name.as_str());
                        if dropdown::option(ui, selected, &option.name, Some(option.method.name()))
                            && !selected
                        {
                            option.name.clone_into(source);
                            if !context.web_responses.contains_key(&option.name) {
                                response.request_source = Some(option.name.clone());
                            }
                        }
                    }
                    if dropdown::option(ui, false, "Manage sources…", None) {
                        editor.open_sources = Some(source.clone());
                    }
                });
            },
        );
    });
    if found.is_none() {
        field(ui, "", |ui| {
            if source.trim().is_empty() {
                hint(ui, "Choose a source, or add one in Manage sources.");
            } else {
                ui.label(RichText::new("Source not found").size(12.0).color(ACCENT));
            }
        });
    }
    // The template gets the whole width and grows with its text, so long
    // templates stay readable.
    field(ui, "Template", |ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                RichText::new(format!("{} / {MAX_TEMPLATE}", template.chars().count()))
                    .size(11.5)
                    .color(MUTED),
            );
        });
    });
    ui.add(
        egui::TextEdit::multiline(template)
            .char_limit(MAX_TEMPLATE)
            .font(egui::FontId::monospace(12.5))
            .desired_rows(5)
            .desired_width(f32::INFINITY)
            .margin(vec2(8.0, 6.0))
            .hint_text(RichText::new("{main.temp} °C").color(MUTED)),
    );
    field(ui, "Decimals", |ui| {
        select(
            ui,
            "system-info-web-decimals",
            decimals,
            &[
                (None, "Auto"),
                (Some(0), "0"),
                (Some(1), "1"),
                (Some(2), "2"),
                (Some(3), "3"),
            ],
        );
    });
    field(ui, "Fallback", |ui| {
        ui.add_sized(
            [ui.available_width(), CONTROL_HEIGHT],
            egui::TextEdit::singleline(fallback)
                .char_limit(MAX_STATIC_CHARS)
                .vertical_align(egui::Align::Center),
        )
        .on_hover_text("Shown while the source has no value");
    });
    let body = web_body(context.web_values, source);
    field(ui, "Preview", |ui| {
        let shown = match body {
            Some(body) => render(template, Some(body), *decimals, fallback),
            None => fallback.clone(),
        };
        ui.add(egui::Label::new(RichText::new(shown).color(TEXT)).truncate());
    });
    section(ui, "Fields");
    let last = found
        .as_ref()
        .and_then(|name| context.web_responses.get(name));
    match last.map(|last| &last.result) {
        Some(Ok(fetched)) => {
            hint(ui, "Click a value to add it to the template.");
            if let Some(placeholder) = json_tree::show(ui, "system-info-web-fields", &fetched.body)
                && template.chars().count() + placeholder.chars().count() <= MAX_TEMPLATE
            {
                template.push_str(&placeholder);
            }
        }
        Some(Err(error)) => {
            ui.label(RichText::new(error).size(12.0).color(ACCENT));
        }
        None if found.is_some() => {
            hint(
                ui,
                "Press Send request in Manage sources to see the fields.",
            );
        }
        None => {}
    }
}

fn text_sections(
    ui: &mut Ui,
    editor: &mut Editor,
    text: &mut TextElement,
    context: &PanelContext<'_>,
    display: (u32, u32),
    response: &mut PanelResponse,
) {
    match &mut text.kind {
        TextKind::Sensor {
            metric,
            decimals,
            unit,
            title,
        } => {
            section(ui, "Value");
            field(ui, "Sensor", |ui| {
                sensor_picker::show(ui, metric, &mut editor.sensor_filter, context.sensors);
            });
            if sensor_picker::missing(metric, context.sensors) {
                field(ui, "", |ui| {
                    ui.label(
                        RichText::new("Not found on this PC")
                            .size(12.0)
                            .color(AMBER),
                    );
                });
            }
            field(ui, "Decimals", |ui| number_fill(ui, decimals, 0..=3, ""));
            field(ui, "Unit", |ui| {
                select(
                    ui,
                    "system-info-unit",
                    unit,
                    &[
                        (UnitMode::Auto, "Auto"),
                        (UnitMode::Hidden, "Hidden"),
                        (UnitMode::Celsius, "°C"),
                        (UnitMode::Fahrenheit, "°F"),
                    ],
                );
            });
            section(ui, "Title");
            let mut shown = title.is_some();
            field(ui, "Show", |ui| {
                check(ui, &mut shown, "Above the value", 13.0)
            });
            if shown != title.is_some() {
                *title = shown.then(|| Title {
                    text: sensor_picker::metric_label(metric, context.sensors),
                    size: 36,
                    color: TITLE_COLOR,
                });
            }
            if let Some(title) = title {
                field(ui, "Text", |ui| {
                    ui.add_sized(
                        [ui.available_width(), CONTROL_HEIGHT],
                        egui::TextEdit::singleline(&mut title.text)
                            .char_limit(MAX_STATIC_CHARS)
                            .vertical_align(egui::Align::Center),
                    );
                });
                field(ui, "Size", |ui| {
                    number_fill(ui, &mut title.size, MIN_TEXT_SIZE..=MAX_TEXT_SIZE, " px");
                });
                field(ui, "Color", |ui| swatch(ui, &mut title.color));
            }
        }
        TextKind::Static { text } => {
            section(ui, "Text");
            field(ui, "Text", |ui| {
                ui.add_sized(
                    [ui.available_width(), CONTROL_HEIGHT],
                    egui::TextEdit::singleline(text)
                        .char_limit(MAX_STATIC_CHARS)
                        .vertical_align(egui::Align::Center),
                );
            });
            field(ui, "", |ui| {
                hint(
                    ui,
                    &format!("{} of {MAX_STATIC_CHARS} characters", text.chars().count()),
                );
            });
        }
        TextKind::Clock { format } => {
            section(ui, "Clock / date");
            let now = chrono::Local::now().naive_local();
            field(ui, "Format", |ui| {
                let width = ui.available_width();
                let current = clock_label(*format);
                dropdown::dropdown(
                    ui,
                    "system-info-clock",
                    current,
                    width,
                    dropdown::MIN_LIST_WIDTH,
                    Look::Field,
                    |ui| {
                        dropdown::list(ui, |ui| {
                            for option in CLOCK_FORMATS {
                                let example = clock(option, now);
                                let label = clock_label(option);
                                if dropdown::option(ui, *format == option, label, Some(&example)) {
                                    *format = option;
                                }
                            }
                        });
                    },
                );
            });
            field(ui, "Shows", |ui| {
                ui.label(RichText::new(clock(*format, now)).color(MUTED));
            });
        }
        TextKind::Web {
            source,
            template,
            decimals,
            fallback,
        } => web_sections(
            ui,
            editor,
            WebFields {
                source,
                template,
                decimals,
                fallback,
            },
            context,
            response,
        ),
    }

    section(ui, "Text style");
    field(ui, "Font", |ui| {
        let options = Font::ALL.map(|font| (font, font_label(font)));
        select(ui, "system-info-font", &mut text.style.font, &options);
    });
    field(ui, "Size", |ui| {
        number_fill(
            ui,
            &mut text.style.size,
            MIN_TEXT_SIZE..=MAX_TEXT_SIZE,
            " px",
        );
    });
    field(ui, "Color", |ui| swatch(ui, &mut text.style.color));
    field(ui, "Align", |ui| {
        segmented(
            ui,
            &mut text.style.align,
            &[
                (Align::Left, "Left"),
                (Align::Center, "Center"),
                (Align::Right, "Right"),
            ],
        );
    });

    section(ui, "Text background");
    let kind = match text.background {
        TextBackground::None => 0,
        TextBackground::Solid { .. } => 1,
        TextBackground::Gradient { .. } => 2,
    };
    let mut chosen = kind;
    field(ui, "Type", |ui| {
        select(
            ui,
            "system-info-text-background",
            &mut chosen,
            &[(0, "None"), (1, "Solid color"), (2, "Gradient")],
        );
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
            field(ui, "Color", |ui| swatch(ui, color));
        }
        TextBackground::Gradient {
            start,
            end,
            direction,
        } => {
            let (rect, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), 16.0), Sense::hover());
            let (first, second) = (color(*start, 100), color(*end, 100));
            match direction {
                Direction::Horizontal => quad(ui, rect, [first, second, second, first]),
                Direction::Vertical => quad(ui, rect, [first, first, second, second]),
            }
            ui.painter()
                .rect_stroke(rect, 4, Stroke::new(1.0_f32, BORDER), StrokeKind::Inside);
            field(ui, "Start", |ui| swatch(ui, start));
            field(ui, "End", |ui| swatch(ui, end));
            field(ui, "Direction", |ui| {
                segmented(
                    ui,
                    direction,
                    &[
                        (Direction::Horizontal, "→ Horizontal"),
                        (Direction::Vertical, "↓ Vertical"),
                    ],
                );
            });
            hint(
                ui,
                "The display supports two-color gradients, horizontal or vertical only.",
            );
        }
    }

    section(ui, "Position (display pixels)");
    position(ui, &mut text.rect, display, true);
}

fn font_label(font: Font) -> &'static str {
    match font {
        Font::Regular => "Roboto Regular",
        Font::Bold => "Roboto Bold",
        Font::Medium => "Roboto Medium",
        Font::Light => "Roboto Light",
    }
}

/// X, Y, width and height in one row, each with a small label above.
fn position(ui: &mut Ui, rect: &mut ElementRect, display: (u32, u32), height: bool) {
    let max_x = i32::try_from(display.0).unwrap_or(i32::MAX);
    let max_y = i32::try_from(display.1).unwrap_or(i32::MAX);
    let columns = if height { 4.0 } else { 3.0 };
    let spacing = ui.spacing().item_spacing.x;
    let width = ((ui.available_width() - spacing * (columns - 1.0)) / columns).floor();
    ui.horizontal(|ui| {
        cell(ui, "X", &mut rect.x, 0..=max_x, width);
        cell(ui, "Y", &mut rect.y, 0..=max_y, width);
        cell(ui, "W", &mut rect.width, 1..=display.0, width);
        if height {
            cell(ui, "H", &mut rect.height, 1..=display.1, width);
        }
    });
}

fn cell<N: Numeric>(
    ui: &mut Ui,
    label: &str,
    value: &mut N,
    range: std::ops::RangeInclusive<N>,
    width: f32,
) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.set_width(width);
        ui.label(caps(label));
        number(ui, value, range, width);
    });
}

fn shape_sections(ui: &mut Ui, shape: &mut ShapeElement, display: (u32, u32)) {
    section(ui, "Shape");
    let current = match shape.kind {
        ShapeKind::Rectangle { .. } => 0,
        ShapeKind::Ellipse => 1,
        ShapeKind::Line { .. } => 2,
    };
    let mut chosen = current;
    field(ui, "Shape", |ui| {
        select(
            ui,
            "system-info-shape",
            &mut chosen,
            &[(0, "Rectangle"), (1, "Ellipse"), (2, "Line")],
        );
    });
    if chosen != current {
        shape.kind = match chosen {
            0 => ShapeKind::Rectangle { corner_radius: 24 },
            1 => ShapeKind::Ellipse,
            _ => ShapeKind::Line { thickness: 4 },
        };
        if matches!(shape.kind, ShapeKind::Line { .. }) && !matches!(shape.fill, Fill::Solid { .. })
        {
            shape.fill = Fill::Solid {
                color: Rgb(0xFFFFFF),
                opacity: 100,
            };
        }
    }

    if let ShapeKind::Line { thickness } = &mut shape.kind {
        section(ui, "Line");
        if let Fill::Solid { color, .. } = &mut shape.fill {
            field(ui, "Color", |ui| swatch(ui, color));
        }
        field(ui, "Thickness", |ui| {
            slider(ui, thickness, 1..=MAX_LINE_THICKNESS, " px");
        });
        field(ui, "Opacity", |ui| {
            slider(ui, &mut shape.opacity, 0..=100, " %");
        });
        section(ui, "Position (display pixels)");
        position(ui, &mut shape.rect, display, false);
        baked_hint(ui);
        return;
    }

    section(ui, "Fill");
    fill_section(ui, &mut shape.fill);
    field(ui, "Shape opacity", |ui| {
        slider(ui, &mut shape.opacity, 0..=100, " %");
    });

    section(ui, "Outline");
    field(ui, "Width", |ui| {
        number_fill(ui, &mut shape.outline.width, 0..=MAX_OUTLINE, " px");
    });
    if shape.outline.width > 0 {
        field(ui, "Color", |ui| swatch(ui, &mut shape.outline.color));
    }
    if let ShapeKind::Rectangle { corner_radius } = &mut shape.kind {
        section(ui, "Corners");
        field(ui, "Radius", |ui| {
            slider(ui, corner_radius, 0..=MAX_CORNER_RADIUS, " px");
        });
    }

    section(ui, "Position (display pixels)");
    position(ui, &mut shape.rect, display, true);
    baked_hint(ui);
}

fn baked_hint(ui: &mut Ui) {
    ui.add_space(4.0);
    hint(
        ui,
        "Shapes are painted into your media, below the live text. Changes need \"Apply to media\".",
    );
}

fn fill_section(ui: &mut Ui, fill: &mut Fill) {
    let kind = fill_kind(fill);
    let mut chosen = kind;
    field(ui, "Type", |ui| {
        select(
            ui,
            "system-info-fill",
            &mut chosen,
            &[
                (0, "None"),
                (1, "Solid color"),
                (2, "Linear gradient"),
                (3, "Radial gradient"),
            ],
        );
    });
    if chosen != kind {
        *fill = convert_fill(*fill, chosen);
    }
    let mut swap = false;
    match fill {
        Fill::None => {}
        Fill::Solid { color, opacity } => {
            field(ui, "Color", |ui| swatch(ui, color));
            field(ui, "Opacity", |ui| {
                slider(ui, opacity, 0..=100, " %");
            });
        }
        Fill::Linear { start, end, angle } => {
            stops(ui, start, end);
            swap = wide_button(ui, "⇄ Swap start and end").clicked();
            field(ui, "Angle", |ui| {
                slider(ui, angle, 0..=MAX_ANGLE, "°");
            });
            ui.horizontal(|ui| {
                ui.add_space(LABEL_WIDTH + ui.spacing().item_spacing.x);
                ui.spacing_mut().item_spacing.x = 3.0;
                let size = ((ui.available_width() - 7.0 * 3.0) / 8.0).clamp(16.0, 26.0);
                for index in 0..8 {
                    let preset = preset_angle(index);
                    if angle_button(ui, preset, *angle == preset, size) {
                        *angle = preset;
                    }
                }
            });
        }
        Fill::Radial { start, end, center } => {
            stops(ui, start, end);
            swap = wide_button(ui, "⇄ Swap start and end").clicked();
            field(ui, "Center", |ui| anchor_grid(ui, center));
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
        field(ui, label, |ui| {
            super::color_picker::button(ui, &mut stop.color, false);
            slider(ui, &mut stop.position, 0..=100, " %").on_hover_text("Place along the gradient");
        });
        field(ui, "Opacity", |ui| {
            slider(ui, &mut stop.opacity, 0..=100, " %");
        });
    }
}

/// The two stops over a checkerboard, so transparency shows.
fn gradient_preview(ui: &mut Ui, start: Stop, end: Stop) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::hover());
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
    painter.rect_stroke(rect, 4, Stroke::new(1.0_f32, BORDER), StrokeKind::Inside);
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
fn angle_button(ui: &mut Ui, angle: u16, selected: bool, size: f32) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(size, size), Sense::click());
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
        5,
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
    let reach = size * 0.28;
    let tip = center + direction * reach;
    let stroke = Stroke::new(1.5_f32, if selected { ACCENT } else { TEXT });
    painter.line_segment([center - direction * reach, tip], stroke);
    let side = vec2(-direction.y, direction.x);
    painter.line_segment([tip, tip - direction * 4.0 + side * 3.0], stroke);
    painter.line_segment([tip, tip - direction * 4.0 - side * 3.0], stroke);
    response.on_hover_text(format!("{angle}°")).clicked()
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
