//! The editor canvas: draws the layout and moves, resizes and selects
//! elements.

use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::NaiveDateTime;

use eframe::egui::{
    self, Color32, CursorIcon, FontFamily, FontId, Galley, Key, Mesh, Modifiers, Painter, Pos2,
    Rect, Sense, Shape, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, pos2, vec2,
};

use super::editor::Editor;
use super::geometry::{
    ElementRef, Handle, canvas_to_display, cycle, display_to_canvas, hit_stack, move_rect, nudge,
    resize_rect,
};
use super::library::LibraryItem;
use crate::desktop::app::view::{ACCENT, BORDER, CANVAS};
use crate::overlay::firmware::{Slot, UNIT_GAP, group_id, label_id, slots};
use crate::overlay::model::{
    Align, Direction, Layout, Rect as ElementRect, Rgb, TextBackground, TextElement, TextKind,
};
use crate::overlay::shapes::{render_scaled, to_rgba_unpremultiplied};
use crate::overlay::text::{Values, label_texts};

/// Corner radius of the canvas frame.
const CORNER: u8 = 6;
/// Pointer distance in canvas points that grabs a resize handle.
const HANDLE_REACH: f32 = 8.0;
const HANDLE_SIZE: f32 = 9.0;
/// Clicks closer than this, in canvas points, hit the same spot.
const SAME_SPOT: f32 = 3.0;
/// Nudges closer together than this make one undo step.
const NUDGE_BURST: Duration = Duration::from_millis(800);
/// Grid dots closer than this, in canvas points, are left out.
const MIN_DOT_SPACING: f32 = 6.0;
/// Every this many grid steps a line is drawn.
const MAJOR_STEP: u32 = 4;

/// The media picture behind the layout.
#[derive(Clone, Copy)]
pub enum Background<'a> {
    None,
    Full(&'a TextureHandle),
    /// Side A on the left half and side B on the right half.
    Split(Option<&'a TextureHandle>, Option<&'a TextureHandle>),
}

impl Background<'_> {
    fn is_some(self) -> bool {
        match self {
            Self::None => false,
            Self::Full(_) => true,
            Self::Split(left, right) => left.is_some() || right.is_some(),
        }
    }
}

/// Canvas state kept between frames.
#[derive(Default)]
pub struct CanvasState {
    drag: Option<Drag>,
    last_click: Option<Pos2>,
    last_nudge: Option<Instant>,
    shapes: Option<ShapesTexture>,
    /// The clock time the preview shows, and when it was taken.
    clock: Option<(Instant, NaiveDateTime)>,
}

struct Drag {
    element: ElementRef,
    /// None for a move.
    handle: Option<Handle>,
    origin: Pos2,
    start: ElementRect,
    before: Layout,
}

struct ShapesTexture {
    /// Shapes hash and pixel size of the texture.
    key: (u64, [usize; 2]),
    texture: TextureHandle,
}

/// What the canvas did in one frame.
#[derive(Default)]
pub struct CanvasResponse {
    pub text_changed: bool,
    pub shapes_changed: bool,
    /// The pointer position in display pixels.
    pub cursor: Option<(i32, i32)>,
    /// A library tile dropped on the canvas, with the drop point.
    pub drop: Option<(LibraryItem, (i32, i32))>,
}

impl CanvasResponse {
    fn add(&mut self, (text, shapes): (bool, bool)) {
        self.text_changed |= text;
        self.shapes_changed |= shapes;
    }
}

