use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, RichText};

const ANIMATION: f32 = 0.26;
const EXIT: Duration = Duration::from_millis(280);

#[derive(Clone, Copy)]
pub enum Level {
    Info,
    Success,
    Warning,
    Error,
}

impl Level {
    fn style(self) -> (&'static str, Color32, Color32) {
        match self {
            Self::Info => (
                "Info",
                Color32::from_rgb(37, 55, 74),
                Color32::from_rgb(137, 190, 246),
            ),
            Self::Success => (
                "Success",
                Color32::from_rgb(32, 62, 53),
                Color32::from_rgb(118, 222, 178),
            ),
            Self::Warning => (
                "Warning",
                Color32::from_rgb(71, 55, 29),
                Color32::from_rgb(240, 195, 109),
            ),
            Self::Error => (
                "Error",
                Color32::from_rgb(75, 37, 45),
                Color32::from_rgb(242, 139, 156),
            ),
        }
    }
}

struct Toast {
    key: u64,
    level: Level,
    body: String,
    height: f32,
    started: bool,
    expires: Instant,
    dismissed: Option<Instant>,
}

#[derive(Default)]
pub struct Toasts {
    next: u64,
    entries: Vec<Toast>,
}

impl Toasts {
    pub fn push(&mut self, level: Level, body: impl Into<String>) {
        let body = body.into();
        let body = body.trim();
        if body.is_empty() {
            return;
        }
        let lifetime = Duration::from_secs(if matches!(level, Level::Error) { 9 } else { 5 });
        self.entries.insert(
            0,
            Toast {
                key: self.next,
                level,
                body: body.to_owned(),
                height: 66.0,
                started: false,
                expires: Instant::now() + lifetime,
                dismissed: None,
            },
        );
        self.next += 1;
    }

    pub fn result(&mut self, result: Result<(), impl Into<String>>, success: &str) {
        match result {
            Ok(()) => self.push(Level::Success, success),
            Err(error) => self.push(Level::Error, error),
        }
    }

    pub fn show(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        self.entries.retain(|toast| {
            toast
                .dismissed
                .is_none_or(|dismissed| now.duration_since(dismissed) < EXIT)
        });
        let viewport = ctx.content_rect();
        let width = (viewport.width() - 32.0).clamp(240.0, 480.0);
        let mut next_top = viewport.top() + 14.0;
        for toast in &mut self.entries {
            if toast.dismissed.is_none() && now >= toast.expires {
                toast.dismissed = Some(now);
            }
            let visible = toast.dismissed.is_none();
            let id = egui::Id::new(("notification", toast.key));
            let (slide, fade) = (id.with("slide"), id.with("fade"));
            let above = viewport.top() - toast.height - 16.0;
            if !toast.started {
                ctx.animate_value_with_time(slide, above, ANIMATION);
                ctx.animate_value_with_time(fade, 0.0, ANIMATION);
                toast.started = true;
            }
            let y = ctx.animate_value_with_time(
                slide,
                if visible { next_top } else { above },
                ANIMATION,
            );
            let opacity =
                ctx.animate_value_with_time(fade, if visible { 1.0 } else { 0.0 }, ANIMATION);
            let (title, background, accent) = toast.level.style();
            let area = egui::Area::new(id)
                .order(egui::Order::Foreground)
                .constrain(false)
                .interactable(visible)
                .fixed_pos(egui::pos2(viewport.center().x - width / 2.0, y))
                .show(ctx, |ui| {
                    ui.set_opacity(opacity);
                    egui::Frame::new()
                        .fill(background)
                        .corner_radius(10)
                        .inner_margin(egui::Margin::symmetric(14, 10))
                        .stroke(egui::Stroke::new(1.0_f32, accent.gamma_multiply(0.65)))
                        .show(ui, |ui| {
                            ui.set_width(width - 30.0);
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                                let close = ui
                                    .add(egui::Button::new("×").frame(false))
                                    .on_hover_text("Dismiss notification")
                                    .clicked();
                                ui.vertical(|ui| {
                                    ui.label(
                                        RichText::new(title).color(accent).strong().size(12.0),
                                    );
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&toast.body).color(Color32::WHITE),
                                        )
                                        .selectable(true),
                                    );
                                });
                                close
                            })
                            .inner
                        })
                        .inner
                });
            toast.height = area.response.rect.height().max(48.0);
            if area.inner {
                toast.dismissed = Some(now);
                ctx.request_repaint();
            }
            if visible {
                next_top += toast.height + 8.0;
                ctx.request_repaint_after(toast.expires.saturating_duration_since(now));
            } else {
                ctx.request_repaint_after(EXIT);
            }
        }
    }
}

#[cfg(test)]
#[path = "../../tests/desktop/toasts.rs"]
mod tests;
