//! Editor geometry in display pixels: grid snapping, moving, resizing,
//! keyboard nudges, hit testing and the mapping to the canvas on screen.

use eframe::egui;

use crate::overlay::model::{Layout, Rect};

/// The smallest element width and height.
const MIN_SIZE: u32 = 10;

/// A resize handle of the selected element.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handle {
    East,
    South,
    SouthEast,
}

/// An element of the layout, by id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElementRef {
    Text(u32),
    Shape(u32),
}

/// The multiple of `grid` nearest to `value`. Ties go up. A zero grid
/// keeps the value.
pub fn snap(value: i32, grid: u32) -> i32 {
    if grid == 0 {
        return value;
    }
    let grid = i64::from(grid);
    let snapped = (i64::from(value) + grid / 2).div_euclid(grid) * grid;
    i32::try_from(snapped).unwrap_or(value)
}

/// The largest position that keeps `size` inside `limit`.
fn max_position(size: u32, limit: u32) -> i32 {
    i32::try_from(limit.saturating_sub(size)).unwrap_or(i32::MAX)
}

/// Moves `rect` by `delta`, snaps its corner to the grid and keeps it
/// inside the display.
pub fn move_rect(rect: Rect, delta: (i32, i32), grid: Option<u32>, display: (u32, u32)) -> Rect {
    let place = |start: i32, delta: i32, size: u32, limit: u32| {
        let position = start.saturating_add(delta);
        let position = grid.map_or(position, |grid| snap(position, grid));
        position.clamp(0, max_position(size, limit))
    };
    Rect {
        x: place(rect.x, delta.0, rect.width, display.0),
        y: place(rect.y, delta.1, rect.height, display.1),
        ..rect
    }
}

/// Drags the edge that `handle` names by `delta`. Snaps that edge to the
/// grid and keeps the size between 10 pixels and the display edge.
pub fn resize_rect(
    rect: Rect,
    handle: Handle,
    delta: (i32, i32),
    grid: Option<u32>,
    display: (u32, u32),
) -> Rect {
    let size = |start: i32, size: u32, delta: i32, limit: u32| {
        let end = i64::from(start) + i64::from(size) + i64::from(delta);
        let end = grid.map_or(end, |grid| {
            i64::from(snap(i32::try_from(end).unwrap_or(i32::MAX), grid))
        });
        let largest = (i64::from(limit) - i64::from(start)).max(i64::from(MIN_SIZE));
        u32::try_from((end - i64::from(start)).clamp(i64::from(MIN_SIZE), largest))
            .unwrap_or(MIN_SIZE)
    };
    let (east, south) = match handle {
        Handle::East => (true, false),
        Handle::South => (false, true),
        Handle::SouthEast => (true, true),
    };
    Rect {
        width: if east {
            size(rect.x, rect.width, delta.0, display.0)
        } else {
            rect.width
        },
        height: if south {
            size(rect.y, rect.height, delta.1, display.1)
        } else {
            rect.height
        },
        ..rect
    }
}

/// Moves `rect` one step for an arrow key: one pixel when `fine`, else
/// one grid step. Other keys leave it unchanged.
pub fn nudge(rect: Rect, key: egui::Key, fine: bool, grid: u32, display: (u32, u32)) -> Rect {
    let step = if fine {
        1
    } else {
        i32::try_from(grid.max(1)).unwrap_or(1)
    };
    let delta = match key {
        egui::Key::ArrowLeft => (-step, 0),
        egui::Key::ArrowRight => (step, 0),
        egui::Key::ArrowUp => (0, -step),
        egui::Key::ArrowDown => (0, step),
        _ => return rect,
    };
    move_rect(rect, delta, None, display)
}

/// Every element under `point`, topmost first. Texts draw above shapes and
/// later elements above earlier ones.
pub fn hit_stack(layout: &Layout, point: (i32, i32)) -> Vec<ElementRef> {
    let texts = layout
        .texts
        .iter()
        .rev()
        .filter(|text| text.rect.contains(point))
        .map(|text| ElementRef::Text(text.id));
    let shapes = layout
        .shapes
        .iter()
        .rev()
        .filter(|shape| shape.rect.contains(point))
        .map(|shape| ElementRef::Shape(shape.id));
    texts.chain(shapes).collect()
}

/// The element below `current` in `stack`. Wraps to the top, and starts
/// at the top when `current` is not in the stack.
pub fn cycle(stack: &[ElementRef], current: Option<ElementRef>) -> Option<ElementRef> {
    let next = current
        .and_then(|current| stack.iter().position(|element| *element == current))
        .map_or(0, |index| (index + 1) % stack.len());
    stack.get(next).copied()
}

/// Where a display pixel lies on the canvas.
pub fn display_to_canvas(point: (i32, i32), canvas: egui::Rect, display: (u32, u32)) -> egui::Pos2 {
    canvas.min
        + egui::vec2(
            point.0 as f32 * canvas.width() / display.0 as f32,
            point.1 as f32 * canvas.height() / display.1 as f32,
        )
}

