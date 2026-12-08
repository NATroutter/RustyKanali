//! Editor state and the operations that add, delete and copy elements.

use std::collections::BTreeMap;

use super::canvas::CanvasState;
use super::geometry::{ElementRef, move_rect};
use super::history::History;
use crate::overlay::model::{
    Align, ClockFormat, Fill, Font, Layout, MAX_SHAPES, MAX_TEXTS, Outline, Rect, Rgb,
    ShapeElement, ShapeKind, TextBackground, TextElement, TextKind, TextStyle, UnitMode,
};

const WHITE: Rgb = Rgb(0xFFFFFF);
/// The default grid step in display pixels.
pub const DEFAULT_GRID: u32 = 20;

/// What the editor shows and which element it works on.
pub struct Editor {
    pub selection: Option<ElementRef>,
    pub grid: u32,
    pub snap: bool,
    pub show_grid: bool,
    pub hide_texts: bool,
    pub hide_shapes: bool,
    /// Show live sensor values on the canvas instead of sample values.
    pub preview_live: bool,
    pub history: History,
    pub canvas: CanvasState,
    /// The pointer on the canvas in display pixels, from the last frame.
    pub cursor: Option<(i32, i32)>,
    /// Show the active media behind the canvas.
    pub show_media: bool,
    /// The layout before the panel field edit in progress.
    pub panel_edit: Option<Layout>,
    pub sensor_filter: String,
    /// The sensor address as typed, before Test saves it.
    pub source_draft: Option<String>,
    pub source_error: Option<String>,
    /// The Reset confirmation is open.
    pub confirm_reset: bool,
    /// The shapes in the media on the display, by format key, for Discard.
    pub baked_shapes: BTreeMap<String, Vec<ShapeElement>>,
    next_id: u32,
}

impl Default for Editor {
    fn default() -> Self {
        Self {
            selection: None,
            grid: DEFAULT_GRID,
            snap: true,
            show_grid: true,
            hide_texts: false,
            hide_shapes: false,
            preview_live: true,
            history: History::default(),
            canvas: CanvasState::default(),
            cursor: None,
            show_media: true,
            panel_edit: None,
            sensor_filter: String::new(),
            source_draft: None,
            source_error: None,
            confirm_reset: false,
            baked_shapes: BTreeMap::new(),
            next_id: 1,
        }
    }
}

impl Editor {
    pub fn sensor_kind() -> TextKind {
        TextKind::Sensor {
            metric: "cpu.temperature".into(),
            decimals: 1,
            unit: UnitMode::Auto,
            title: None,
        }
    }

    pub fn static_kind() -> TextKind {
        TextKind::Static {
            text: "Text".into(),
        }
    }

    pub fn clock_kind() -> TextKind {
        TextKind::Clock {
            format: ClockFormat::Time24,
        }
    }

    pub fn rectangle_kind() -> ShapeKind {
        ShapeKind::Rectangle { corner_radius: 24 }
    }

    pub fn ellipse_kind() -> ShapeKind {
        ShapeKind::Ellipse
    }

    pub fn line_kind() -> ShapeKind {
        ShapeKind::Line { thickness: 4 }
    }

    /// An id above every id in the layout and every id given before.
    fn new_id(&mut self, layout: &Layout) -> u32 {
        let highest = layout
            .texts
            .iter()
            .map(|text| text.id)
            .chain(layout.shapes.iter().map(|shape| shape.id))
            .max()
            .unwrap_or(0);
        let id = self.next_id.max(highest.saturating_add(1));
        self.next_id = id.saturating_add(1);
        id
    }

    /// Adds a text element at `at`, or at the display center, and selects it.
    pub fn add_text(
        &mut self,
        layout: &mut Layout,
        kind: TextKind,
        at: Option<(i32, i32)>,
        display: (u32, u32),
    ) -> Result<ElementRef, String> {
        if layout.texts.len() >= MAX_TEXTS {
            return Err(format!("Limit reached: {MAX_TEXTS} text elements."));
        }
        self.record(layout);
        let id = self.new_id(layout);
        layout.texts.push(TextElement {
            id,
            rect: placed((480, 120), at, display),
            kind,
            style: TextStyle {
                font: Font::Regular,
                size: 72,
                color: WHITE,
                align: Align::Center,
            },
            background: TextBackground::None,
        });
        let added = ElementRef::Text(id);
        self.selection = Some(added);
        Ok(added)
    }

