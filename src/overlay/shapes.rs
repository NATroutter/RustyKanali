//! Draws shape elements into an image with a transparent background.
//!
//! The editor preview and the bake into media both use this renderer, so
//! what the editor shows is what the display shows.

use std::io::Cursor;

use tiny_skia::{
    Color, FillRule, GradientStop, IntRect, LinearGradient, Paint, Path, PathBuilder, Pixmap,
    Point, RadialGradient, Shader, SpreadMode, Stroke, Transform,
};

use super::model::{Fill, Rect, Rgb, ShapeElement, ShapeKind, Stop};

/// Cubic Bezier factor for a quarter circle.
const KAPPA: f32 = 0.552_284_8;

/// Draws `shapes` at full display size. Later shapes cover earlier ones.
pub fn render(shapes: &[ShapeElement], width: u32, height: u32) -> Pixmap {
    render_scaled(shapes, (width, height), (width, height))
}

/// Draws `shapes`, given in display pixels, into an image of `size`.
pub fn render_scaled(shapes: &[ShapeElement], display: (u32, u32), size: (u32, u32)) -> Pixmap {
    let mut pixmap = Pixmap::new(size.0.max(1), size.1.max(1)).expect("non-zero pixmap size");
    let transform = Transform::from_scale(
        size.0 as f32 / display.0.max(1) as f32,
        size.1 as f32 / display.1.max(1) as f32,
    );
    for shape in shapes {
        draw(&mut pixmap, shape, transform);
    }
    pixmap
}

fn draw(pixmap: &mut Pixmap, shape: &ShapeElement, transform: Transform) {
    let rect = shape.rect;
    let (x, y) = (rect.x as f32, rect.y as f32);
    let (width, height) = (rect.width as f32, rect.height as f32);
    let opacity = f32::from(shape.opacity.min(100)) / 100.0;
    let path = match shape.kind {
        ShapeKind::Rectangle { corner_radius } => {
            rounded_rect(x, y, width, height, f32::from(corner_radius))
        }
        ShapeKind::Ellipse => {
            tiny_skia::Rect::from_xywh(x, y, width, height).and_then(PathBuilder::from_oval)
        }
        ShapeKind::Line { thickness } => {
            let thickness = f32::from(thickness.max(1));
            tiny_skia::Rect::from_xywh(x, y - thickness / 2.0, width, thickness)
                .map(PathBuilder::from_rect)
        }
    };
    let Some(path) = path else {
        return;
    };
    if let Some(shader) = fill_shader(&shape.fill, rect, opacity) {
        let paint = Paint {
            shader,
            anti_alias: true,
            ..Paint::default()
        };
        pixmap.fill_path(&path, &paint, FillRule::Winding, transform, None);
    }
    if shape.outline.width > 0 {
        let mut paint = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        paint.set_color(color(shape.outline.color, opacity));
        let stroke = Stroke {
            width: f32::from(shape.outline.width),
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &paint, &stroke, transform, None);
    }
}

fn color(rgb: Rgb, alpha: f32) -> Color {
    let [_, red, green, blue] = rgb.0.to_be_bytes();
    let alpha = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color::from_rgba8(red, green, blue, alpha)
}

fn stop_color(stop: &Stop, opacity: f32) -> Color {
    color(
        stop.color,
        f32::from(stop.opacity.min(100)) / 100.0 * opacity,
    )
}

/// Gradient stops in ascending position order, as the shader needs.
fn stops(start: &Stop, end: &Stop, opacity: f32) -> Vec<GradientStop> {
    let mut stops = [start, end].map(|stop| {
        (
            f32::from(stop.position.min(100)) / 100.0,
            stop_color(stop, opacity),
        )
    });
    stops.sort_by(|a, b| a.0.total_cmp(&b.0));
    stops
        .into_iter()
        .map(|(position, color)| GradientStop::new(position, color))
        .collect()
}