pub fn show(
    ui: &mut Ui,
    editor: &mut Editor,
    layout: &mut Layout,
    display: (u32, u32),
    background: Background<'_>,
    values: Values<'_>,
    interval: Duration,
) -> CanvasResponse {
    let mut result = CanvasResponse::default();
    let width = ui.available_width();
    let height = width * display.1 as f32 / display.0 as f32;
    let (canvas, response) = ui.allocate_exact_size(vec2(width, height), Sense::click_and_drag());
    let alt = ui.input(|input| input.modifiers.alt);
    let grid = (editor.snap && !alt).then_some(editor.grid);

    // Pointer.
    if response.drag_started()
        && let Some(origin) = ui.input(|input| input.pointer.press_origin())
    {
        start_drag(editor, layout, canvas, display, origin);
    }
    if response.dragged()
        && let Some(pointer) = response.interact_pointer_pos()
        && let Some(drag) = &editor.canvas.drag
    {
        let offset = pointer - drag.origin;
        let total = (
            (offset.x * display.0 as f32 / canvas.width()).round() as i32,
            (offset.y * display.1 as f32 / canvas.height()).round() as i32,
        );
        match drag.handle {
            None => {
                if let Some(current) = rect_of(layout, drag.element) {
                    let delta = (
                        drag.start.x + total.0 - current.x,
                        drag.start.y + total.1 - current.y,
                    );
                    result.add(apply_drag(layout, drag.element, delta, grid, display));
                }
            }
            Some(handle) => {
                let rect = resize_rect(drag.start, handle, total, grid, display);
                result.add(set_rect(layout, drag.element, rect));
            }
        }
    }
    if response.drag_stopped()
        && let Some(drag) = editor.canvas.drag.take()
        && *layout != drag.before
    {
        editor.history.record(&drag.before);
    }
    if response.clicked()
        && let Some(pointer) = response.interact_pointer_pos()
    {
        let stack = visible_stack(editor, layout, canvas_to_display(pointer, canvas, display));
        let same_spot = editor
            .canvas
            .last_click
            .is_some_and(|last| last.distance(pointer) <= SAME_SPOT);
        editor.selection = if same_spot {
            cycle(&stack, editor.selection)
        } else {
            stack.first().copied()
        };
        editor.canvas.last_click = Some(pointer);
    }
    nudge_keys(ui, editor, layout, display, &mut result);

    // Drawing.
    let painter = ui.painter_at(canvas);
    painter.rect_filled(canvas, CORNER, CANVAS);
    let whole = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
    match background {
        Background::None => {}
        Background::Full(texture) => {
            painter.image(texture.id(), canvas, whole, Color32::WHITE);
        }
        Background::Split(left, right) => {
            let middle = canvas.center().x;
            let halves = [
                (
                    left,
                    Rect::from_min_max(canvas.min, pos2(middle, canvas.bottom())),
                ),
                (
                    right,
                    Rect::from_min_max(pos2(middle, canvas.top()), canvas.max),
                ),
            ];
            for (texture, half) in halves {
                if let Some(texture) = texture {
                    painter.image(texture.id(), half, whole, Color32::WHITE);
                }
            }
        }
    }
    if !editor.hide_shapes && !layout.shapes.is_empty() {
        let texture = shapes_texture(ui, &mut editor.canvas, layout, canvas, display);
        painter.image(
            texture.id(),
            canvas,
            Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    }
    if editor.show_grid {
        paint_grid(&painter, canvas, display, editor.grid);
    }
    if !editor.hide_texts {
        let (now, until_next) = preview_clock(
            &mut editor.canvas.clock,
            Instant::now(),
            chrono::Local::now().naive_local(),
            interval,
        );
        paint_texts(&painter, layout, canvas, display, values, now);
        if layout
            .texts
            .iter()
            .any(|text| matches!(text.kind, TextKind::Clock { .. }))
        {
            ui.ctx().request_repaint_after(until_next);
        }
    }
    let hovered = response
        .hover_pos()
        .map(|pointer| canvas_to_display(pointer, canvas, display));
    if editor.canvas.drag.is_none()
        && let Some(point) = hovered
        && let Some(top) = visible_stack(editor, layout, point).first()
        && Some(*top) != editor.selection
        && let Some(rect) = rect_of(layout, *top)
    {
        painter.rect_stroke(
            to_canvas(rect, canvas, display),
            0,
            Stroke::new(1.0_f32, Color32::from_white_alpha(120)),
            StrokeKind::Outside,
        );
    }
    if let Some(selected) = editor.selection
        && let Some(rect) = rect_of(layout, selected)
    {
        let rect = to_canvas(rect, canvas, display);
        painter.rect_stroke(rect, 0, Stroke::new(1.5_f32, ACCENT), StrokeKind::Outside);
        for handle in [Handle::East, Handle::South, Handle::SouthEast] {
            let handle =
                Rect::from_center_size(handle_point(rect, handle), vec2(HANDLE_SIZE, HANDLE_SIZE));
            painter.rect(
                handle,
                2,
                Color32::WHITE,
                Stroke::new(1.0_f32, ACCENT),
                StrokeKind::Inside,
            );
        }
    }
    if background.is_some() {
        painter.text(
            canvas.left_bottom() + vec2(8.0, -6.0),
            egui::Align2::LEFT_BOTTOM,
            "Background: frame from current media",
            FontId::proportional(11.0),
            Color32::from_white_alpha(140),
        );
    }
    let dropping = response.dnd_hover_payload::<LibraryItem>().is_some();
    painter.rect_stroke(
        canvas,
        CORNER,
        if dropping {
            Stroke::new(2.0_f32, ACCENT)
        } else {
            Stroke::new(1.0_f32, BORDER)
        },
        StrokeKind::Inside,
    );

    // Cursor.
    if let Some(pointer) = response.hover_pos() {
        let icon = if editor.canvas.drag.is_some() {
            match editor.canvas.drag.as_ref().and_then(|drag| drag.handle) {
                Some(handle) => handle_cursor(handle),
                None => CursorIcon::Grabbing,
            }
        } else if let Some(handle) = selected_handle(editor, layout, canvas, display, pointer) {
            handle_cursor(handle)
        } else if hovered.is_some_and(|point| !visible_stack(editor, layout, point).is_empty()) {
            CursorIcon::Grab
        } else {
            CursorIcon::Default
        };
        ui.ctx().set_cursor_icon(icon);
    }

    result.cursor = hovered.map(|(x, y)| {
        (
            x.clamp(0, i32::try_from(display.0).unwrap_or(i32::MAX)),
            y.clamp(0, i32::try_from(display.1).unwrap_or(i32::MAX)),
        )
    });
    if let Some(item) = response.dnd_release_payload::<LibraryItem>()
        && let Some(pointer) = ui.ctx().pointer_interact_pos()
    {
        result.drop = Some((*item, canvas_to_display(pointer, canvas, display)));
    }
    result
}

/// Picks what a drag moves or resizes: a handle of the selection, the
/// selection under the pointer, or the top element under the pointer.
fn start_drag(
    editor: &mut Editor,
    layout: &Layout,
    canvas: Rect,
    display: (u32, u32),
    origin: Pos2,
) {
    let point = canvas_to_display(origin, canvas, display);
    let handle = selected_handle(editor, layout, canvas, display, origin);
    let stack = visible_stack(editor, layout, point);
    let keep_selection = handle.is_some()
        || editor
            .selection
            .is_some_and(|selected| stack.contains(&selected));
    let element = if keep_selection {
        editor.selection
    } else {
        stack.first().copied()
    };
    let Some(element) = element else {
        return;
    };
    let Some(start) = rect_of(layout, element) else {
        return;
    };
    editor.flush_edit(layout);
    editor.selection = Some(element);
    editor.canvas.last_nudge = None;
    editor.canvas.drag = Some(Drag {
        element,
        handle,
        origin,
        start,
        before: layout.clone(),
    });
}

/// Arrows nudge the selection one grid step, with Shift one pixel.
fn nudge_keys(
    ui: &Ui,
    editor: &mut Editor,
    layout: &mut Layout,
    display: (u32, u32),
    result: &mut CanvasResponse,
) {
    let Some(selected) = editor.selection else {
        return;
    };
    if ui.ctx().wants_keyboard_input() {
        return;
    }
    for key in [
        Key::ArrowLeft,
        Key::ArrowRight,
        Key::ArrowUp,
        Key::ArrowDown,
    ] {
        // Shift first, because a plain arrow pattern also matches Shift.
        let fine = if ui.input_mut(|input| input.consume_key(Modifiers::SHIFT, key)) {
            true
        } else if ui.input_mut(|input| input.consume_key(Modifiers::NONE, key)) {
            false
        } else {
            continue;
        };
        let Some(rect) = rect_of(layout, selected) else {
            return;
        };
        let moved = nudge(rect, key, fine, editor.grid, display);
        if moved == rect {
            continue;
        }
        let now = Instant::now();
        let burst = editor
            .canvas
            .last_nudge
            .is_some_and(|last| now.saturating_duration_since(last) < NUDGE_BURST);
        if !burst {
            editor.record(layout);
        }
        editor.canvas.last_nudge = Some(now);
        result.add(set_rect(layout, selected, moved));
    }
}

/// The visible elements under `point`, top first.
fn visible_stack(editor: &Editor, layout: &Layout, point: (i32, i32)) -> Vec<ElementRef> {
    hit_stack(layout, point)
        .into_iter()
        .filter(|element| match element {
            ElementRef::Text(_) => !editor.hide_texts,
            ElementRef::Shape(_) => !editor.hide_shapes,
        })
        .collect()
}

fn selected_handle(
    editor: &Editor,
    layout: &Layout,
    canvas: Rect,
    display: (u32, u32),
    pointer: Pos2,
) -> Option<Handle> {
    let rect = to_canvas(rect_of(layout, editor.selection?)?, canvas, display);
    [Handle::SouthEast, Handle::East, Handle::South]
        .into_iter()
        .find(|handle| handle_point(rect, *handle).distance(pointer) <= HANDLE_REACH)
}

fn handle_point(rect: Rect, handle: Handle) -> Pos2 {
    match handle {
        Handle::East => pos2(rect.right(), rect.center().y),
        Handle::South => pos2(rect.center().x, rect.bottom()),
        Handle::SouthEast => rect.right_bottom(),
    }
}

fn handle_cursor(handle: Handle) -> CursorIcon {
    match handle {
        Handle::East => CursorIcon::ResizeHorizontal,
        Handle::South => CursorIcon::ResizeVertical,
        Handle::SouthEast => CursorIcon::ResizeNwSe,
    }
}

fn rect_of(layout: &Layout, element: ElementRef) -> Option<ElementRect> {
    match element {
        ElementRef::Text(id) => layout
            .texts
            .iter()
            .find(|text| text.id == id)
            .map(|text| text.rect),
        ElementRef::Shape(id) => layout
            .shapes
            .iter()
            .find(|shape| shape.id == id)
            .map(|shape| shape.rect),
    }
}

/// Gives the element `rect`. Returns whether a text and whether a shape
/// changed.
fn set_rect(layout: &mut Layout, element: ElementRef, rect: ElementRect) -> (bool, bool) {
    match element {
        ElementRef::Text(id) => match layout.texts.iter_mut().find(|text| text.id == id) {
            Some(text) if text.rect != rect => {
                text.rect = rect;
                (true, false)
            }
            _ => (false, false),
        },
        ElementRef::Shape(id) => match layout.shapes.iter_mut().find(|shape| shape.id == id) {
            Some(shape) if shape.rect != rect => {
                shape.rect = rect;
                (false, true)
            }
            _ => (false, false),
        },
    }
}

/// Moves the element by `delta` display pixels, snapping its corner to
/// `grid`. Returns whether a text and whether a shape changed.
fn apply_drag(
    layout: &mut Layout,
    element: ElementRef,
    delta: (i32, i32),
    grid: Option<u32>,
    display: (u32, u32),
) -> (bool, bool) {
    match rect_of(layout, element) {
        Some(rect) => set_rect(layout, element, move_rect(rect, delta, grid, display)),
        None => (false, false),
    }
}

fn to_canvas(rect: ElementRect, canvas: Rect, display: (u32, u32)) -> Rect {
    Rect::from_min_max(
        display_to_canvas((rect.x, rect.y), canvas, display),
        display_to_canvas(
            (
                rect.x.saturating_add_unsigned(rect.width),
                rect.y.saturating_add_unsigned(rect.height),
            ),
            canvas,
            display,
        ),
    )
}

fn color(rgb: Rgb) -> Color32 {
    let [_, red, green, blue] = rgb.0.to_be_bytes();
    Color32::from_rgb(red, green, blue)
}

/// The shapes drawn at the canvas pixel size. Drawn again only when the
/// shapes or the canvas size change.
fn shapes_texture<'a>(
    ui: &Ui,
    state: &'a mut CanvasState,
    layout: &Layout,
    canvas: Rect,
    display: (u32, u32),
) -> &'a TextureHandle {
    let pixels = canvas.size() * ui.ctx().pixels_per_point();
    let size = [
        (pixels.x.round() as usize).max(1),
        (pixels.y.round() as usize).max(1),
    ];
    let key = (layout.shapes_hash(), size);
    if state.shapes.as_ref().is_none_or(|cached| cached.key != key) {
        let pixmap = render_scaled(
            &layout.shapes,
            display,
            (
                u32::try_from(size[0]).unwrap_or(1),
                u32::try_from(size[1]).unwrap_or(1),
            ),
        );
        let image =
            egui::ColorImage::from_rgba_unmultiplied(size, &to_rgba_unpremultiplied(&pixmap));
        match &mut state.shapes {
            Some(cached) => {
                cached.texture.set(image, TextureOptions::LINEAR);
                cached.key = key;
            }
            None => {
                state.shapes = Some(ShapesTexture {
                    key,
                    texture: ui.ctx().load_texture(
                        "system-info-shapes",
                        image,
                        TextureOptions::LINEAR,
                    ),
                });
            }
        }
    }
    &state
        .shapes
        .as_ref()
        .expect("the shapes texture was made above")
        .texture
}

