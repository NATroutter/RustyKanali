//! The System info page: header, element library, layers and canvas area.

use std::time::Duration;

use eframe::egui::{
    self, Align, Align2, Color32, CursorIcon, FontId, Frame, Id, Key, KeyboardShortcut, LayerId,
    Modifiers, Order, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};

use super::canvas::{self, Background};
use super::editor::Editor;
use super::geometry::ElementRef;
use super::history::History;
use super::library::{LayerRow, LibraryItem, layer_rows};
use super::panel;
use super::widgets::{
    CONTROL_HEIGHT, Icon, caps, card, compact, dot_label, icon_button, paint_icon, pill, tag,
};
use crate::desktop::app::view::{
    ACCENT, AMBER, BORDER, GREEN, HOVER, INSET, MUTED, SELECTED, SURFACE, TEXT, editor_modal,
    primary,
};
use crate::overlay::model::{INTERVALS, Layout, SystemInfo, format_key};
use crate::overlay::text::Values;
use crate::playback::media::Format;
use crate::sensors::Sensor;

const LEFT_PANEL: f32 = 210.0;
const RIGHT_PANEL: f32 = 310.0;
/// Space between the editor columns.
const GAP: f32 = 12.0;
/// Height of the bar under the canvas.
const BAR_HEIGHT: f32 = 34.0;
/// The editor columns are never shorter than this.
const MIN_WORK_HEIGHT: f32 = 460.0;
/// Below this canvas width the properties move under the canvas.
const MIN_CENTER: f32 = 520.0;
/// The canvas is never limited to less than this height.
const MIN_CANVAS_HEIGHT: f32 = 200.0;
/// The smallest height of the properties under the canvas.
const MIN_STACKED_PANEL: f32 = 300.0;
/// Room under the editor for the status card and the page margin.
const STATUS_ROOM: f32 = 76.0;
/// The grid steps the user can choose, in display pixels.
const GRIDS: [u32; 4] = [10, 20, 40, 80];

/// Whether the shapes on the canvas differ from the shapes in the media.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Banner {
    Hidden,
    ShapesChanged,
}

/// `baked` is the shapes hash of the media on the display, `None` for media
/// without shapes.
fn banner_state(layout: &Layout, baked: Option<u64>) -> Banner {
    let current = (!layout.shapes.is_empty()).then(|| layout.shapes_hash());
    if current == baked {
        Banner::Hidden
    } else {
        Banner::ShapesChanged
    }
}

/// What the page works on for one frame.
pub struct PageState<'a> {
    pub info: &'a mut SystemInfo,
    pub editor: &'a mut Editor,
    pub format: Format,
    pub display_name: &'a str,
    /// Whether sensor readings arrive.
    pub live: bool,
    /// The active media thumbnails.
    pub background: Background<'a>,
    pub values: Values<'a>,
    pub sensors: &'a [Sensor],
    pub sensors_error: Option<&'a str>,
    /// Media from RustyKanali plays on the display.
    pub playing: bool,
    pub apply: ApplyState,
    /// "Text sent", or why the text did not reach the display.
    pub text_status: Result<String, String>,
}

/// Progress of "Apply to media".
pub enum ApplyState {
    Idle,
    Working(String, Option<f32>),
    /// Finished a moment ago.
    Applied,
}

/// What happened on the page in one frame.
#[derive(Default)]
pub struct Outcome {
    /// The layout or the overlay settings changed.
    pub changed: bool,
    /// The sensor address was saved and should be read now.
    pub test_source: bool,
    /// "Apply to media" was pressed.
    pub apply_shapes: bool,
    pub errors: Vec<String>,
}

#[derive(Default)]
struct HeaderAction {
    settings: bool,
    undo: bool,
    redo: bool,
}

