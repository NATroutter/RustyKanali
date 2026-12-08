use std::io::Cursor;
use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui::{
    self, Align, Align2, Color32, CursorIcon, FontId, Pos2, Rect, RichText, Sense, Stroke,
    StrokeKind, TextureHandle, Vec2, pos2, vec2,
};

use crate::playback::{
    media::{self, Target},
    render::{Crop, Framing, Preview},
};

use super::{
    app::view::{ACCENT, BORDER, INSET, MUTED, TEXT, editor_modal, primary, segmented},
    cache::Recent,
};

#[derive(Clone)]
pub struct Source {
    pub recent: Recent,
    pub path: PathBuf,
    pub framing: Framing,
    pub duration: Option<f64>,
}

pub struct Editor {
    path: PathBuf,
    target: Target,
    preview: Preview,
    texture: TextureHandle,
    crop: Rect,
    fit: bool,
    /// Fills the frame around the media in Fit to frame mode.
    background: [u8; 3],
    /// The next click on the image picks the background color.
    picking: bool,
    drag: Option<(Rect, Option<usize>)>,
}

impl Editor {
    pub fn new(
        ctx: &egui::Context,
        path: PathBuf,
        target: Target,
        preview: Preview,
        background: [u8; 3],
    ) -> Self {
        let texture = ctx.load_texture(
            "crop-preview",
            egui::ColorImage::from_rgba_unmultiplied(
                [
                    preview.image.width() as usize,
                    preview.image.height() as usize,
                ],
                &preview.image,
            ),
            egui::TextureOptions::LINEAR,
        );
        let crop = centered_crop(
            texture.aspect_ratio(),
            target.width() as f32 / target.height() as f32,
        );
        Self {
            path,
            target,
            preview,
            texture,
            crop,
            fit: false,
            background,
            picking: false,
            drag: None,
        }
    }