/// Grid dots every step, a line every [`MAJOR_STEP`] steps and dashed
/// center lines.
fn paint_grid(painter: &Painter, canvas: Rect, display: (u32, u32), grid: u32) {
    if grid == 0 {
        return;
    }
    let scale = canvas.width() / display.0 as f32;
    let step = grid as f32 * scale;
    let line = Stroke::new(1.0_f32, Color32::from_white_alpha(18));
    let dot = Color32::from_white_alpha(46);
    let columns = display.0 / grid;
    let rows = display.1 / grid;
    for column in 0..=columns {
        if column % MAJOR_STEP == 0 {
            let x = canvas.left() + column as f32 * step;
            painter.line_segment([pos2(x, canvas.top()), pos2(x, canvas.bottom())], line);
        }
    }
    for row in 0..=rows {
        if row % MAJOR_STEP == 0 {
            let y = canvas.top() + row as f32 * step;
            painter.line_segment([pos2(canvas.left(), y), pos2(canvas.right(), y)], line);
        }
    }
    if step >= MIN_DOT_SPACING {
        for column in 0..=columns {
            for row in 0..=rows {
                let center = canvas.min + vec2(column as f32 * step, row as f32 * step);
                painter.rect_filled(Rect::from_center_size(center, vec2(1.5, 1.5)), 0, dot);
            }
        }
    }
    let center = canvas.center();
    let dashes = Stroke::new(1.0_f32, ACCENT.gamma_multiply(0.45));
    painter.extend(Shape::dashed_line(
        &[
            pos2(center.x, canvas.top()),
            pos2(center.x, canvas.bottom()),
        ],
        dashes,
        6.0,
        5.0,
    ));
    painter.extend(Shape::dashed_line(
        &[
            pos2(canvas.left(), center.y),
            pos2(canvas.right(), center.y),
        ],
        dashes,
        6.0,
        5.0,
    ));
}