pub fn show(ui: &mut Ui, state: PageState<'_>) -> Outcome {
    let PageState {
        info,
        editor,
        format,
        display_name,
        live,
        background,
        values,
        sensors,
        sensors_error,
        playing,
        apply,
        text_status,
    } = state;
    compact(ui);
    let mut outcome = Outcome::default();
    let display = format.dimensions();
    let key = format_key(format);
    let action = header(ui, info, &editor.history, live);
    outcome.changed |= action.settings;
    let interval = Duration::from_secs(u64::from(info.interval_seconds));
    let layout = info.layouts.entry(key.to_owned()).or_default();
    if action.undo && editor.undo(layout) || action.redo && editor.redo(layout) {
        outcome.changed = true;
    }
    let banner = banner_state(layout, info.baked_hashes.get(key).copied());
    if banner == Banner::Hidden && editor.baked_shapes.get(key) != Some(&layout.shapes) {
        editor
            .baked_shapes
            .insert(key.to_owned(), layout.shapes.clone());
    }
    ui.add_space(10.0);
    if let Some(error) = sensors_error {
        notice(ui, Tone::Error, |ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Sensors unavailable").strong());
                ui.label(RichText::new(error).size(12.0));
            });
        });
    }
    if info.enabled && (banner == Banner::ShapesChanged || !matches!(apply, ApplyState::Idle)) {
        shapes_banner(ui, &apply, playing, editor, layout, key, &mut outcome);
    }

    // The editor columns fill the window height. A narrow window puts the
    // properties under the canvas, so the canvas keeps a usable size.
    let total_width = ui.available_width();
    let three_columns = total_width - LEFT_PANEL - RIGHT_PANEL - 2.0 * GAP;
    let stacked = three_columns < MIN_CENTER;
    let free_width = if stacked {
        (total_width - LEFT_PANEL - GAP).max(240.0)
    } else {
        three_columns
    };
    let under_canvas = if stacked {
        GAP + MIN_STACKED_PANEL
    } else {
        0.0
    };
    let visible = ui.clip_rect().bottom() - ui.cursor().top() - STATUS_ROOM;
    // On a very wide window the canvas is as tall as the window allows and
    // sits in the middle of the free space.
    // A narrow window scrolls instead, so its canvas keeps the full width.
    let canvas_room = (visible - GAP - BAR_HEIGHT).max(MIN_CANVAS_HEIGHT);
    let center_width = if stacked {
        free_width
    } else {
        free_width.min(canvas_room * display.0 as f32 / display.1 as f32)
    };
    let inset = ((free_width - center_width) / 2.0).floor();
    let canvas_height = center_width * display.1 as f32 / display.0 as f32;
    let height = visible
        .max(canvas_height + GAP + BAR_HEIGHT + under_canvas)
        .max(MIN_WORK_HEIGHT);
    let mut properties = panel::PanelResponse::default();
    let sensor_source = &mut info.sensor_source;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = GAP;
        column(ui, LEFT_PANEL, height, |ui| {
            filled_card(ui, |ui| {
                library(ui, editor, layout, display, &mut outcome);
                layers(ui, editor, layout);
            });
        });
        // Taken by whichever column shows the properties.
        let mut context = Some(panel::PanelContext {
            display_name,
            format,
            sensors,
            sensors_error,
            sensor_source,
        });
        ui.add_space(inset);
        column(ui, center_width, height, |ui| {
            let background = if editor.show_media {
                background
            } else {
                Background::None
            };
            let canvas = canvas::show(ui, editor, layout, display, background, values, interval);
            outcome.changed |= canvas.text_changed || canvas.shapes_changed;
            editor.cursor = canvas.cursor;
            if let Some((item, at)) = canvas.drop {
                add(item, editor, layout, Some(at), display, &mut outcome);
            }
            ui.add_space(GAP - ui.spacing().item_spacing.y);
            canvas_bar(ui, editor, display_name, display);
            if stacked && let Some(context) = context.take() {
                ui.add_space(GAP - ui.spacing().item_spacing.y);
                filled_card(ui, |ui| {
                    properties = panel::show(ui, editor, layout, context)
                });
            }
        });
        ui.add_space(inset);
        if let Some(context) = context.take() {
            column(ui, RIGHT_PANEL, height, |ui| {
                filled_card(ui, |ui| {
                    properties = panel::show(ui, editor, layout, context)
                });
            });
        }
    });
    outcome.changed |=
        properties.text_changed || properties.shapes_changed || properties.test_source;
    outcome.test_source = properties.test_source;
    outcome.errors.extend(properties.error);
    if properties.import {
        import(editor, layout, display, &mut outcome);
    }
    if properties.export {
        export(layout, key, &mut outcome);
    }
    if properties.reset {
        editor.confirm_reset = true;
    }
    reset_dialog(ui, editor, layout, &mut outcome);
    element_keys(ui, editor, layout, display, &mut outcome);
    let banner = banner_state(layout, info.baked_hashes.get(key).copied());
    ui.add_space(GAP - ui.spacing().item_spacing.y);
    status_bar(ui, &text_status, banner, layout, sensors, sensors_error);
    outcome
}

