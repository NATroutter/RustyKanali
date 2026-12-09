//! The element library tiles and the layers list.

use super::editor::Editor;
use super::geometry::ElementRef;
use crate::overlay::model::{ClockFormat, Layout, ShapeKind, TextKind};

/// An element the library can add. Tiles drag this as their payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LibraryItem {
    Sensor,
    Text,
    Clock,
    Web,
    Rectangle,
    Ellipse,
    Line,
}

impl LibraryItem {
    pub const TEXTS: [Self; 4] = [Self::Sensor, Self::Text, Self::Clock, Self::Web];
    pub const SHAPES: [Self; 3] = [Self::Rectangle, Self::Ellipse, Self::Line];

    pub fn label(self) -> &'static str {
        match self {
            Self::Sensor => "Sensor",
            Self::Text => "Text",
            Self::Clock => "Clock / date",
            Self::Web => "Web data",
            Self::Rectangle => "Rectangle",
            Self::Ellipse => "Ellipse",
            Self::Line => "Line",
        }
    }

    /// Adds the element at `at`, or at the display center.
    pub fn add(
        self,
        editor: &mut Editor,
        layout: &mut Layout,
        at: Option<(i32, i32)>,
        display: (u32, u32),
    ) -> Result<ElementRef, String> {
        match self {
            Self::Sensor => editor.add_text(layout, Editor::sensor_kind(), at, display),
            Self::Text => editor.add_text(layout, Editor::static_kind(), at, display),
            Self::Clock => editor.add_text(layout, Editor::clock_kind(), at, display),
            Self::Web => {
                let kind = Editor::web_kind(editor.web_source.clone());
                editor.add_text(layout, kind, at, display)
            }
            Self::Rectangle => editor.add_shape(layout, Editor::rectangle_kind(), at, display),
            Self::Ellipse => editor.add_shape(layout, Editor::ellipse_kind(), at, display),
            Self::Line => editor.add_shape(layout, Editor::line_kind(), at, display),
        }
    }
}

/// One row of the layers list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayerRow {
    pub element: ElementRef,
    pub label: String,
}

/// The text rows and the shape rows, each with the top element first.
pub fn layer_rows(layout: &Layout) -> (Vec<LayerRow>, Vec<LayerRow>) {
    let texts = layout
        .texts
        .iter()
        .rev()
        .map(|text| LayerRow {
            element: ElementRef::Text(text.id),
            label: text_label(&text.kind),
        })
        .collect();
    let shapes = layout
        .shapes
        .iter()
        .rev()
        .map(|shape| LayerRow {
            element: ElementRef::Shape(shape.id),
            label: shape_label(shape.kind).into(),
        })
        .collect();
    (texts, shapes)
}

pub fn text_label(kind: &TextKind) -> String {
    match kind {
        TextKind::Sensor { metric, .. } => metric.clone(),
        TextKind::Static { text } if text.trim().is_empty() => "Empty text".into(),
        TextKind::Static { text } => format!("“{text}”"),
        TextKind::Clock { format } => format!("Clock · {}", clock_label(*format)),
        TextKind::Web { source, .. } if source.trim().is_empty() => "Web data".into(),
        TextKind::Web { source, .. } => format!("Web · {source}"),
    }
}

pub fn clock_label(format: ClockFormat) -> &'static str {
    match format {
        ClockFormat::Time24 => "24 hour",
        ClockFormat::Time24Seconds => "24 hour with seconds",
        ClockFormat::Time12 => "12 hour",
        ClockFormat::DateIso => "2026-12-31",
        ClockFormat::DateDayMonthYear => "31.12.2026",
        ClockFormat::DateMonthDayYear => "12/31/2026",
        ClockFormat::Weekday => "Weekday",
    }
}

pub fn shape_label(kind: ShapeKind) -> &'static str {
    match kind {
        ShapeKind::Rectangle { .. } => "Rectangle",
        ShapeKind::Ellipse => "Ellipse",
        ShapeKind::Line { .. } => "Line",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DISPLAY: (u32, u32) = (2240, 1080);

    #[test]
    fn library_items_add_their_own_kind() {
        let mut editor = Editor::default();
        let mut layout = Layout::default();
        for item in LibraryItem::TEXTS.into_iter().chain(LibraryItem::SHAPES) {
            item.add(&mut editor, &mut layout, None, DISPLAY).unwrap();
        }
        let kinds: Vec<_> = layout.texts.iter().map(|text| text.kind.clone()).collect();
        assert_eq!(
            kinds,
            [
                Editor::sensor_kind(),
                Editor::static_kind(),
                Editor::clock_kind(),
                Editor::web_kind(String::new()),
            ]
        );
        let shapes: Vec<_> = layout.shapes.iter().map(|shape| shape.kind).collect();
        assert_eq!(
            shapes,
            [
                Editor::rectangle_kind(),
                Editor::ellipse_kind(),
                Editor::line_kind()
            ]
        );
    }

    #[test]
    fn web_tile_adds_a_web_element() {
        let mut editor = Editor::default();
        let mut layout = Layout::default();
        editor.web_source = "Weather".into();
        LibraryItem::Web
            .add(&mut editor, &mut layout, None, DISPLAY)
            .unwrap();
        assert_eq!(
            layout.texts[0].kind,
            TextKind::Web {
                source: "Weather".into(),
                template: String::new(),
                decimals: None,
                fallback: "–".into(),
            }
        );
        assert_eq!(text_label(&layout.texts[0].kind), "Web · Weather");
    }

    #[test]
    fn layers_list_the_top_element_first() {
        let mut editor = Editor::default();
        let mut layout = Layout::default();
        let clock = LibraryItem::Clock
            .add(&mut editor, &mut layout, None, DISPLAY)
            .unwrap();
        let sensor = LibraryItem::Sensor
            .add(&mut editor, &mut layout, None, DISPLAY)
            .unwrap();
        let line = LibraryItem::Line
            .add(&mut editor, &mut layout, None, DISPLAY)
            .unwrap();
        let (texts, shapes) = layer_rows(&layout);
        assert_eq!(
            texts,
            [
                LayerRow {
                    element: sensor,
                    label: "cpu.temperature".into()
                },
                LayerRow {
                    element: clock,
                    label: "Clock · 24 hour".into()
                },
            ]
        );
        assert_eq!(
            shapes,
            [LayerRow {
                element: line,
                label: "Line".into()
            }]
        );
    }

    #[test]
    fn static_text_rows_show_the_text() {
        assert_eq!(
            text_label(&TextKind::Static { text: "GPU".into() }),
            "“GPU”"
        );
        assert_eq!(
            text_label(&TextKind::Static { text: "  ".into() }),
            "Empty text"
        );
    }
}