fn fill_shader(fill: &Fill, rect: Rect, opacity: f32) -> Option<Shader<'static>> {
    let (x, y) = (rect.x as f32, rect.y as f32);
    let (width, height) = (rect.width as f32, rect.height as f32);
    match fill {
        Fill::None => None,
        Fill::Solid {
            color: rgb,
            opacity: own,
        } => Some(Shader::SolidColor(color(
            *rgb,
            f32::from((*own).min(100)) / 100.0 * opacity,
        ))),
        Fill::Linear { start, end, angle } => {
            let radians = f32::from(*angle).to_radians();
            let (dx, dy) = (radians.cos(), radians.sin());
            let half = ((width * dx).abs() + (height * dy).abs()) / 2.0;
            let (cx, cy) = (x + width / 2.0, y + height / 2.0);
            LinearGradient::new(
                Point::from_xy(cx - dx * half, cy - dy * half),
                Point::from_xy(cx + dx * half, cy + dy * half),
                stops(start, end, opacity),
                SpreadMode::Pad,
                Transform::identity(),
            )
            .or_else(|| Some(Shader::SolidColor(stop_color(start, opacity))))
        }
        Fill::Radial { start, end, center } => {
            let (fx, fy) = center.fraction();
            let (cx, cy) = (x + width * fx, y + height * fy);
            let far_x = (cx - x).max(x + width - cx);
            let far_y = (cy - y).max(y + height - cy);
            let radius = far_x.hypot(far_y);
            let center = Point::from_xy(cx, cy);
            RadialGradient::new(
                center,
                center,
                radius,
                stops(start, end, opacity),
                SpreadMode::Pad,
                Transform::identity(),
            )
            .or_else(|| Some(Shader::SolidColor(stop_color(start, opacity))))
        }
    }
}

/// A rectangle path with round corners. The radius shrinks to fit.
fn rounded_rect(x: f32, y: f32, width: f32, height: f32, radius: f32) -> Option<Path> {
    let radius = radius.min(width / 2.0).min(height / 2.0).max(0.0);
    if radius <= 0.0 {
        return tiny_skia::Rect::from_xywh(x, y, width, height).map(PathBuilder::from_rect);
    }
    let (right, bottom) = (x + width, y + height);
    let k = radius * KAPPA;
    let mut builder = PathBuilder::new();
    builder.move_to(x + radius, y);
    builder.line_to(right - radius, y);
    builder.cubic_to(
        right - radius + k,
        y,
        right,
        y + radius - k,
        right,
        y + radius,
    );
    builder.line_to(right, bottom - radius);
    builder.cubic_to(
        right,
        bottom - radius + k,
        right - radius + k,
        bottom,
        right - radius,
        bottom,
    );
    builder.line_to(x + radius, bottom);
    builder.cubic_to(
        x + radius - k,
        bottom,
        x,
        bottom - radius + k,
        x,
        bottom - radius,
    );
    builder.line_to(x, y + radius);
    builder.cubic_to(x, y + radius - k, x + radius - k, y, x + radius, y);
    builder.close();
    builder.finish()
}

/// Encodes the image as PNG with straight alpha.
pub fn to_png(pixmap: &Pixmap) -> Vec<u8> {
    let image = image::RgbaImage::from_raw(
        pixmap.width(),
        pixmap.height(),
        to_rgba_unpremultiplied(pixmap),
    )
    .expect("buffer matches the image size");
    let mut png = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .expect("PNG encoding into memory");
    png
}

/// The left or right half of the image, for split screen media.
pub fn crop_half(pixmap: &Pixmap, right: bool) -> Pixmap {
    let half = (pixmap.width() / 2).max(1);
    let x = if right { pixmap.width() - half } else { 0 };
    IntRect::from_xywh(x as i32, 0, half, pixmap.height())
        .and_then(|rect| pixmap.clone_rect(rect))
        .expect("half of a non-empty pixmap")
}