/// A column of a fixed width and height.
fn column(ui: &mut Ui, width: f32, height: f32, content: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(
        vec2(width, height),
        egui::Layout::top_down(Align::Min),
        |ui| {
            ui.set_width(width);
            content(ui);
        },
    );
}

/// A card that fills the rest of its column.
fn filled_card(ui: &mut Ui, content: impl FnOnce(&mut Ui)) {
    card(ui, |ui| {
        ui.set_min_height(ui.available_height());
        content(ui);
    });
}

#[derive(Clone, Copy)]
enum Tone {
    Warning,
    Done,
    Error,
}

/// A tinted strip above the editor.
fn notice(ui: &mut Ui, tone: Tone, content: impl FnOnce(&mut Ui)) {
    let (fill, stroke, text) = match tone {
        Tone::Warning => (
            Color32::from_rgb(71, 55, 29),
            Color32::from_rgb(120, 90, 40),
            Color32::from_rgb(240, 195, 109),
        ),
        Tone::Done => (
            Color32::from_rgb(32, 62, 53),
            Color32::from_rgb(50, 110, 90),
            Color32::from_rgb(118, 222, 178),
        ),
        Tone::Error => (
            ACCENT.gamma_multiply(0.14),
            ACCENT.gamma_multiply(0.6),
            Color32::from_rgb(250, 170, 175),
        ),
    };
    Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, stroke))
        .corner_radius(8)
        .inner_margin(egui::Margin::symmetric(12, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.visuals_mut().override_text_color = Some(text);
            ui.horizontal(content);
        });
    ui.add_space(GAP - ui.spacing().item_spacing.y);
}

fn shapes_banner(
    ui: &mut Ui,
    apply: &ApplyState,
    playing: bool,
    editor: &mut Editor,
    layout: &mut Layout,
    key: &str,
    outcome: &mut Outcome,
) {
    match apply {
        ApplyState::Working(message, fraction) => notice(ui, Tone::Warning, |ui| {
            ui.label(message);
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                ui.add(
                    egui::ProgressBar::new(fraction.unwrap_or(0.0))
                        .animate(fraction.is_none())
                        .desired_width(180.0)
                        .desired_height(6.0)
                        .fill(AMBER),
                );
            });
        }),
        ApplyState::Applied => notice(ui, Tone::Done, |ui| {
            ui.label("Shapes applied to the display.");
            ui.add_space(CONTROL_HEIGHT);
        }),
        ApplyState::Idle => notice(ui, Tone::Warning, |ui| {
            let text = if playing {
                "Shapes changed. They show on the display after you apply them to the media."
            } else {
                "Shapes changed. Nothing from RustyKanali plays, so they are applied on a black background."
            };
            ui.label(text);
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                ui.visuals_mut().override_text_color = None;
                if ui.add(primary("Apply to media")).clicked() {
                    outcome.apply_shapes = true;
                }
                let baked = editor.baked_shapes.get(key).cloned();
                if ui
                    .add_enabled(
                        baked.is_some(),
                        egui::Button::new("Discard").fill(Color32::TRANSPARENT),
                    )
                    .on_hover_text("Put back the shapes that the media has")
                    .on_disabled_hover_text("The shapes in the media are not known.")
                    .clicked()
                    && let Some(shapes) = baked
                {
                    editor.replace_shapes(layout, shapes);
                    outcome.changed = true;
                }
            });
        }),
    }
}