    pub fn show(&mut self, ctx: &egui::Context) -> Option<Option<Source>> {
        // Escape leaves color picking before it can close the editor.
        if self.picking
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.picking = false;
        }
        let modal = editor_modal("crop-editor").show(ctx, |ui| {
            let viewport = ctx.content_rect().size();
            let available = vec2(
                (viewport.x - 102.0).clamp(320.0, 780.0),
                (viewport.y - 232.0).clamp(120.0, 440.0),
            );
            ui.set_width(available.x);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Crop media").size(24.0).strong());
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    let (badge, _) = ui.allocate_exact_size(vec2(112.0, 26.0), Sense::hover());
                    ui.painter().rect_filled(badge, 6, INSET);
                    ui.painter().rect_stroke(
                        badge,
                        6,
                        Stroke::new(1.0_f32, BORDER),
                        StrokeKind::Inside,
                    );
                    ui.painter().text(
                        badge.center(),
                        Align2::CENTER_CENTER,
                        format!("{} × {}", self.target.width(), self.target.height()),
                        FontId::monospace(12.0),
                        MUTED,
                    );
                });
            });
            let name = self
                .path
                .file_name()
                .unwrap_or(self.path.as_os_str())
                .to_string_lossy();
            ui.add(egui::Label::new(RichText::new(name.as_ref()).color(MUTED)).truncate())
                .on_hover_text(name.as_ref());
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                segmented(ui, 224.0, ["Crop to fill", "Fit to frame"], &mut self.fit);
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    if self.fit {
                        self.background_controls(ui);
                    } else if ui.button("Reset crop").clicked() {
                        self.crop = centered_crop(
                            self.texture.aspect_ratio(),
                            self.target.width() as f32 / self.target.height() as f32,
                        );
                    }
                });
            });
            self.canvas(ui, available);
            ui.add_space(2.0);
            ui.allocate_ui_with_layout(
                vec2(available.x, 36.0),
                egui::Layout::right_to_left(Align::Center),
                |ui| {
                    if ui.add(primary("Done").min_size(vec2(92.0, 36.0))).clicked() {
                        return Some(Some(self.source()));
                    }
                    if ui.button("Cancel").clicked() {
                        return Some(None);
                    }
                    let hint = if !self.fit {
                        Some("Drag to move · Drag a corner to resize")
                    } else if self.picking {
                        Some("Click the image to pick its color · Esc to cancel")
                    } else {
                        None
                    };
                    if let Some(hint) = hint {
                        ui.with_layout(egui::Layout::left_to_right(Align::Center), |ui| {
                            ui.label(RichText::new(hint).size(12.0).color(MUTED));
                        });
                    }
                    None
                },
            )
            .inner
        });
        if modal.should_close() {
            Some(None)
        } else {
            modal.inner
        }
    }

    fn canvas(&mut self, ui: &mut egui::Ui, available: Vec2) {
        let (canvas, _) = ui.allocate_exact_size(available, Sense::hover());
        let painter = ui.painter_at(canvas);
        painter.rect_filled(canvas, 10, INSET);
        painter.rect_stroke(canvas, 10, Stroke::new(1.0_f32, BORDER), StrokeKind::Inside);
        let bounds = canvas.shrink(14.0);
        let image_area = if self.fit {
            let frame = fit_inside(
                bounds,
                self.target.width() as f32 / self.target.height() as f32,
            );
            painter.rect_filled(frame, 4, rgb(self.background));
            painter.rect_stroke(
                frame.expand(0.5),
                4,
                Stroke::new(1.0_f32, BORDER),
                StrokeKind::Outside,
            );
            frame
        } else {
            bounds
        };
        let image = fit_inside(image_area, self.texture.aspect_ratio());
        painter.image(self.texture.id(), image, UNIT_RECT, Color32::WHITE);
        if self.fit {
            self.pick_color(ui, canvas, image);
            return;
        }

        let response = ui.interact(canvas, ui.id().with("crop-drag"), Sense::drag());
        let to_screen = |rect: Rect| {
            Rect::from_min_max(
                image.min + rect.min.to_vec2() * image.size(),
                image.min + rect.max.to_vec2() * image.size(),
            )
        };
        let crop = to_screen(self.crop);
        let handle_at = |point: Pos2| {
            corners(crop)
                .iter()
                .position(|corner| corner.distance(point) <= 13.0)
        };
        if let Some(point) = response.hover_pos() {
            let cursor = match handle_at(point) {
                Some(0 | 2) => CursorIcon::ResizeNwSe,
                Some(_) => CursorIcon::ResizeNeSw,
                None if crop.contains(point) => CursorIcon::Move,
                None => CursorIcon::Default,
            };
            ui.ctx().set_cursor_icon(cursor);
        }
        if response.drag_started()
            && let Some(origin) = ui.input(|input| input.pointer.press_origin())
        {
            let handle = handle_at(origin);
            self.drag = (handle.is_some() || crop.contains(origin)).then_some((crop, handle));
        }
        if let (Some((initial, handle)), Some(delta)) = (self.drag, response.total_drag_delta()) {
            let updated = match handle {
                Some(index) => resize(image, initial, index, delta),
                None => {
                    let delta = delta.clamp(image.min - initial.min, image.max - initial.max);
                    initial.translate(delta)
                }
            };
            let normalize = |point: Pos2| ((point - image.min) / image.size()).to_pos2();
            self.crop = Rect::from_min_max(normalize(updated.min), normalize(updated.max));
        }
        if response.drag_stopped() {
            self.drag = None;
        }

        let crop = to_screen(self.crop);
        let shade = Color32::from_black_alpha(168);
        for area in [
            Rect::from_min_max(image.min, pos2(image.right(), crop.top())),
            Rect::from_min_max(pos2(image.left(), crop.bottom()), image.max),
            Rect::from_min_max(
                pos2(image.left(), crop.top()),
                pos2(crop.left(), crop.bottom()),
            ),
            Rect::from_min_max(
                pos2(crop.right(), crop.top()),
                pos2(image.right(), crop.bottom()),
            ),
        ] {
            painter.rect_filled(area, 0, shade);
        }
        painter.rect_stroke(
            crop,
            0,
            Stroke::new(1.0_f32, Color32::from_white_alpha(175)),
            StrokeKind::Inside,
        );
        for fraction in [1.0 / 3.0, 2.0 / 3.0] {
            let line = Stroke::new(1.0_f32, Color32::from_white_alpha(62));
            painter.vline(crop.left() + crop.width() * fraction, crop.y_range(), line);
            painter.hline(crop.x_range(), crop.top() + crop.height() * fraction, line);
        }
        let length = 13.0_f32.min(crop.width().min(crop.height()) / 3.0);
        for (index, corner) in corners(crop).into_iter().enumerate() {
            let dx = if index == 0 || index == 3 {
                length
            } else {
                -length
            };
            let dy = if index < 2 { length } else { -length };
            let points = [corner + vec2(dx, 0.0), corner, corner + vec2(0.0, dy)];
            painter.add(egui::Shape::line(
                points.to_vec(),
                Stroke::new(5.5_f32, Color32::from_black_alpha(165)),
            ));
            let color = if response.dragged() { ACCENT } else { TEXT };
            painter.add(egui::Shape::line(
                points.to_vec(),
                Stroke::new(2.5_f32, color),
            ));
        }
    }

    fn background_controls(&mut self, ui: &mut egui::Ui) {
        ui.toggle_value(&mut self.picking, "Pick from image")
            .on_hover_text("Click a spot in the image to use its color as the background");
        if egui::color_picker::color_edit_button_srgb(ui, &mut self.background).changed() {
            self.picking = false;
        }
        ui.label(RichText::new("Background").color(MUTED));
    }

    /// While picking, shows the color under the pointer and takes it as the
    /// background on click.
    fn pick_color(&mut self, ui: &mut egui::Ui, canvas: Rect, image: Rect) {
        if !self.picking {
            return;
        }
        let response = ui.interact(canvas, ui.id().with("color-pick"), Sense::click());
        let Some(point) = response.hover_pos().filter(|point| image.contains(*point)) else {
            return;
        };
        ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
        let color = self.sample(image, point);
        let mut swatch = Rect::from_min_size(point + vec2(16.0, 16.0), vec2(30.0, 30.0));
        if swatch.right() > canvas.right() {
            swatch = swatch.translate(vec2(-62.0, 0.0));
        }
        if swatch.bottom() > canvas.bottom() {
            swatch = swatch.translate(vec2(0.0, -62.0));
        }
        let painter = ui.painter_at(canvas);
        painter.rect_filled(swatch, 6, rgb(color));
        painter.rect_stroke(swatch, 6, Stroke::new(2.0_f32, TEXT), StrokeKind::Outside);
        if response.clicked() {
            self.background = color;
            self.picking = false;
        }
    }

    /// The preview pixel under `point`, which lies inside the drawn `image`.
    fn sample(&self, image: Rect, point: Pos2) -> [u8; 3] {
        let pixels = &self.preview.image;
        let at = (point - image.min) / image.size();
        let coordinate = |fraction: f32, size: u32| ((fraction * size as f32) as u32).min(size - 1);
        let [red, green, blue, _] = pixels
            .get_pixel(
                coordinate(at.x, pixels.width()),
                coordinate(at.y, pixels.height()),
            )
            .0;
        [red, green, blue]
    }

    fn source(&self) -> Source {
        let quantize = |value: f32| (value.clamp(0.0, 1.0) * Crop::UNITS as f32).round() as u32;
        let framing = if self.fit {
            Framing::Fit {
                background: self.background,
            }
        } else {
            let left = quantize(self.crop.left()).min(Crop::UNITS - 1);
            let top = quantize(self.crop.top()).min(Crop::UNITS - 1);
            Framing::Crop(Crop {
                left,
                top,
                right: quantize(self.crop.right()).max(left + 1),
                bottom: quantize(self.crop.bottom()).max(top + 1),
            })
        };
        let name = self
            .path
            .file_name()
            .unwrap_or(self.path.as_os_str())
            .to_string_lossy()
            .into_owned();
        Source {
            recent: Recent {
                id: media::new_id(),
                name,
                target: self.target,
                thumbnail: thumbnail(&self.preview, framing, self.target),
            },
            path: self.path.clone(),
            framing,
            duration: self.preview.duration,
        }
    }
}

