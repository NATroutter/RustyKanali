use super::*;

fn frame(toasts: &mut Toasts, ctx: &egui::Context, time: f64) {
    let _ = ctx.run(
        egui::RawInput {
            time: Some(time),
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(870.0, 620.0),
            )),
            ..Default::default()
        },
        |ctx| toasts.show(ctx),
    );
}

fn top(ctx: &egui::Context, key: u64) -> f32 {
    ctx.memory(|memory| {
        memory
            .area_rect(egui::Id::new(("notification", key)))
            .unwrap()
            .top()
    })
}

#[test]
fn notifications_slide_and_reflow_as_a_stack() {
    let ctx = egui::Context::default();
    let mut toasts = Toasts::default();
    toasts.push(Level::Success, "FFmpeg is ready.");
    frame(&mut toasts, &ctx, 0.0);
    frame(&mut toasts, &ctx, 0.4);
    let resting = top(&ctx, 0);
    assert!((resting - 14.0).abs() < 1.0);

    toasts.push(Level::Warning, "Choose an empty folder.");
    frame(&mut toasts, &ctx, 0.5);
    assert!(top(&ctx, 1) < resting);
    frame(&mut toasts, &ctx, 0.9);
    assert!((top(&ctx, 1) - resting).abs() < 1.0);
    assert!(top(&ctx, 0) > resting + 40.0);
    assert_ne!(Level::Warning.style().1, Level::Success.style().1);

    toasts.entries[0].dismissed = Some(Instant::now() - EXIT);
    frame(&mut toasts, &ctx, 1.0);
    frame(&mut toasts, &ctx, 1.4);
    assert_eq!(toasts.entries.len(), 1);
    assert!((top(&ctx, 0) - resting).abs() < 1.0);
}
