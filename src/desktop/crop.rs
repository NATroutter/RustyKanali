use std::io::Cursor;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};

use eframe::egui::{
    self, Align, Align2, Color32, CursorIcon, FontId, Pos2, Rect, RichText, Sense, Stroke,
    StrokeKind, TextureHandle, Vec2, pos2, vec2,
};

use crate::playback::{
    media::{self, Target},
    render::{Clip, Crop, Framing, Orientation, Preview},
};

/// Loads the frame at a time in seconds. Runs on a worker thread.
pub type FrameSource = Arc<dyn Fn(f64) -> Result<image::RgbaImage, String> + Send + Sync>;

/// Shortest clip the trim control allows, in seconds.
const MIN_CLIP: f64 = 0.1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TrimHandle {
    Start,
    End,
}

/// A frame being loaded for the trim control.
struct FrameRequest {
    handle: TrimHandle,
    result: mpsc::Receiver<Result<image::RgbaImage, String>>,
}

use super::{
    app::view::{ACCENT, BORDER, INSET, MUTED, TEXT, editor_modal, primary, segmented},
    cache::Recent,
    system_info::widgets::{Icon, icon_button},
};

#[derive(Clone)]
pub struct Source {
    pub recent: Recent,
    pub path: PathBuf,
    pub framing: Framing,
    /// The turn and mirror, applied before the framing.
    pub orientation: Orientation,
    pub clip: Clip,
}