fn status_bar(
    ui: &mut Ui,
    text_status: &Result<String, String>,
    banner: Banner,
    layout: &Layout,
    sensors: &[Sensor],
    sensors_error: Option<&str>,
) {
    card(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 18.0;
            match text_status {
                Ok(text) if text == "Text off" => dot_label(ui, MUTED, text, MUTED),
                Ok(text) => dot_label(ui, GREEN, text, MUTED),
                Err(reason) => dot_label(ui, AMBER, reason, AMBER),
            }
            match banner {
                Banner::Hidden if layout.shapes.is_empty() => {
                    dot_label(ui, MUTED, "No shapes", MUTED);
                }
                Banner::Hidden => dot_label(ui, GREEN, "Shapes baked into the media", MUTED),
                Banner::ShapesChanged => dot_label(ui, AMBER, "Shapes not applied", AMBER),
            }
            let source = if cfg!(windows) {
                "LibreHardwareMonitor"
            } else {
                "this PC"
            };
            if sensors_error.is_some() {
                dot_label(ui, AMBER, "Sensors unavailable", AMBER);
            } else if sensors.is_empty() {
                dot_label(ui, MUTED, "Sensors not read yet", MUTED);
            } else {
                dot_label(
                    ui,
                    GREEN,
                    &format!("{} sensors found ({source})", sensors.len()),
                    MUTED,
                );
            }
            if cfg!(windows)
                && !sensors.is_empty()
                && !sensors.iter().any(|sensor| sensor.id == "cpu.temperature")
            {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    dot_label(ui, AMBER, "CPU temperature needs PawnIO.", AMBER);
                    ui.hyperlink_to(
                        RichText::new("Install PawnIO").size(12.0),
                        "https://pawnio.eu",
                    );
                });
            }
        });
    });
}

/// Replaces the layout with one from a JSON file, after checking it.
fn import(editor: &mut Editor, layout: &mut Layout, display: (u32, u32), outcome: &mut Outcome) {
    let Some(path) = rfd::FileDialog::new()
        .set_title("Import a system info layout")
        .add_filter("Layout", &["json"])
        .pick_file()
    else {
        return;
    };
    let imported = std::fs::read_to_string(&path)
        .map_err(|error| error.to_string())
        .and_then(|text| serde_json::from_str::<Layout>(&text).map_err(|error| error.to_string()))
        .and_then(|mut imported| {
            imported.sanitize(display);
            imported.validate()?;
            Ok(imported)
        });
    match imported {
        Ok(imported) => {
            editor.record(layout);
            editor.selection = None;
            *layout = imported;
            outcome.changed = true;
        }
        Err(error) => outcome
            .errors
            .push(format!("Could not import the layout. {error}")),
    }
}

/// Saves the layout as a JSON file.
fn export(layout: &Layout, key: &str, outcome: &mut Outcome) {
    let Some(path) = rfd::FileDialog::new()
        .set_title("Export the system info layout")
        .set_file_name(format!("system-info-{key}.json"))
        .add_filter("Layout", &["json"])
        .save_file()
    else {
        return;
    };
    let written = serde_json::to_string_pretty(layout)
        .map_err(|error| error.to_string())
        .and_then(|json| std::fs::write(&path, json).map_err(|error| error.to_string()));
    if let Err(error) = written {
        outcome
            .errors
            .push(format!("Could not export the layout. {error}"));
    }
}

fn reset_dialog(ui: &Ui, editor: &mut Editor, layout: &mut Layout, outcome: &mut Outcome) {
    if !editor.confirm_reset {
        return;
    }
    let mut reset = false;
    let mut close = false;
    let modal = editor_modal("system-info-reset").show(ui.ctx(), |ui| {
        ui.set_width(380.0);
        ui.label(RichText::new("Reset this layout?").size(17.0).strong());
        ui.label(
            "Every text element and shape for this display size is removed. Undo brings them back.",
        );
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            close = ui.button("Cancel").clicked();
            reset = ui.add(primary("Reset")).clicked();
        });
    });
    if reset {
        editor.record(layout);
        editor.selection = None;
        *layout = Layout::default();
        outcome.changed = true;
    }
    if reset || close || modal.should_close() {
        editor.confirm_reset = false;
    }
}