/// The clock time that the preview shows, and the time until it moves.
/// Like the display, the preview clock moves once per update interval.
fn preview_clock(
    held: &mut Option<(Instant, NaiveDateTime)>,
    instant: Instant,
    time: NaiveDateTime,
    interval: Duration,
) -> (NaiveDateTime, Duration) {
    let (since, shown) = match *held {
        Some((since, shown)) if instant.saturating_duration_since(since) < interval => {
            (since, shown)
        }
        _ => {
            *held = Some((instant, time));
            (instant, time)
        }
    };
    (
        shown,
        interval.saturating_sub(instant.saturating_duration_since(since)),
    )
}

/// Draws the labels the way the firmware lays them out: lines from the top
/// of the element, labels of a line side by side with the unit gap between
/// them, aligned inside the element width.
fn paint_texts(
    painter: &Painter,
    layout: &Layout,
    canvas: Rect,
    display: (u32, u32),
    values: Values<'_>,
    now: NaiveDateTime,
) {
    let scale = canvas.width() / display.0 as f32;
    let texts = label_texts(layout, values, now);
    for (index, element) in layout.texts.iter().enumerate() {
        let group = group_id(index);
        let rect = to_canvas(element.rect, canvas, display);
        let family = FontFamily::Name(element.style.font.firmware_name().into());
        let element_slots = slots(element);
        let lines = element_slots
            .iter()
            .map(|(_, line, _)| *line)
            .max()
            .map_or(0, |last| last + 1);
        let mut top = rect.top();
        for line in 0..lines {
            let mut labels: Vec<_> = element_slots
                .iter()
                .filter(|(_, label_line, _)| *label_line == line)
                .collect();
            labels.sort_by_key(|(_, _, order)| *order);
            let galleys: Vec<Arc<Galley>> = labels
                .iter()
                .map(|(slot, _, _)| {
                    let label = label_id(group, *slot);
                    let text = texts
                        .iter()
                        .find(|text| text.group == group && text.label == label)
                        .map(|text| text.text.clone())
                        .unwrap_or_default();
                    let (size, rgb) = slot_style(element, *slot);
                    painter.layout_no_wrap(
                        text,
                        FontId::new(f32::from(size) * scale, family.clone()),
                        color(rgb),
                    )
                })
                .collect();
            let gap = UNIT_GAP as f32 * scale;
            let width = galleys.iter().map(|galley| galley.size().x).sum::<f32>()
                + gap * galleys.len().saturating_sub(1) as f32;
            let height = galleys
                .iter()
                .map(|galley| galley.size().y)
                .fold(0.0, f32::max);
            let mut x = match element.style.align {
                Align::Left => rect.left(),
                Align::Center => rect.center().x - width / 2.0,
                Align::Right => rect.right() - width,
            };
            for galley in galleys {
                let label = Rect::from_min_size(pos2(x, top), galley.size());
                x += galley.size().x + gap;
                if galley.is_empty() {
                    continue;
                }
                paint_label_background(painter, label, element.background);
                painter.galley(label.min, galley, Color32::WHITE);
            }
            top += height;
        }
    }
}