pub struct Editor {
    path: PathBuf,
    target: Target,
    /// The first frame that plays, turned and mirrored as it will play. The
    /// thumbnail shows it.
    preview: Preview,
    /// The frame on screen when it is not `preview.image`, turned too.
    shown: Option<image::RgbaImage>,
    /// `preview.image` and `shown` as the media has them, before the turn.
    original: image::RgbaImage,
    original_shown: Option<image::RgbaImage>,
    orientation: Orientation,
    texture: TextureHandle,
    /// Start and end in seconds, for videos and GIFs with a known length.
    trim: Option<(f64, f64)>,
    trim_drag: Option<TrimHandle>,
    frames: Option<FrameSource>,
    frame_request: Option<FrameRequest>,
    /// The newest frame asked for while another one was loading.
    queued_frame: Option<(TrimHandle, f64)>,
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
        let trim = preview
            .duration
            .filter(|duration| preview.animated && *duration > MIN_CLIP)
            .map(|duration| (0.0, duration));
        Self {
            path,
            target,
            original: preview.image.clone(),
            original_shown: None,
            orientation: Orientation::default(),
            preview,
            shown: None,
            texture,
            trim,
            trim_drag: None,
            frames: None,
            frame_request: None,
            queued_frame: None,
            crop,
            fit: false,
            background,
            picking: false,
            drag: None,
        }
    }

    /// Lets the trim control show the frame at each handle.
    pub fn with_frames(mut self, frames: FrameSource) -> Self {
        self.frames = Some(frames);
        self
    }

    fn request_frame(&mut self, ctx: &egui::Context, handle: TrimHandle, at: f64) {
        let Some(frames) = self.frames.clone() else {
            return;
        };
        if self.frame_request.is_some() {
            self.queued_frame = Some((handle, at));
            return;
        }
        let (send, result) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = send.send(frames(at));
            ctx.request_repaint();
        });
        self.frame_request = Some(FrameRequest { handle, result });
    }

    /// Shows a frame that finished loading and starts the queued request.
    fn receive_frame(&mut self, ctx: &egui::Context) {
        let Some(request) = &self.frame_request else {
            return;
        };
        let handle = request.handle;
        let result = match request.result.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err("The frame loader stopped.".into()),
        };
        self.frame_request = None;
        match result {
            Ok(image) if image.dimensions() == self.original.dimensions() => {
                let turned = self.orientation.apply(&image);
                self.show_image(&turned);
                if handle == TrimHandle::Start {
                    self.original = image;
                    self.preview.image = turned;
                    self.original_shown = None;
                    self.shown = None;
                } else {
                    self.original_shown = Some(image);
                    self.shown = Some(turned);
                }
            }
            Ok(_) => log::warn!("A trim frame had another size than the preview."),
            Err(error) => log::warn!("Could not load a trim frame. {error}"),
        }
        if let Some((handle, at)) = self.queued_frame.take() {
            self.request_frame(ctx, handle, at);
        }
    }

    fn show_image(&mut self, image: &image::RgbaImage) {
        self.texture.set(
            egui::ColorImage::from_rgba_unmultiplied(
                [image.width() as usize, image.height() as usize],
                image,
            ),
            egui::TextureOptions::LINEAR,
        );
    }

    /// Turns or mirrors the media. A turn swaps the sides, so the crop area
    /// starts over. A mirror moves the crop area with the picture.
    fn reorient(&mut self, next: Orientation) {
        let previous = self.orientation;
        self.orientation = next;
        self.preview.image = next.apply(&self.original);
        self.shown = self.original_shown.as_ref().map(|image| next.apply(image));
        let displayed = self
            .shown
            .clone()
            .unwrap_or_else(|| self.preview.image.clone());
        self.show_image(&displayed);
        if next.swaps_sides() != previous.swaps_sides() {
            self.crop = centered_crop(
                self.texture.aspect_ratio(),
                self.target.width() as f32 / self.target.height() as f32,
            );
        } else if next == previous.flip_horizontal() {
            self.crop = Rect::from_x_y_ranges(
                1.0 - self.crop.right()..=1.0 - self.crop.left(),
                self.crop.y_range(),
            );
        } else if next == previous.flip_vertical() {
            self.crop = Rect::from_x_y_ranges(
                self.crop.x_range(),
                1.0 - self.crop.bottom()..=1.0 - self.crop.top(),
            );
        }
    }

    /// Rotate and flip buttons. Returns the orientation they asked for.
    fn orientation_buttons(&self, ui: &mut egui::Ui) -> Option<Orientation> {
        let current = self.orientation;
        let mut next = None;
        ui.spacing_mut().item_spacing.x = 2.0;
        for (icon, tip, change) in [
            (
                Icon::RotateLeft,
                "Rotate left",
                Orientation::rotate_left as fn(Orientation) -> Orientation,
            ),
            (Icon::RotateRight, "Rotate right", Orientation::rotate_right),
            (
                Icon::FlipHorizontal,
                "Flip horizontally",
                Orientation::flip_horizontal,
            ),
            (
                Icon::FlipVertical,
                "Flip vertically",
                Orientation::flip_vertical,
            ),
        ] {
            if icon_button(ui, icon, tip, true, 30.0).clicked() {
                next = Some(change(current));
            }
        }
        next
    }

    pub fn show(&mut self, ctx: &egui::Context) -> Option<Option<Source>> {
        self.receive_frame(ctx);
        // Escape leaves color picking before it can close the editor.
        if self.picking
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.picking = false;
        }
        let modal = editor_modal("crop-editor").show(ctx, |ui| {
            let viewport = ctx.content_rect().size();
            let trim_height = if self.trim.is_some() { 40.0 } else { 0.0 };
            let available = vec2(
                (viewport.x - 102.0).clamp(320.0, 780.0),
                (viewport.y - 232.0 - trim_height).clamp(120.0, 440.0),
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
                ui.add_space(10.0);
                if let Some(next) = self.orientation_buttons(ui) {
                    self.reorient(next);
                }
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
            if self.trim.is_some() {
                ui.add_space(4.0);
                self.trim_controls(ui);
            }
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

    /// A timeline with handles for the start and the end of the clip.
    fn trim_controls(&mut self, ui: &mut egui::Ui) {
        let (Some((start, end)), Some(total)) = (self.trim, self.preview.duration) else {
            return;
        };
        let summary = format!("{} – {} · {}", clock(start), clock(end), clock(end - start));
        ui.horizontal(|ui| {
            ui.label(RichText::new("Trim").color(MUTED));
            let track_width = (ui.available_width() - 190.0).max(120.0);
            let (rect, response) =
                ui.allocate_exact_size(vec2(track_width, 30.0), Sense::click_and_drag());
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Slider, true, format!("Trim {summary}"))
            });
            let track = rect.shrink2(vec2(7.0, 0.0));
            let x_at = |time: f64| track.left() + (time / total) as f32 * track.width();
            let time_at =
                |x: f32| f64::from(((x - track.left()) / track.width()).clamp(0.0, 1.0)) * total;
            if let Some(pointer) = response.interact_pointer_pos() {
                if response.drag_started() || response.clicked() {
                    // A drag starts after the pointer moved, so pick the handle
                    // nearest to where the press began.
                    let origin = ui
                        .input(|input| input.pointer.press_origin())
                        .unwrap_or(pointer);
                    let to_start = (origin.x - x_at(start)).abs();
                    let to_end = (origin.x - x_at(end)).abs();
                    // When both handles meet, the side of the pointer decides.
                    self.trim_drag = Some(
                        if to_start < to_end || (to_start == to_end && origin.x < x_at(start)) {
                            TrimHandle::Start
                        } else {
                            TrimHandle::End
                        },
                    );
                }
                if let Some(handle) = self.trim_drag {
                    let time = time_at(pointer.x);
                    let (start, end) = match handle {
                        TrimHandle::Start => (time.min(end - MIN_CLIP).max(0.0), end),
                        TrimHandle::End => (start, time.max(start + MIN_CLIP).min(total)),
                    };
                    if self.trim != Some((start, end)) {
                        self.trim = Some((start, end));
                        let at = if handle == TrimHandle::Start {
                            start
                        } else {
                            // The last frame starts just before the end.
                            (end - 0.05).max(start)
                        };
                        self.request_frame(ui.ctx(), handle, at);
                    }
                }
            }
            if response.drag_stopped() || response.clicked() {
                self.trim_drag = None;
            }
            if response.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
            }

            let (start, end) = self.trim.unwrap_or((start, end));
            let painter = ui.painter();
            let middle = track.center().y;
            painter.line_segment(
                [pos2(track.left(), middle), pos2(track.right(), middle)],
                Stroke::new(4.0_f32, BORDER),
            );
            painter.line_segment(
                [pos2(x_at(start), middle), pos2(x_at(end), middle)],
                Stroke::new(4.0_f32, ACCENT),
            );
            for (handle, time) in [(TrimHandle::Start, start), (TrimHandle::End, end)] {
                let knob = Rect::from_center_size(pos2(x_at(time), middle), vec2(9.0, 24.0));
                painter.rect_filled(knob, 3, TEXT);
                if self.trim_drag == Some(handle) {
                    painter.rect_stroke(knob, 3, Stroke::new(2.0_f32, ACCENT), StrokeKind::Outside);
                }
            }
            ui.label(RichText::new(&summary).monospace().size(12.0).color(MUTED));
        });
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
        let pixels = self.shown.as_ref().unwrap_or(&self.preview.image);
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
            orientation: self.orientation,
            clip: self.clip(),
        }
    }

    /// The trimmed part, or the whole media when nothing was trimmed.
    fn clip(&self) -> Clip {
        let duration = self.preview.duration;
        let (Some((start, end)), Some(total)) = (self.trim, duration) else {
            return Clip::whole(duration);
        };
        Clip {
            start: if start > 0.0005 { start } else { 0.0 },
            end: (end < total - 0.0005).then_some(end),
            duration,
        }
    }
}

/// Minutes, seconds and tenths, such as 1:05.3.
fn clock(seconds: f64) -> String {
    let tenths = (seconds.max(0.0) * 10.0).round() as u64;
    format!("{}:{:02}.{}", tenths / 600, tenths / 10 % 60, tenths % 10)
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

/// A PNG of the media as it will appear on the display, at most 640 × 320.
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
    // Previews are opaque, so RGB keeps the PNG smaller than RGBA.
    let image = image::DynamicImage::ImageRgb8(
        image::DynamicImage::ImageRgba8(image)
            .thumbnail(WIDTH, HEIGHT)
            .into_rgb8(),
    );
    let mut png = Cursor::new(Vec::new());
    if image.write_to(&mut png, image::ImageFormat::Png).is_err() {
        return Arc::from([]);
    }
    png.into_inner().into()
}