/// Delete removes the selection and Ctrl+D copies it.
fn element_keys(
    ui: &Ui,
    editor: &mut Editor,
    layout: &mut Layout,
    display: (u32, u32),
    outcome: &mut Outcome,
) {
    if editor.selection.is_none() || ui.ctx().wants_keyboard_input() {
        return;
    }
    let (delete, duplicate) = ui.input_mut(|input| {
        (
            input.consume_key(Modifiers::NONE, Key::Delete)
                || input.consume_key(Modifiers::NONE, Key::Backspace),
            input.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::D)),
        )
    });
    if delete {
        editor.delete(layout);
        outcome.changed = true;
    } else if duplicate {
        match editor.duplicate(layout, display) {
            Ok(_) => outcome.changed = true,
            Err(error) => outcome.errors.push(error),
        }
    }
}

/// Grid, snap, the pointer position and the display under the canvas.
fn canvas_bar(ui: &mut Ui, editor: &mut Editor, display_name: &str, display: (u32, u32)) {
    Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(6)
        .inner_margin(egui::Margin::symmetric(10, 2))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let (icon, _) = ui.allocate_exact_size(vec2(15.0, CONTROL_HEIGHT), Sense::hover());
                paint_icon(
                    ui.painter(),
                    Rect::from_center_size(icon.center(), vec2(15.0, 15.0)),
                    Icon::Grid,
                    MUTED,
                );
                ui.label(RichText::new("Grid").size(12.0).color(MUTED));
                egui::ComboBox::from_id_salt("system-info-grid")
                    .width(64.0)
                    .selected_text(format!("{} px", editor.grid))
                    .show_ui(ui, |ui| {
                        for grid in GRIDS {
                            ui.selectable_value(&mut editor.grid, grid, format!("{grid} px"));
                        }
                    });
                ui.add_space(6.0);
                ui.checkbox(&mut editor.snap, RichText::new("Snap").size(12.0))
                    .on_hover_text("Hold Alt while dragging to place freely");
                ui.checkbox(&mut editor.show_grid, RichText::new("Show grid").size(12.0));
                // The display and the pointer position only show when they fit.
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 14.0;
                    let name =
                        RichText::new(format!("{display_name} · {} × {}", display.0, display.1))
                            .size(12.0)
                            .color(MUTED);
                    let position = editor
                        .cursor
                        .map_or_else(|| "x – y –".to_owned(), |(x, y)| format!("x {x} y {y}"));
                    let position = RichText::new(position).size(12.0).color(MUTED);
                    let width = |text: &RichText| {
                        egui::WidgetText::from(text.clone())
                            .into_galley(
                                ui,
                                Some(egui::TextWrapMode::Extend),
                                f32::INFINITY,
                                egui::TextStyle::Body,
                            )
                            .size()
                            .x
                    };
                    let (name_width, position_width) = (width(&name), width(&position));
                    if ui.available_width() >= name_width + position_width + 30.0 {
                        ui.label(name);
                    }
                    if ui.available_width() >= position_width + 10.0 {
                        ui.add_sized(
                            [position_width.max(76.0), CONTROL_HEIGHT],
                            egui::Label::new(position),
                        );
                    }
                });
            });
        });
}