const UNIT_RECT: Rect = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));

fn rgb([red, green, blue]: [u8; 3]) -> Color32 {
    Color32::from_rgb(red, green, blue)
}

fn fit_inside(bounds: Rect, aspect: f32) -> Rect {
    let width = bounds.width().min(bounds.height() * aspect);
    Rect::from_center_size(bounds.center(), vec2(width, width / aspect))
}

fn centered_crop(source: f32, target: f32) -> Rect {
    Rect::from_center_size(
        pos2(0.5, 0.5),
        vec2((target / source).min(1.0), (source / target).min(1.0)),
    )
}

fn corners(rect: Rect) -> [Pos2; 4] {
    [
        rect.left_top(),
        rect.right_top(),
        rect.right_bottom(),
        rect.left_bottom(),
    ]
}

fn resize(bounds: Rect, crop: Rect, index: usize, delta: Vec2) -> Rect {
    let handles = corners(crop);
    let anchor = handles[(index + 2) % 4];
    let diagonal = handles[index] - anchor;
    let limit = corners(bounds)[index] - anchor;
    let max = (limit.x / diagonal.x).min(limit.y / diagonal.y).max(1.0);
    let min = (20.0 / crop.width().min(crop.height())).min(1.0);
    let scale = (1.0 + delta.dot(diagonal) / diagonal.length_sq()).clamp(min, max);
    Rect::from_two_pos(anchor, anchor + diagonal * scale)
}