    /// Adds a shape at `at`, or at the display center, and selects it.
    pub fn add_shape(
        &mut self,
        layout: &mut Layout,
        kind: ShapeKind,
        at: Option<(i32, i32)>,
        display: (u32, u32),
    ) -> Result<ElementRef, String> {
        if layout.shapes.len() >= MAX_SHAPES {
            return Err(format!("Limit reached: {MAX_SHAPES} shapes."));
        }
        let (size, fill) = match kind {
            ShapeKind::Rectangle { .. } => ((400, 240), panel_fill()),
            ShapeKind::Ellipse => ((240, 240), panel_fill()),
            ShapeKind::Line { .. } => (
                (400, 20),
                Fill::Solid {
                    color: WHITE,
                    opacity: 100,
                },
            ),
        };
        self.record(layout);
        let id = self.new_id(layout);
        layout.shapes.push(ShapeElement {
            id,
            rect: placed(size, at, display),
            opacity: 100,
            kind,
            fill,
            outline: Outline {
                width: 0,
                color: WHITE,
            },
        });
        let added = ElementRef::Shape(id);
        self.selection = Some(added);
        Ok(added)
    }

    /// Remembers the layout before an edit, after any panel edit in progress.
    pub fn record(&mut self, layout: &Layout) {
        self.flush_edit(layout);
        self.history.record(layout);
    }

    /// Ends a panel field edit in progress with one undo step.
    pub fn flush_edit(&mut self, layout: &Layout) {
        if let Some(start) = self.panel_edit.take()
            && start != *layout
        {
            self.history.record(&start);
        }
    }

    /// Goes back one edit. False when there is nothing to undo.
    pub fn undo(&mut self, layout: &mut Layout) -> bool {
        self.flush_edit(layout);
        let Some(previous) = self.history.undo(layout) else {
            return false;
        };
        *layout = previous;
        self.drop_missing_selection(layout);
        true
    }

    /// Repeats the last undone edit. False when there is nothing to redo.
    pub fn redo(&mut self, layout: &mut Layout) -> bool {
        self.flush_edit(layout);
        let Some(next) = self.history.redo(layout) else {
            return false;
        };
        *layout = next;
        self.drop_missing_selection(layout);
        true
    }

    /// Puts `shapes` in place of the layout's shapes, as one undo step.
    pub fn replace_shapes(&mut self, layout: &mut Layout, shapes: Vec<ShapeElement>) {
        self.record(layout);
        layout.shapes = shapes;
        self.drop_missing_selection(layout);
    }

    /// Forgets the selection and the history, for a different layout.
    pub fn forget(&mut self) {
        self.selection = None;
        self.history = History::default();
        self.canvas = CanvasState::default();
        self.panel_edit = None;
    }

    fn drop_missing_selection(&mut self, layout: &Layout) {
        let present = match self.selection {
            Some(ElementRef::Text(id)) => layout.texts.iter().any(|text| text.id == id),
            Some(ElementRef::Shape(id)) => layout.shapes.iter().any(|shape| shape.id == id),
            None => true,
        };
        if !present {
            self.selection = None;
        }
    }

    /// Removes the selected element.
    pub fn delete(&mut self, layout: &mut Layout) {
        let Some(selected) = self.selection.take() else {
            return;
        };
        self.record(layout);
        match selected {
            ElementRef::Text(id) => layout.texts.retain(|text| text.id != id),
            ElementRef::Shape(id) => layout.shapes.retain(|shape| shape.id != id),
        }
    }

