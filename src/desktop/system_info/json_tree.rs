//! The fields of a JSON response as a tree. Clicking a value gives the
//! placeholder that reads it.

use eframe::egui::{self, Align2, FontId, Id, Sense, Shape, Stroke, Ui, pos2, vec2};
use serde_json::Value;

use crate::desktop::app::view::{HOVER, MUTED, TEXT};
use crate::overlay::web_template::{Segment, placeholder};

const ROW_HEIGHT: f32 = 22.0;
const INDENT: f32 = 14.0;
/// Array items shown before "… n more".
const MAX_ITEMS: usize = 50;
/// Longest value text in a row, in characters.
const MAX_VALUE_CHARS: usize = 40;

/// Shows `body` as a tree whose root is open. Returns the placeholder of a
/// clicked value.
pub fn show(ui: &mut Ui, id_salt: &str, body: &Value) -> Option<String> {
    let id = ui.make_persistent_id(id_salt);
    let mut clicked = None;
    let mut path = Vec::new();
    match body {
        Value::Object(_) | Value::Array(_) => children(ui, id, body, &mut path, 0, &mut clicked),
        leaf => {
            if value_row(ui, "value", leaf, 0) {
                clicked = Some(placeholder(&path));
            }
        }
    }
    clicked
}

/// The rows under an open object or array.
fn children(
    ui: &mut Ui,
    id: Id,
    value: &Value,
    path: &mut Vec<Segment>,
    depth: usize,
    clicked: &mut Option<String>,
) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                path.push(Segment::Key(key.clone()));
                node(ui, id, key, child, path, depth, clicked);
                path.pop();
            }
        }
        Value::Array(items) => {
            for (index, child) in items.iter().take(MAX_ITEMS).enumerate() {
                path.push(Segment::Index(index));
                node(ui, id, &index.to_string(), child, path, depth, clicked);
                path.pop();
            }
            if items.len() > MAX_ITEMS {
                let (rect, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::hover());
                ui.painter_at(rect).text(
                    pos2(rect.left() + indent(depth) + 14.0, rect.center().y),
                    Align2::LEFT_CENTER,
                    format!("… {} more", items.len() - MAX_ITEMS),
                    FontId::proportional(12.0),
                    MUTED,
                );
            }
        }
        _ => {}
    }
}

fn node(
    ui: &mut Ui,
    id: Id,
    key: &str,
    value: &Value,
    path: &mut Vec<Segment>,
    depth: usize,
    clicked: &mut Option<String>,
) {
    let summary = match value {
        Value::Object(map) => format!("{{{}}}", map.len()),
        Value::Array(items) => format!("[{}]", items.len()),
        leaf => {
            if value_row(ui, key, leaf, depth) {
                *clicked = Some(placeholder(path));
            }
            return;
        }
    };
    let open_id = id.with(placeholder(path));
    let mut open = ui
        .data(|data| data.get_temp::<bool>(open_id))
        .unwrap_or(false);
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::click());
    if response.clicked() {
        open = !open;
        ui.data_mut(|data| data.insert_temp(open_id, open));
    }
    let painter = ui.painter_at(rect);
    if response.hovered() {
        painter.rect_filled(rect, 4, HOVER);
    }
    let left = rect.left() + indent(depth);
    chevron(&painter, pos2(left + 5.0, rect.center().y), open);
    let key_end = painter
        .text(
            pos2(left + 14.0, rect.center().y),
            Align2::LEFT_CENTER,
            key,
            FontId::proportional(12.5),
            TEXT,
        )
        .right();
    painter.text(
        pos2(key_end + 8.0, rect.center().y),
        Align2::LEFT_CENTER,
        summary,
        FontId::monospace(11.5),
        MUTED,
    );
    if open {
        children(ui, id, value, path, depth + 1, clicked);
    }
}

/// A clickable row with a key and its value. Returns whether it was clicked.
fn value_row(ui: &mut Ui, key: &str, value: &Value, depth: usize) -> bool {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::click());
    let response = response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("Add to the template");
    let painter = ui.painter_at(rect);
    if response.hovered() {
        painter.rect_filled(rect, 4, HOVER);
    }
    let left = rect.left() + indent(depth) + 14.0;
    let key_end = painter
        .text(
            pos2(left, rect.center().y),
            Align2::LEFT_CENTER,
            key,
            FontId::proportional(12.5),
            TEXT,
        )
        .right();
    painter.text(
        pos2(key_end + 8.0, rect.center().y),
        Align2::LEFT_CENTER,
        shown(value),
        FontId::monospace(11.5),
        MUTED,
    );
    response.clicked()
}

fn indent(depth: usize) -> f32 {
    depth as f32 * INDENT
}

/// A value as one short line.
fn shown(value: &Value) -> String {
    let text = match value {
        Value::String(text) => format!("\"{}\"", text.replace(['\n', '\r'], " ")),
        other => other.to_string(),
    };
    if text.chars().count() > MAX_VALUE_CHARS {
        let mut short: String = text.chars().take(MAX_VALUE_CHARS - 1).collect();
        short.push('…');
        short
    } else {
        text
    }
}

fn chevron(painter: &egui::Painter, center: egui::Pos2, open: bool) {
    let points = if open {
        vec![
            center + vec2(-3.5, -1.5),
            center + vec2(0.0, 2.0),
            center + vec2(3.5, -1.5),
        ]
    } else {
        vec![
            center + vec2(-1.5, -3.5),
            center + vec2(2.0, 0.0),
            center + vec2(-1.5, 3.5),
        ]
    };
    painter.add(Shape::line(points, Stroke::new(1.5_f32, MUTED)));
}