fn header(ui: &mut Ui, info: &mut SystemInfo, history: &History, live: bool) -> HeaderAction {
    let mut action = HeaderAction::default();
    // The controls sit at the right edge. Their width comes from the previous
    // frame, because egui lays out in one pass. While it is unknown, or when
    // the controls do not fit next to the title, they go on a row of their own.
    let width_id = Id::new("system-info-header-width");
    let width: Option<f32> = ui.data(|data| data.get_temp(width_id));
    let mut placed = false;
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(RichText::new("System info").size(32.0).strong());
            ui.label(
                RichText::new("Live text on top of your media, shapes baked in underneath.")
                    .size(13.0)
                    .color(MUTED),
            );
        });
        if let Some(width) = width
            && ui.available_width() >= width + GAP
        {
            ui.add_space(ui.available_width() - width);
            header_controls(ui, info, history, live, &mut action, width_id, Some(width));
            placed = true;
        }
    });
    if !placed {
        ui.horizontal(|ui| {
            if let Some(width) = width
                && ui.available_width() > width
            {
                ui.add_space(ui.available_width() - width);
            }
            header_controls(ui, info, history, live, &mut action, width_id, width);
        });
    }
    // Text fields keep their own undo.
    if !ui.ctx().wants_keyboard_input() {
        ui.input_mut(|input| {
            let undo = KeyboardShortcut::new(Modifiers::COMMAND, Key::Z);
            let redo = KeyboardShortcut::new(Modifiers::COMMAND, Key::Y);
            let redo_shift = KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z);
            // The longer shortcut first, so Ctrl+Shift+Z is not read as Ctrl+Z.
            if input.consume_shortcut(&redo_shift) || input.consume_shortcut(&redo) {
                action.redo = true;
            } else if input.consume_shortcut(&undo) {
                action.undo = true;
            }
        });
    }
    action
}

/// The switch, the interval, the sensor state and undo and redo. Saves the
/// width they take under `width_id`.
fn header_controls(
    ui: &mut Ui,
    info: &mut SystemInfo,
    history: &History,
    live: bool,
    action: &mut HeaderAction,
    width_id: Id,
    width: Option<f32>,
) {
    let start = ui.cursor().left();
    ui.spacing_mut().item_spacing.x = 8.0;
    pill(ui, |ui| {
        if small_switch(ui, "Show on display", info.enabled).clicked() {
            info.enabled = !info.enabled;
            action.settings = true;
        }
        ui.label(RichText::new("Show on display").color(MUTED));
    });
    pill(ui, |ui| {
        ui.label(RichText::new("Update every").color(MUTED));
        let mut interval = info.interval_seconds;
        egui::ComboBox::from_id_salt("system-info-interval")
            .width(54.0)
            .selected_text(format!("{interval} s"))
            .show_ui(ui, |ui| {
                for seconds in INTERVALS {
                    ui.selectable_value(&mut interval, seconds, format!("{seconds} s"));
                }
            });
        if interval != info.interval_seconds {
            info.interval_seconds = interval;
            action.settings = true;
        }
    });
    pill(ui, |ui| {
        if live {
            dot_label(ui, GREEN, "Live", MUTED);
        } else {
            dot_label(ui, AMBER, "No sensor data", MUTED);
        }
    });
    pill(ui, |ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        action.undo =
            icon_button(ui, Icon::Undo, "Undo (Ctrl+Z)", history.can_undo(), 26.0).clicked();
        action.redo =
            icon_button(ui, Icon::Redo, "Redo (Ctrl+Y)", history.can_redo(), 26.0).clicked();
    });
    let used = ui.min_rect().right() - start;
    if width.is_none_or(|width| (used - width).abs() > 0.5) {
        ui.data_mut(|data| data.insert_temp(width_id, used));
        ui.ctx().request_repaint();
    }
}

/// A small on and off switch.
fn small_switch(ui: &mut Ui, label: &str, on: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(34.0, CONTROL_HEIGHT), Sense::click());
    response
        .widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, true, on, label));
    let track = Rect::from_center_size(rect.center(), vec2(32.0, 17.0));
    let fill = if on {
        ACCENT
    } else {
        Color32::from_rgb(58, 61, 73)
    };
    ui.painter().rect_filled(track, 9, fill);
    let x = if on {
        track.right() - 8.5
    } else {
        track.left() + 8.5
    };
    ui.painter()
        .circle_filled(pos2(x, track.center().y), 6.5, Color32::WHITE);
    response.on_hover_cursor(CursorIcon::PointingHand)
}

fn add(
    item: LibraryItem,
    editor: &mut Editor,
    layout: &mut Layout,
    at: Option<(i32, i32)>,
    display: (u32, u32),
    outcome: &mut Outcome,
) {
    match item.add(editor, layout, at, display) {
        Ok(_) => outcome.changed = true,
        Err(error) => outcome.errors.push(error),
    }
}

