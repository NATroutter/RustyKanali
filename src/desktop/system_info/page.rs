//! The System info page: header, element library, layers and canvas area.

use eframe::egui::{
    self, Align, Align2, Color32, CursorIcon, FontId, Frame, Id, Key, KeyboardShortcut, LayerId,
    Modifiers, Order, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, TextureHandle, Ui,
    pos2, vec2,
};

use super::canvas;
use super::editor::Editor;
use super::geometry::ElementRef;
use super::history::History;
use super::library::{LayerRow, LibraryItem, layer_rows};
use super::panel;
use crate::desktop::app::view::{
    ACCENT, AMBER, BORDER, GREEN, HOVER, INSET, MUTED, SELECTED, SURFACE, TEXT, editor_modal,
    primary, status_dot, toggle_switch,
};
use crate::overlay::model::{INTERVALS, Layout, SystemInfo, format_key};
use crate::overlay::text::Values;
use crate::playback::media::Format;
use crate::sensors::Sensor;

const LEFT_PANEL: f32 = 240.0;
const RIGHT_PANEL: f32 = 300.0;
const TILE_GAP: f32 = 8.0;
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
    /// The active media thumbnail.
    pub background: Option<&'a TextureHandle>,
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
    let mut outcome = Outcome::default();
    let display = format.dimensions();
    let key = format_key(format);
    let action = header(ui, info, &editor.history, display_name, live);
    outcome.changed |= action.settings;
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
    ui.add_space(12.0);
    if let Some(error) = sensors_error {
        notice(ui, ACCENT, |ui| {
            ui.label(RichText::new("Sensors unavailable").strong());
            ui.label(error);
        });
    }
    if info.enabled && (banner == Banner::ShapesChanged || !matches!(apply, ApplyState::Idle)) {
        shapes_banner(ui, &apply, playing, editor, layout, key, &mut outcome);
    }
    let mut properties = panel::PanelResponse::default();
    ui.add_space(4.0);
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_width(LEFT_PANEL);
            library_panel(ui, editor, layout, display, &mut outcome);
            ui.add_space(12.0);
            layers_panel(ui, editor, layout);
        });
        let spacing = ui.spacing().item_spacing.x;
        let canvas_width = (ui.available_width() - RIGHT_PANEL - spacing).max(200.0);
        ui.allocate_ui_with_layout(
            vec2(canvas_width, 0.0),
            egui::Layout::top_down(Align::Min),
            |ui| {
                ui.set_width(canvas_width);
                canvas_bar(ui, editor, display_name, display);
                let background = background.filter(|_| editor.show_media);
                let canvas = canvas::show(ui, editor, layout, display, background, values);
                outcome.changed |= canvas.text_changed || canvas.shapes_changed;
                editor.cursor = canvas.cursor;
                if let Some((item, at)) = canvas.drop {
                    add(item, editor, layout, Some(at), display, &mut outcome);
                }
            },
        );
        ui.vertical(|ui| {
            ui.set_width(RIGHT_PANEL);
            panel(ui, |ui| {
                properties = panel::show(
                    ui,
                    editor,
                    layout,
                    panel::PanelContext {
                        display_name,
                        format,
                        sensors,
                        sensors_error,
                        sensor_source: &mut info.sensor_source,
                    },
                );
            });
        });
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
    status_bar(ui, &text_status, banner, layout, sensors, sensors_error);
    outcome
}