    /// Copies the selected element one grid step down and right, and
    /// selects the copy.
    pub fn duplicate(
        &mut self,
        layout: &mut Layout,
        display: (u32, u32),
    ) -> Result<ElementRef, String> {
        let step = i32::try_from(self.grid.max(1)).unwrap_or(1);
        match self.selection {
            Some(ElementRef::Text(id)) => {
                let mut copy = layout
                    .texts
                    .iter()
                    .find(|text| text.id == id)
                    .cloned()
                    .ok_or("Select an element to duplicate.")?;
                if layout.texts.len() >= MAX_TEXTS {
                    return Err(format!("Limit reached: {MAX_TEXTS} text elements."));
                }
                self.record(layout);
                copy.id = self.new_id(layout);
                copy.rect = move_rect(copy.rect, (step, step), None, display);
                let added = ElementRef::Text(copy.id);
                layout.texts.push(copy);
                self.selection = Some(added);
                Ok(added)
            }
            Some(ElementRef::Shape(id)) => {
                let mut copy = layout
                    .shapes
                    .iter()
                    .find(|shape| shape.id == id)
                    .cloned()
                    .ok_or("Select an element to duplicate.")?;
                if layout.shapes.len() >= MAX_SHAPES {
                    return Err(format!("Limit reached: {MAX_SHAPES} shapes."));
                }
                self.record(layout);
                copy.id = self.new_id(layout);
                copy.rect = move_rect(copy.rect, (step, step), None, display);
                let added = ElementRef::Shape(copy.id);
                layout.shapes.push(copy);
                self.selection = Some(added);
                Ok(added)
            }
            None => Err("Select an element to duplicate.".into()),
        }
    }
}

/// The dark panel fill of new rectangles and ellipses.
fn panel_fill() -> Fill {
    Fill::Solid {
        color: Rgb(0x1a1c23),
        opacity: 80,
    }
}