/// A PNG of the media as it will appear on the display, at most 320 × 160.
fn thumbnail(preview: &Preview, framing: Framing, target: Target) -> Arc<[u8]> {
    // Large enough for the tallest playback slot without upscaling.
    const WIDTH: u32 = 640;
    const HEIGHT: u32 = 320;
    let image = &preview.image;
    let image = match framing {
        Framing::Crop(crop) => {
            let pixel =
                |coord, size| (u64::from(coord) * u64::from(size) / u64::from(Crop::UNITS)) as u32;
            let x = pixel(crop.left, image.width());
            let y = pixel(crop.top, image.height());
            let width = pixel(crop.right - crop.left, image.width()).max(1);
            let height = pixel(crop.bottom - crop.top, image.height()).max(1);
            image::imageops::crop_imm(image, x, y, width, height).to_image()
        }
        Framing::Fit {
            background: [red, green, blue],
        } => {
            let aspect = target.width() as f32 / target.height() as f32;
            let frame_width = (WIDTH as f32).min(HEIGHT as f32 * aspect).max(1.0);
            let mut frame = image::RgbaImage::from_pixel(
                frame_width as u32,
                (frame_width / aspect).max(1.0) as u32,
                image::Rgba([red, green, blue, 255]),
            );
            let media = image::DynamicImage::ImageRgba8(image.clone())
                .resize(
                    frame.width(),
                    frame.height(),
                    image::imageops::FilterType::Triangle,
                )
                .into_rgba8();
            let x = (frame.width() - media.width()) / 2;
            let y = (frame.height() - media.height()) / 2;
            image::imageops::overlay(&mut frame, &media, x.into(), y.into());
            frame
        }
    };
    let image = image::DynamicImage::ImageRgba8(image).thumbnail(WIDTH, HEIGHT);
    let mut png = Cursor::new(Vec::new());
    if image.write_to(&mut png, image::ImageFormat::Png).is_err() {
        return Arc::from([]);
    }
    png.into_inner().into()
}