/// A tinted box above the editor.
fn notice(ui: &mut Ui, color: Color32, content: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(color.gamma_multiply(0.12))
        .stroke(Stroke::new(1.0_f32, color.gamma_multiply(0.6)))
        .corner_radius(10)
        .inner_margin(egui::Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            content(ui);
        });
    ui.add_space(10.0);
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
        ApplyState::Working(message, fraction) => notice(ui, AMBER, |ui| {
            ui.label(RichText::new(message).strong());
            ui.add(
                egui::ProgressBar::new(fraction.unwrap_or(0.0))
                    .animate(fraction.is_none())
                    .desired_height(6.0),
            );
        }),
        ApplyState::Applied => notice(ui, GREEN, |ui| {
            ui.label(
                RichText::new("Shapes applied to the display.")
                    .strong()
                    .color(GREEN),
            );
        }),
        ApplyState::Idle => notice(ui, AMBER, |ui| {
            ui.label("Shapes changed. They show on the display after you apply them to the media.");
            if !playing {
                ui.label(
                    RichText::new(
                        "Nothing from RustyKanali is playing. Shapes are applied on a black background.",
                    )
                    .size(12.0)
                    .color(MUTED),
                );
            }
            ui.horizontal(|ui| {
                if ui.add(primary("Apply to media")).clicked() {
                    outcome.apply_shapes = true;
                }
                let baked = editor.baked_shapes.get(key).cloned();
                if ui
                    .add_enabled(baked.is_some(), egui::Button::new("Discard"))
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
    ui.add_space(10.0);
    ui.horizontal_wrapped(|ui| {
        let item = |ui: &mut Ui, text: &str, warning: bool| {
            ui.label(
                RichText::new(text)
                    .size(12.0)
                    .color(if warning { AMBER } else { MUTED }),
            );
        };
        let dot = |ui: &mut Ui| {
            ui.label(RichText::new("·").size(12.0).color(MUTED));
        };
        match text_status {
            Ok(text) => item(ui, text, false),
            Err(reason) => item(ui, reason, true),
        }
        dot(ui);
        match banner {
            Banner::Hidden if layout.shapes.is_empty() => item(ui, "No shapes", false),
            Banner::Hidden => item(ui, "Shapes baked", false),
            Banner::ShapesChanged => item(ui, "Shapes not applied", true),
        }
        dot(ui);
        if sensors_error.is_some() {
            item(ui, "Sensors unavailable", true);
        } else if sensors.is_empty() {
            item(ui, "Sensors not read yet", false);
        } else {
            item(ui, &format!("{} sensors found", sensors.len()), false);
        }
        if cfg!(windows)
            && !sensors.is_empty()
            && !sensors.iter().any(|sensor| sensor.id == "cpu.temperature")
        {
            dot(ui);
            ui.hyperlink_to(
                RichText::new("CPU temperature needs PawnIO. Install it from pawnio.eu.")
                    .size(12.0),
                "https://pawnio.eu",
            );
        }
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

/// Grid, snap and the pointer position above the canvas.
fn canvas_bar(ui: &mut Ui, editor: &mut Editor, display_name: &str, display: (u32, u32)) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("Grid").color(MUTED));
        egui::ComboBox::from_id_salt("system-info-grid")
            .width(70.0)
            .selected_text(format!("{} px", editor.grid))
            .show_ui(ui, |ui| {
                for grid in GRIDS {
                    ui.selectable_value(&mut editor.grid, grid, format!("{grid} px"));
                }
            });
        ui.checkbox(&mut editor.snap, "Snap")
            .on_hover_text("Hold Alt while dragging to move freely");
        ui.checkbox(&mut editor.show_grid, "Show grid");
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            ui.label(
                RichText::new(format!("{display_name} · {} × {}", display.0, display.1))
                    .color(MUTED),
            );
            let position = editor
                .cursor
                .map_or_else(|| "–".to_owned(), |(x, y)| format!("x {x} · y {y}"));
            ui.label(RichText::new(position).monospace().color(MUTED));
        });
    });
}

fn header(
    ui: &mut Ui,
    info: &mut SystemInfo,
    history: &History,
    display_name: &str,
    live: bool,
) -> HeaderAction {
    let mut action = HeaderAction::default();
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(RichText::new("System info").size(32.0).strong());
            ui.label(RichText::new(format!("Live readings on {display_name}")).color(MUTED));
        });
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            action.redo = ui
                .add_enabled(history.can_redo(), egui::Button::new("Redo"))
                .on_hover_text("Ctrl+Y")
                .clicked();
            action.undo = ui
                .add_enabled(history.can_undo(), egui::Button::new("Undo"))
                .on_hover_text("Ctrl+Z")
                .clicked();
            ui.add_space(8.0);
            if live {
                status_dot(ui, GREEN, "Live");
            } else {
                status_dot(ui, AMBER, "No sensor data");
            }
            ui.add_space(8.0);
            let mut interval = info.interval_seconds;
            egui::ComboBox::from_id_salt("system-info-interval")
                .width(64.0)
                .selected_text(format!("{interval} s"))
                .show_ui(ui, |ui| {
                    for seconds in INTERVALS {
                        ui.selectable_value(&mut interval, seconds, format!("{seconds} s"));
                    }
                });
            ui.label("Update every");
            if interval != info.interval_seconds {
                info.interval_seconds = interval;
                action.settings = true;
            }
            ui.add_space(8.0);
            if toggle_switch(ui, "Show on display", info.enabled, true) {
                info.enabled = !info.enabled;
                action.settings = true;
            }
            ui.label("Show on display");
        });
    });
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

fn panel(ui: &mut Ui, content: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(14)
        .inner_margin(egui::Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            content(ui);
        });
}

fn group_heading(ui: &mut Ui, title: &str, tag: &str, color: Color32) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).size(13.0).strong());
        ui.label(RichText::new(tag).size(11.0).color(color));
    });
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

fn library_panel(
    ui: &mut Ui,
    editor: &mut Editor,
    layout: &mut Layout,
    display: (u32, u32),
    outcome: &mut Outcome,
) {
    panel(ui, |ui| {
        group_heading(ui, "Live text", "instant", GREEN);
        tiles(ui, &LibraryItem::TEXTS, editor, layout, display, outcome);
        ui.add_space(6.0);
        group_heading(ui, "Shapes", "baked", AMBER);
        tiles(ui, &LibraryItem::SHAPES, editor, layout, display, outcome);
    });
}