/// A rect of `size` centered on `at`, or on the display, inside the display.
fn placed(size: (u32, u32), at: Option<(i32, i32)>, display: (u32, u32)) -> Rect {
    let center = at.unwrap_or((
        i32::try_from(display.0 / 2).unwrap_or(0),
        i32::try_from(display.1 / 2).unwrap_or(0),
    ));
    let rect = Rect {
        x: center.0 - i32::try_from(size.0 / 2).unwrap_or(0),
        y: center.1 - i32::try_from(size.1 / 2).unwrap_or(0),
        width: size.0.min(display.0),
        height: size.1.min(display.1),
    };
    move_rect(rect, (0, 0), None, display)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DISPLAY: (u32, u32) = (2240, 1080);

    #[test]
    fn add_text_uses_defaults_and_centers() {
        let mut editor = Editor::default();
        let mut layout = Layout::default();
        let added = editor
            .add_text(&mut layout, Editor::sensor_kind(), None, DISPLAY)
            .unwrap();
        let text = &layout.texts[0];
        assert_eq!(added, ElementRef::Text(text.id));
        assert_eq!(editor.selection, Some(added));
        assert_eq!(
            text.rect,
            Rect {
                x: 880,
                y: 480,
                width: 480,
                height: 120
            }
        );
        assert_eq!(
            text.kind,
            TextKind::Sensor {
                metric: "cpu.temperature".into(),
                decimals: 1,
                unit: UnitMode::Auto,
                title: None,
            }
        );
        assert_eq!(text.style.font, Font::Regular);
        assert_eq!(text.style.size, 72);
        assert_eq!(text.style.color, Rgb(0xFFFFFF));
        assert_eq!(text.background, TextBackground::None);
    }

    #[test]
    fn dropped_elements_center_on_the_point_inside_the_display() {
        let mut editor = Editor::default();
        let mut layout = Layout::default();
        editor
            .add_shape(
                &mut layout,
                Editor::rectangle_kind(),
                Some((1000, 500)),
                DISPLAY,
            )
            .unwrap();
        let shape = &layout.shapes[0];
        assert_eq!((shape.rect.x, shape.rect.y), (800, 380));
        assert_eq!((shape.rect.width, shape.rect.height), (400, 240));
        assert_eq!(shape.kind, ShapeKind::Rectangle { corner_radius: 24 });
        assert_eq!(
            shape.fill,
            Fill::Solid {
                color: Rgb(0x1a1c23),
                opacity: 80
            }
        );
        editor
            .add_text(&mut layout, Editor::static_kind(), Some((5, 5)), DISPLAY)
            .unwrap();
        assert_eq!((layout.texts[0].rect.x, layout.texts[0].rect.y), (0, 0));
    }

    #[test]
    fn adding_beyond_the_limit_fails() {
        let mut editor = Editor::default();
        let mut layout = Layout::default();
        for _ in 0..MAX_TEXTS {
            editor
                .add_text(&mut layout, Editor::clock_kind(), None, DISPLAY)
                .unwrap();
        }
        assert_eq!(
            editor.add_text(&mut layout, Editor::clock_kind(), None, DISPLAY),
            Err("Limit reached: 64 text elements.".into())
        );
        for _ in 0..MAX_SHAPES {
            editor
                .add_shape(&mut layout, Editor::line_kind(), None, DISPLAY)
                .unwrap();
        }
        assert_eq!(
            editor.add_shape(&mut layout, Editor::ellipse_kind(), None, DISPLAY),
            Err("Limit reached: 64 shapes.".into())
        );
    }

    #[test]
    fn new_ids_start_above_the_layout() {
        let mut editor = Editor::default();
        let mut layout = Layout::default();
        editor
            .add_text(&mut layout, Editor::static_kind(), None, DISPLAY)
            .unwrap();
        layout.texts[0].id = 9;
        let added = editor
            .add_shape(&mut layout, Editor::ellipse_kind(), None, DISPLAY)
            .unwrap();
        assert_eq!(added, ElementRef::Shape(10));
    }

    #[test]
    fn delete_removes_the_selection_and_can_be_undone() {
        let mut editor = Editor::default();
        let mut layout = Layout::default();
        editor
            .add_text(&mut layout, Editor::static_kind(), None, DISPLAY)
            .unwrap();
        let before = layout.clone();
        editor.delete(&mut layout);
        assert!(layout.texts.is_empty());
        assert_eq!(editor.selection, None);
        assert_eq!(editor.history.undo(&layout), Some(before));
        editor.delete(&mut layout);
    }

    #[test]
    fn undo_restores_the_layout_and_drops_a_missing_selection() {
        let mut editor = Editor::default();
        let mut layout = Layout::default();
        assert!(!editor.history.can_undo());
        editor
            .add_text(&mut layout, Editor::static_kind(), None, DISPLAY)
            .unwrap();
        assert!(editor.undo(&mut layout));
        assert!(layout.texts.is_empty());
        assert_eq!(editor.selection, None);
        assert!(editor.history.can_redo());
        assert!(editor.redo(&mut layout));
        assert_eq!(layout.texts.len(), 1);
        assert!(!editor.redo(&mut layout));
        assert!(editor.history.can_undo());
    }

    #[test]
    fn a_field_edit_in_progress_becomes_its_own_undo_step() {
        let mut editor = Editor::default();
        let mut layout = Layout::default();
        editor
            .add_text(&mut layout, Editor::static_kind(), None, DISPLAY)
            .unwrap();
        let added = layout.clone();
        editor.panel_edit = Some(layout.clone());
        layout.texts[0].style.size = 120;
        let edited = layout.clone();
        editor
            .add_shape(&mut layout, Editor::line_kind(), None, DISPLAY)
            .unwrap();
        assert!(editor.undo(&mut layout));
        assert_eq!(layout, edited);
        assert!(editor.undo(&mut layout));
        assert_eq!(layout, added);
    }

    #[test]
    fn duplicate_offsets_by_one_grid_step_with_a_new_id() {
        let mut editor = Editor::default();
        let mut layout = Layout::default();
        let original = editor
            .add_shape(&mut layout, Editor::ellipse_kind(), None, DISPLAY)
            .unwrap();
        let copy = editor.duplicate(&mut layout, DISPLAY).unwrap();
        assert_ne!(copy, original);
        assert_eq!(editor.selection, Some(copy));
        let [first, second] = layout.shapes.as_slice() else {
            panic!("expected two shapes");
        };
        assert_eq!(second.rect.x, first.rect.x + 20);
        assert_eq!(second.rect.y, first.rect.y + 20);
        assert_eq!(second.kind, first.kind);
        editor.selection = None;
        assert!(editor.duplicate(&mut layout, DISPLAY).is_err());
    }
}