fn item_icon(item: LibraryItem) -> Icon {
    match item {
        LibraryItem::Sensor => Icon::Sensor,
        LibraryItem::Text => Icon::Text,
        LibraryItem::Clock => Icon::Clock,
        LibraryItem::Rectangle => Icon::Rectangle,
        LibraryItem::Ellipse => Icon::Ellipse,
        LibraryItem::Line => Icon::Line,
    }
}

/// A group label with a tag on the right.
fn group_heading(ui: &mut Ui, title: &str, label: &str, color: Color32) {
    ui.horizontal(|ui| {
        ui.label(caps(title));
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            tag(ui, label, color);
        });
    });
}

fn library(
    ui: &mut Ui,
    editor: &mut Editor,
    layout: &mut Layout,
    display: (u32, u32),
    outcome: &mut Outcome,
) {
    group_heading(ui, "Live text", "instant", GREEN);
    for item in LibraryItem::TEXTS {
        let size = vec2(ui.available_width(), 32.0);
        if let Some(item) = tile(ui, item, size, false) {
            add(item, editor, layout, None, display, outcome);
        }
    }
    ui.add_space(4.0);
    group_heading(ui, "Shapes", "baked", AMBER);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        let width = ((ui.available_width() - 10.0) / 3.0).floor();
        for item in LibraryItem::SHAPES {
            if let Some(item) = tile(ui, item, vec2(width, 50.0), true) {
                add(item, editor, layout, None, display, outcome);
            }
        }
    });
}

/// A library tile. Click adds the element in the center, dragging places it
/// on the canvas. Returns the item when clicked.
fn tile(ui: &mut Ui, item: LibraryItem, size: egui::Vec2, stacked: bool) -> Option<LibraryItem> {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, item.label()));
    let response = response
        .on_hover_cursor(CursorIcon::Grab)
        .on_hover_text("Click to add in the center, or drag onto the canvas");
    let active = response.hovered() || response.dragged();
    let painter = ui.painter();
    painter.rect(
        rect,
        6,
        INSET,
        Stroke::new(
            1.0_f32,
            if active {
                ACCENT.gamma_multiply(0.6)
            } else {
                BORDER
            },
        ),
        StrokeKind::Inside,
    );
    let icon = item_icon(item);
    if stacked {
        paint_icon(
            painter,
            Rect::from_center_size(pos2(rect.center().x, rect.top() + 17.0), vec2(16.0, 16.0)),
            icon,
            MUTED,
        );
        painter.text(
            pos2(rect.center().x, rect.bottom() - 13.0),
            Align2::CENTER_CENTER,
            item.label(),
            FontId::proportional(11.0),
            TEXT,
        );
    } else {
        paint_icon(
            painter,
            Rect::from_center_size(pos2(rect.left() + 18.0, rect.center().y), vec2(16.0, 16.0)),
            icon,
            MUTED,
        );
        painter.text(
            pos2(rect.left() + 34.0, rect.center().y),
            Align2::LEFT_CENTER,
            item.label(),
            FontId::proportional(13.0),
            TEXT,
        );
        // A drag handle of six dots.
        for row in 0..3 {
            for column in 0..2 {
                painter.circle_filled(
                    pos2(
                        rect.right() - 16.0 + column as f32 * 4.0,
                        rect.center().y - 4.0 + row as f32 * 4.0,
                    ),
                    1.1,
                    MUTED,
                );
            }
        }
    }
    response.dnd_set_drag_payload(item);
    if response.dragged() {
        drag_preview(ui, item);
    }
    response.clicked().then_some(item)
}

/// A tag under the pointer while a tile is dragged.
fn drag_preview(ui: &Ui, item: LibraryItem) {
    let Some(pointer) = ui.ctx().pointer_latest_pos() else {
        return;
    };
    let painter = ui
        .ctx()
        .layer_painter(LayerId::new(Order::Tooltip, Id::new("library-drag")));
    let rect = Rect::from_min_size(pointer + vec2(14.0, 14.0), vec2(124.0, 30.0));
    painter.rect(
        rect,
        6,
        SURFACE,
        Stroke::new(1.0_f32, ACCENT),
        StrokeKind::Inside,
    );
    paint_icon(
        &painter,
        Rect::from_center_size(pos2(rect.left() + 17.0, rect.center().y), vec2(15.0, 15.0)),
        item_icon(item),
        MUTED,
    );
    painter.text(
        pos2(rect.left() + 32.0, rect.center().y),
        Align2::LEFT_CENTER,
        item.label(),
        FontId::proportional(13.0),
        TEXT,
    );
}