fn slot_style(element: &TextElement, slot: Slot) -> (u16, Rgb) {
    match (&element.kind, slot) {
        (
            TextKind::Sensor {
                title: Some(title), ..
            },
            Slot::Title,
        ) => (title.size, title.color),
        _ => (element.style.size, element.style.color),
    }
}

fn paint_label_background(painter: &Painter, rect: Rect, background: TextBackground) {
    match background {
        TextBackground::None => {}
        TextBackground::Solid { color: fill } => {
            painter.rect_filled(rect, 0, color(fill));
        }
        TextBackground::Gradient {
            start,
            end,
            direction,
        } => {
            let (start, end) = (color(start), color(end));
            let corners = [
                rect.left_top(),
                rect.right_top(),
                rect.right_bottom(),
                rect.left_bottom(),
            ];
            let colors = match direction {
                Direction::Horizontal => [start, end, end, start],
                Direction::Vertical => [start, start, end, end],
            };
            let mut mesh = Mesh::default();
            for (corner, color) in corners.into_iter().zip(colors) {
                mesh.colored_vertex(corner, color);
            }
            mesh.add_triangle(0, 1, 2);
            mesh.add_triangle(0, 2, 3);
            painter.add(Shape::mesh(mesh));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DISPLAY: (u32, u32) = (2240, 1080);

    #[test]
    fn the_preview_clock_moves_once_per_interval() {
        let start = Instant::now();
        let time = |second| {
            chrono::NaiveDate::from_ymd_opt(2026, 12, 8)
                .unwrap()
                .and_hms_opt(21, 0, second)
                .unwrap()
        };
        let interval = Duration::from_secs(5);
        let mut held = None;
        assert_eq!(
            preview_clock(&mut held, start, time(0), interval),
            (time(0), interval)
        );
        assert_eq!(
            preview_clock(&mut held, start + Duration::from_secs(3), time(3), interval),
            (time(0), Duration::from_secs(2))
        );
        assert_eq!(
            preview_clock(&mut held, start + Duration::from_secs(5), time(5), interval),
            (time(5), interval)
        );
    }

    /// A text at (880, 480) and a rectangle at (920, 420).
    fn layout() -> (Layout, ElementRef, ElementRef) {
        let mut editor = Editor::default();
        let mut layout = Layout::default();
        let text = editor
            .add_text(&mut layout, Editor::static_kind(), None, DISPLAY)
            .unwrap();
        let shape = editor
            .add_shape(&mut layout, Editor::rectangle_kind(), None, DISPLAY)
            .unwrap();
        (layout, text, shape)
    }

    #[test]
    fn moving_a_shape_changes_only_shapes() {
        let (mut layout, _, shape) = layout();
        assert_eq!(
            apply_drag(&mut layout, shape, (15, -5), None, DISPLAY),
            (false, true)
        );
        assert_eq!(
            (layout.shapes[0].rect.x, layout.shapes[0].rect.y),
            (935, 415)
        );
        assert_eq!(layout.texts[0].rect.x, 880);
    }

    #[test]
    fn moving_a_text_changes_only_texts() {
        let (mut layout, text, _) = layout();
        assert_eq!(
            apply_drag(&mut layout, text, (-30, 12), None, DISPLAY),
            (true, false)
        );
        assert_eq!((layout.texts[0].rect.x, layout.texts[0].rect.y), (850, 492));
    }

    #[test]
    fn moves_snap_to_the_grid() {
        let (mut layout, text, _) = layout();
        apply_drag(&mut layout, text, (13, 7), Some(20), DISPLAY);
        assert_eq!((layout.texts[0].rect.x, layout.texts[0].rect.y), (900, 480));
    }

    #[test]
    fn a_move_that_changes_nothing_reports_nothing() {
        let (mut layout, text, _) = layout();
        assert_eq!(
            apply_drag(&mut layout, text, (4, 3), Some(20), DISPLAY),
            (false, false)
        );
    }
}