fn tiles(
    ui: &mut Ui,
    items: &[LibraryItem],
    editor: &mut Editor,
    layout: &mut Layout,
    display: (u32, u32),
    outcome: &mut Outcome,
) {
    let width = ((ui.available_width() - TILE_GAP * 2.0) / 3.0).floor();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = TILE_GAP;
        for &item in items {
            let (rect, response) =
                ui.allocate_exact_size(vec2(width, 68.0), Sense::click_and_drag());
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, true, item.label())
            });
            let response = response
                .on_hover_cursor(CursorIcon::Grab)
                .on_hover_text("Click to add in the center, or drag onto the display");
            paint_tile(ui, rect, item, response.hovered() || response.dragged());
            response.dnd_set_drag_payload(item);
            if response.dragged() {
                drag_preview(ui, item);
            }
            if response.clicked() {
                add(item, editor, layout, None, display, outcome);
            }
        }
    });
}

fn paint_tile(ui: &Ui, rect: Rect, item: LibraryItem, active: bool) {
    let p = ui.painter();
    p.rect(
        rect,
        10,
        if active { HOVER } else { INSET },
        Stroke::new(1.0_f32, BORDER),
        StrokeKind::Inside,
    );
    let icon = pos2(rect.center().x, rect.top() + 26.0);
    let stroke = Stroke::new(1.5_f32, TEXT);
    match item {
        LibraryItem::Sensor => {
            p.text(
                icon,
                Align2::CENTER_CENTER,
                "42°",
                FontId::proportional(17.0),
                TEXT,
            );
        }
        LibraryItem::Text => {
            p.text(
                icon,
                Align2::CENTER_CENTER,
                "Aa",
                FontId::proportional(17.0),
                TEXT,
            );
        }
        LibraryItem::Clock => {
            p.text(
                icon,
                Align2::CENTER_CENTER,
                "12:00",
                FontId::proportional(14.0),
                TEXT,
            );
        }
        LibraryItem::Rectangle => {
            p.rect_stroke(
                Rect::from_center_size(icon, vec2(26.0, 18.0)),
                4,
                stroke,
                StrokeKind::Inside,
            );
        }
        LibraryItem::Ellipse => {
            p.circle_stroke(icon, 10.0, stroke);
        }
        LibraryItem::Line => {
            p.line_segment(
                [icon - vec2(13.0, 0.0), icon + vec2(13.0, 0.0)],
                Stroke::new(2.0_f32, TEXT),
            );
        }
    }
    p.text(
        pos2(rect.center().x, rect.bottom() - 14.0),
        Align2::CENTER_CENTER,
        item.label(),
        FontId::proportional(12.0),
        MUTED,
    );
}

/// A tag under the pointer while a tile is dragged.
fn drag_preview(ui: &Ui, item: LibraryItem) {
    let Some(pointer) = ui.ctx().pointer_latest_pos() else {
        return;
    };
    let painter = ui
        .ctx()
        .layer_painter(LayerId::new(Order::Tooltip, Id::new("library-drag")));
    let rect = Rect::from_min_size(pointer + vec2(14.0, 14.0), vec2(112.0, 30.0));
    painter.rect(
        rect,
        8,
        SURFACE,
        Stroke::new(1.0_f32, ACCENT),
        StrokeKind::Inside,
    );
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        item.label(),
        FontId::proportional(13.0),
        TEXT,
    );
}

fn layers_panel(ui: &mut Ui, editor: &mut Editor, layout: &Layout) {
    panel(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Layers").size(13.0).strong());
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                visibility_chip(ui, "Shapes", &mut editor.hide_shapes);
                visibility_chip(ui, "Text", &mut editor.hide_texts);
            });
        });
        let (texts, shapes) = layer_rows(layout);
        if texts.is_empty() && shapes.is_empty() {
            ui.label(
                RichText::new("Add an element from the library above.")
                    .size(13.0)
                    .color(MUTED),
            );
            return;
        }
        ScrollArea::vertical()
            .id_salt("system-info-layers")
            .max_height(360.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                for row in &texts {
                    layer_row(ui, row, GREEN, editor.hide_texts, &mut editor.selection);
                }
                if !texts.is_empty() && !shapes.is_empty() {
                    ui.separator();
                }
                for row in &shapes {
                    layer_row(ui, row, AMBER, editor.hide_shapes, &mut editor.selection);
                }
            });
    });
}

fn visibility_chip(ui: &mut Ui, label: &str, hidden: &mut bool) {
    let hint = if *hidden {
        "Show on the canvas"
    } else {
        "Hide on the canvas"
    };
    if ui
        .add(egui::Button::selectable(!*hidden, label))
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
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
    let selected = *selection == Some(row.element);
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            true,
            selected,
            &row.label,
        )
    });
    let p = ui.painter();
    if selected || response.hovered() {
        p.rect_filled(rect, 6, if selected { SELECTED } else { HOVER });
    }
    let fade = if hidden { 0.4 } else { 1.0 };
    p.circle_filled(
        pos2(rect.left() + 12.0, rect.center().y),
        4.0,
        color.gamma_multiply(fade),
    );
    let text_area = Rect::from_min_max(pos2(rect.left() + 24.0, rect.top()), rect.max);
    ui.painter_at(text_area).text(
        pos2(text_area.left(), rect.center().y),
        Align2::LEFT_CENTER,
        &row.label,
        FontId::proportional(13.0),
        TEXT.gamma_multiply(fade),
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