fn layers(ui: &mut Ui, editor: &mut Editor, layout: &Layout) {
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label(caps("Layers"));
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            visibility(ui, "Shapes", &mut editor.hide_shapes);
            ui.label(caps("·"));
            visibility(ui, "Text", &mut editor.hide_texts);
        });
    });
    let (texts, shapes) = layer_rows(layout);
    if texts.is_empty() && shapes.is_empty() {
        ui.label(
            RichText::new("Drag an element from above onto the canvas.")
                .size(12.0)
                .color(MUTED),
        );
        return;
    }
    ScrollArea::vertical()
        .id_salt("system-info-layers")
        .auto_shrink([false, false])
        .max_height(ui.available_height())
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for row in &texts {
                layer_row(ui, row, GREEN, editor.hide_texts, &mut editor.selection);
            }
            if !texts.is_empty() && !shapes.is_empty() {
                ui.add_space(3.0);
                let (line, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
                ui.painter().rect_filled(line, 0, BORDER);
                ui.add_space(3.0);
            }
            for row in &shapes {
                layer_row(ui, row, AMBER, editor.hide_shapes, &mut editor.selection);
            }
        });
}

/// "Text" or "Shapes" in the layers heading. Clicking hides that layer on
/// the canvas.
fn visibility(ui: &mut Ui, label: &str, hidden: &mut bool) {
    let mut text = caps(label).strong();
    if *hidden {
        text = text.strikethrough().color(MUTED.gamma_multiply(0.6));
    }
    let hint = if *hidden {
        "Show on the canvas"
    } else {
        "Hide on the canvas"
    };
    if ui
        .add(egui::Label::new(text).sense(Sense::click()))
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(hint)
        .clicked()
    {
        *hidden = !*hidden;
    }
}

fn layer_row(
    ui: &mut Ui,
    row: &LayerRow,
    color: Color32,
    hidden: bool,
    selection: &mut Option<ElementRef>,
) {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 25.0), Sense::click());
    let selected = *selection == Some(row.element);
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            true,
            selected,
            &row.label,
        )
    });
    let painter = ui.painter();
    if selected || response.hovered() {
        painter.rect_filled(rect, 5, if selected { SELECTED } else { HOVER });
    }
    let fade = if hidden { 0.4 } else { 1.0 };
    painter.rect_filled(
        Rect::from_center_size(pos2(rect.left() + 11.0, rect.center().y), vec2(8.0, 8.0)),
        2,
        color.gamma_multiply(fade),
    );
    let text_area = Rect::from_min_max(pos2(rect.left() + 22.0, rect.top()), rect.max);
    ui.painter_at(text_area).text(
        pos2(text_area.left(), rect.center().y),
        Align2::LEFT_CENTER,
        &row.label,
        FontId::proportional(12.5),
        if selected { TEXT } else { MUTED }.gamma_multiply(fade),
    );
    if response.clicked() {
        *selection = Some(row.element);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::model::tests::shape;
    use crate::overlay::model::{Fill, ShapeKind};

    #[test]
    fn banner_follows_the_baked_shapes() {
        let empty = Layout::default();
        assert_eq!(banner_state(&empty, None), Banner::Hidden);
        let mut layout = Layout::default();
        layout.shapes.push(shape(1, ShapeKind::Ellipse, Fill::None));
        assert_eq!(banner_state(&layout, None), Banner::ShapesChanged);
        let baked = layout.shapes_hash();
        assert_eq!(banner_state(&layout, Some(baked)), Banner::Hidden);
        assert_eq!(banner_state(&empty, Some(baked)), Banner::ShapesChanged);
    }
}