/// RGBA bytes with straight alpha, as egui and PNG expect.
pub fn to_rgba_unpremultiplied(pixmap: &Pixmap) -> Vec<u8> {
    pixmap
        .pixels()
        .iter()
        .flat_map(|pixel| {
            let color = pixel.demultiply();
            [color.red(), color.green(), color.blue(), color.alpha()]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::model::{Anchor, Fill, Outline, Rect, Rgb, ShapeElement, ShapeKind, Stop};

    const RED: u32 = 0xFF0000;
    const GREEN: u32 = 0x00FF00;
    const BLUE: u32 = 0x0000FF;

    fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    fn solid(color: u32) -> Fill {
        Fill::Solid {
            color: Rgb(color),
            opacity: 100,
        }
    }

    fn stop(color: u32, position: u8, opacity: u8) -> Stop {
        Stop {
            color: Rgb(color),
            position,
            opacity,
        }
    }

    fn shape(kind: ShapeKind, fill: Fill, rect: Rect) -> ShapeElement {
        ShapeElement {
            id: 1,
            rect,
            opacity: 100,
            kind,
            fill,
            outline: Outline {
                width: 0,
                color: Rgb(0),
            },
        }
    }

    /// Unpremultiplied RGBA of one pixel.
    fn pixel(pixmap: &tiny_skia::Pixmap, x: u32, y: u32) -> [u8; 4] {
        let color = pixmap.pixel(x, y).unwrap().demultiply();
        [color.red(), color.green(), color.blue(), color.alpha()]
    }

    fn near(actual: [u8; 4], expected: [u8; 4], tolerance: u8) -> bool {
        actual
            .iter()
            .zip(expected)
            .all(|(actual, expected)| actual.abs_diff(expected) <= tolerance)
    }

    #[test]
    fn solid_rectangle_fills_rect() {
        let shapes = [shape(
            ShapeKind::Rectangle { corner_radius: 0 },
            solid(RED),
            rect(20, 20, 100, 60),
        )];
        let pixmap = render(&shapes, 200, 100);
        assert_eq!((pixmap.width(), pixmap.height()), (200, 100));
        assert_eq!(pixel(&pixmap, 50, 50), [255, 0, 0, 255]);
        assert_eq!(pixel(&pixmap, 5, 5)[3], 0);
        assert_eq!(pixel(&pixmap, 125, 50)[3], 0);
    }

    #[test]
    fn corner_radius_clears_corner() {
        let shapes = [shape(
            ShapeKind::Rectangle { corner_radius: 40 },
            solid(RED),
            rect(20, 20, 100, 60),
        )];
        let pixmap = render(&shapes, 200, 100);
        assert_eq!(pixel(&pixmap, 22, 22)[3], 0);
        assert_eq!(pixel(&pixmap, 70, 50), [255, 0, 0, 255]);
    }

    #[test]
    fn linear_gradient_ends() {
        let shapes = [shape(
            ShapeKind::Rectangle { corner_radius: 0 },
            Fill::Linear {
                start: stop(RED, 0, 100),
                end: stop(BLUE, 100, 100),
                angle: 0,
            },
            rect(0, 0, 200, 100),
        )];
        let pixmap = render(&shapes, 200, 100);
        let left = pixel(&pixmap, 1, 50);
        let right = pixel(&pixmap, 198, 50);
        assert!(left[0] > 240 && left[2] < 15, "left {left:?}");
        assert!(right[2] > 240 && right[0] < 15, "right {right:?}");
    }

    #[test]
    fn linear_gradient_angle_90_is_vertical() {
        let shapes = [shape(
            ShapeKind::Rectangle { corner_radius: 0 },
            Fill::Linear {
                start: stop(RED, 0, 100),
                end: stop(BLUE, 100, 100),
                angle: 90,
            },
            rect(0, 0, 200, 100),
        )];
        let pixmap = render(&shapes, 200, 100);
        let top = pixel(&pixmap, 100, 1);
        let bottom = pixel(&pixmap, 100, 98);
        assert!(top[0] > 240 && top[2] < 15, "top {top:?}");
        assert!(bottom[2] > 240 && bottom[0] < 15, "bottom {bottom:?}");
        // Same color across a row.
        assert!(near(pixel(&pixmap, 10, 50), pixel(&pixmap, 190, 50), 2));
    }

    #[test]
    fn stop_positions_move_the_gradient() {
        let shapes = [shape(
            ShapeKind::Rectangle { corner_radius: 0 },
            Fill::Linear {
                start: stop(RED, 50, 100),
                end: stop(BLUE, 100, 100),
                angle: 0,
            },
            rect(0, 0, 200, 100),
        )];
        let pixmap = render(&shapes, 200, 100);
        // Before the start stop the start color is pure.
        assert!(near(pixel(&pixmap, 60, 50), [255, 0, 0, 255], 2));
    }

    #[test]
    fn radial_center_anchor() {
        let shapes = [shape(
            ShapeKind::Rectangle { corner_radius: 0 },
            Fill::Radial {
                start: stop(0xFFFFFF, 0, 100),
                end: stop(0x000000, 100, 100),
                center: Anchor::Center,
            },
            rect(0, 0, 200, 100),
        )];
        let pixmap = render(&shapes, 200, 100);
        assert!(near(pixel(&pixmap, 100, 50), [255, 255, 255, 255], 8));
        let corner = pixel(&pixmap, 0, 0);
        assert!(corner[0] < 20, "corner {corner:?}");
    }

    #[test]
    fn radial_corner_anchor() {
        let shapes = [shape(
            ShapeKind::Rectangle { corner_radius: 0 },
            Fill::Radial {
                start: stop(0xFFFFFF, 0, 100),
                end: stop(0x000000, 100, 100),
                center: Anchor::BottomRight,
            },
            rect(0, 0, 200, 100),
        )];
        let pixmap = render(&shapes, 200, 100);
        assert!(pixel(&pixmap, 198, 98)[0] > 240);
        assert!(pixel(&pixmap, 1, 1)[0] < 20);
    }

    #[test]
    fn stop_opacity_and_shape_opacity_multiply() {
        let mut half = shape(
            ShapeKind::Rectangle { corner_radius: 0 },
            Fill::Linear {
                start: stop(RED, 0, 50),
                end: stop(RED, 100, 50),
                angle: 0,
            },
            rect(0, 0, 200, 100),
        );
        half.opacity = 50;
        let pixmap = render(&[half], 200, 100);
        let alpha = pixel(&pixmap, 100, 50)[3];
        assert!(alpha.abs_diff(64) <= 3, "alpha {alpha}");
    }

    #[test]
    fn solid_opacity_applies() {
        let pixmap = render(
            &[shape(
                ShapeKind::Rectangle { corner_radius: 0 },
                Fill::Solid {
                    color: Rgb(RED),
                    opacity: 25,
                },
                rect(0, 0, 200, 100),
            )],
            200,
            100,
        );
        assert!(pixel(&pixmap, 100, 50)[3].abs_diff(64) <= 3);
    }

    #[test]
    fn ellipse_corner_is_transparent() {
        let pixmap = render(
            &[shape(
                ShapeKind::Ellipse,
                solid(GREEN),
                rect(20, 20, 100, 60),
            )],
            200,
            100,
        );
        assert_eq!(pixel(&pixmap, 21, 21)[3], 0);
        assert_eq!(pixel(&pixmap, 70, 50), [0, 255, 0, 255]);
    }

    #[test]
    fn line_has_thickness() {
        let pixmap = render(
            &[shape(
                ShapeKind::Line { thickness: 6 },
                solid(BLUE),
                rect(10, 50, 180, 10),
            )],
            200,
            100,
        );
        for y in 47..=52 {
            assert_eq!(pixel(&pixmap, 100, y), [0, 0, 255, 255], "row {y}");
        }
        assert_eq!(pixel(&pixmap, 100, 45)[3], 0);
        assert_eq!(pixel(&pixmap, 100, 54)[3], 0);
        assert_eq!(pixel(&pixmap, 5, 50)[3], 0);
    }

    #[test]
    fn outline_draws_on_edge() {
        let mut framed = shape(
            ShapeKind::Rectangle { corner_radius: 0 },
            Fill::None,
            rect(20, 20, 100, 60),
        );
        framed.outline = Outline {
            width: 4,
            color: Rgb(GREEN),
        };
        let pixmap = render(&[framed], 200, 100);
        assert_eq!(pixel(&pixmap, 20, 50), [0, 255, 0, 255]);
        assert_eq!(pixel(&pixmap, 70, 50)[3], 0);
    }

    #[test]
    fn z_order_follows_slice() {
        let shapes = [
            shape(
                ShapeKind::Rectangle { corner_radius: 0 },
                solid(RED),
                rect(0, 0, 120, 100),
            ),
            shape(
                ShapeKind::Rectangle { corner_radius: 0 },
                solid(BLUE),
                rect(80, 0, 120, 100),
            ),
        ];
        let pixmap = render(&shapes, 200, 100);
        assert_eq!(pixel(&pixmap, 100, 50), [0, 0, 255, 255]);
        assert_eq!(pixel(&pixmap, 40, 50), [255, 0, 0, 255]);
    }

    #[test]
    fn render_scaled_matches_full_size() {
        let shapes = [
            shape(
                ShapeKind::Rectangle { corner_radius: 60 },
                solid(RED),
                rect(400, 200, 800, 400),
            ),
            shape(ShapeKind::Ellipse, solid(GREEN), rect(1400, 300, 400, 400)),
        ];
        let full = render(&shapes, 2240, 1080);
        let small = render_scaled(&shapes, (2240, 1080), (224, 108));
        assert_eq!((small.width(), small.height()), (224, 108));
        for (x, y) in [(80, 40), (160, 50), (10, 10)] {
            assert!(
                near(pixel(&small, x, y), pixel(&full, x * 10 + 5, y * 10 + 5), 8),
                "({x}, {y})"
            );
        }
    }

    #[test]
    fn crop_half_sizes() {
        let shapes = [shape(
            ShapeKind::Rectangle { corner_radius: 0 },
            solid(RED),
            rect(1120, 0, 1120, 1080),
        )];
        let full = render(&shapes, 2240, 1080);
        let left = crop_half(&full, false);
        let right = crop_half(&full, true);
        assert_eq!((left.width(), left.height()), (1120, 1080));
        assert_eq!((right.width(), right.height()), (1120, 1080));
        assert_eq!(pixel(&left, 10, 10)[3], 0);
        assert_eq!(pixel(&right, 10, 10), [255, 0, 0, 255]);
    }

    #[test]
    fn png_round_trip() {
        let pixmap = render(
            &[shape(ShapeKind::Ellipse, solid(GREEN), rect(0, 0, 50, 50))],
            64,
            32,
        );
        let png = to_png(&pixmap);
        let image = image::load_from_memory(&png).unwrap().to_rgba8();
        assert_eq!(image.dimensions(), (64, 32));
        assert_eq!(image.get_pixel(25, 25).0, [0, 255, 0, 255]);
    }

    #[test]
    fn rgba_is_unpremultiplied() {
        let pixmap = render(
            &[shape(
                ShapeKind::Rectangle { corner_radius: 0 },
                Fill::Solid {
                    color: Rgb(RED),
                    opacity: 50,
                },
                rect(0, 0, 4, 4),
            )],
            4,
            4,
        );
        let rgba = to_rgba_unpremultiplied(&pixmap);
        assert_eq!(rgba.len(), 64);
        assert_eq!(rgba[0], 255);
        assert!(rgba[3].abs_diff(128) <= 1);
    }

    #[test]
    fn empty_shapes_are_transparent() {
        let pixmap = render(&[], 10, 10);
        assert!(pixmap.pixels().iter().all(|pixel| pixel.alpha() == 0));
    }
}