/// The display pixel under a canvas position.
pub fn canvas_to_display(pos: egui::Pos2, canvas: egui::Rect, display: (u32, u32)) -> (i32, i32) {
    let offset = pos - canvas.min;
    (
        (offset.x * display.0 as f32 / canvas.width()).round() as i32,
        (offset.y * display.1 as f32 / canvas.height()).round() as i32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::model::tests::{sensor, shape, text};
    use crate::overlay::model::{Fill, ShapeKind, TextKind};

    const DISPLAY: (u32, u32) = (2240, 1080);

    fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn snap_rounds_to_grid() {
        assert_eq!(snap(29, 20), 20);
        assert_eq!(snap(31, 20), 40);
        assert_eq!(snap(-11, 20), -20);
        assert_eq!(snap(30, 20), 40);
        assert_eq!(snap(7, 0), 7);
    }

    #[test]
    fn move_stays_inside_display() {
        let moved = move_rect(rect(2000, 1000, 200, 60), (500, 500), None, DISPLAY);
        assert_eq!(moved, rect(2040, 1020, 200, 60));
        let moved = move_rect(rect(10, 10, 200, 60), (-500, -500), Some(20), DISPLAY);
        assert_eq!(moved, rect(0, 0, 200, 60));
    }

    #[test]
    fn move_without_grid_is_free() {
        assert_eq!(
            move_rect(rect(100, 100, 50, 50), (3, -7), None, DISPLAY),
            rect(103, 93, 50, 50)
        );
        assert_eq!(
            move_rect(rect(100, 100, 50, 50), (3, -7), Some(20), DISPLAY),
            rect(100, 100, 50, 50)
        );
        assert_eq!(
            move_rect(rect(100, 100, 50, 50), (13, 0), Some(20), DISPLAY),
            rect(120, 100, 50, 50)
        );
    }

    #[test]
    fn resize_has_minimum() {
        let small = resize_rect(
            rect(100, 100, 50, 50),
            Handle::SouthEast,
            (-200, -200),
            None,
            DISPLAY,
        );
        assert_eq!(small, rect(100, 100, 10, 10));
        let wide = resize_rect(
            rect(100, 100, 50, 50),
            Handle::East,
            (5000, 30),
            None,
            DISPLAY,
        );
        assert_eq!(wide, rect(100, 100, 2140, 50));
        let tall = resize_rect(
            rect(100, 100, 50, 50),
            Handle::South,
            (0, 31),
            Some(20),
            DISPLAY,
        );
        assert_eq!(tall, rect(100, 100, 50, 80));
    }

    #[test]
    fn nudge_fine_is_one_pixel() {
        let start = rect(100, 100, 50, 50);
        assert_eq!(
            nudge(start, egui::Key::ArrowRight, true, 20, DISPLAY),
            rect(101, 100, 50, 50)
        );
        assert_eq!(
            nudge(start, egui::Key::ArrowUp, false, 20, DISPLAY),
            rect(100, 80, 50, 50)
        );
        assert_eq!(
            nudge(rect(0, 0, 50, 50), egui::Key::ArrowLeft, true, 20, DISPLAY),
            rect(0, 0, 50, 50)
        );
        assert_eq!(nudge(start, egui::Key::A, true, 20, DISPLAY), start);
    }

    #[test]
    fn hit_stack_texts_above_shapes() {
        let mut first = sensor(1, "cpu.load");
        first.rect = rect(0, 0, 100, 100);
        let mut second = text(2, TextKind::Static { text: "Hi".into() });
        second.rect = rect(50, 50, 100, 100);
        let mut panel = shape(7, ShapeKind::Ellipse, Fill::None);
        panel.rect = rect(0, 0, 300, 300);
        let layout = Layout {
            texts: vec![first, second],
            shapes: vec![panel],
        };
        assert_eq!(
            hit_stack(&layout, (60, 60)),
            vec![
                ElementRef::Text(2),
                ElementRef::Text(1),
                ElementRef::Shape(7)
            ]
        );
        assert_eq!(hit_stack(&layout, (250, 250)), vec![ElementRef::Shape(7)]);
        assert!(hit_stack(&layout, (500, 500)).is_empty());
    }

    #[test]
    fn cycle_wraps() {
        let stack = [
            ElementRef::Text(2),
            ElementRef::Text(1),
            ElementRef::Shape(7),
        ];
        assert_eq!(cycle(&stack, None), Some(ElementRef::Text(2)));
        assert_eq!(
            cycle(&stack, Some(ElementRef::Text(2))),
            Some(ElementRef::Text(1))
        );
        assert_eq!(
            cycle(&stack, Some(ElementRef::Shape(7))),
            Some(ElementRef::Text(2))
        );
        assert_eq!(
            cycle(&stack, Some(ElementRef::Shape(9))),
            Some(ElementRef::Text(2))
        );
        assert_eq!(cycle(&[], Some(ElementRef::Text(2))), None);
    }

    #[test]
    fn canvas_round_trip() {
        let canvas = egui::Rect::from_min_size(egui::pos2(40.0, 30.0), egui::vec2(560.0, 270.0));
        for point in [(0, 0), (1234, 567), (2239, 1079), (17, 1003)] {
            let back =
                canvas_to_display(display_to_canvas(point, canvas, DISPLAY), canvas, DISPLAY);
            assert!(
                (back.0 - point.0).abs() <= 1 && (back.1 - point.1).abs() <= 1,
                "{point:?} came back as {back:?}"
            );
        }
        assert_eq!(display_to_canvas((0, 0), canvas, DISPLAY), canvas.min);
    }
}
