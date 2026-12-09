//! The editor's select: a button with the current choice and a chevron, and
//! a framed list of full width rows. The list stays open while the user
//! types in a search field and closes when an option is chosen.

use std::hash::Hash;

use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontId, Id, Popup, PopupCloseBehavior, Rect, RectAlign,
    Response, RichText, ScrollArea, Sense, Shape, Stroke, StrokeKind, TextStyle, TextWrapMode, Ui,
    WidgetText, pos2, vec2,
};

use super::widgets::{CONTROL_HEIGHT, NO_DRAG};
use crate::desktop::app::view::{ACCENT, BORDER, HOVER, INSET, MUTED, SELECTED, SURFACE, TEXT};

/// Height of one option in the list.
const ROW_HEIGHT: f32 = 28.0;
/// The list scrolls beyond this height.
const LIST_HEIGHT: f32 = 320.0;
/// A list is never narrower than this, so short buttons get a usable list.
pub const MIN_LIST_WIDTH: f32 = 140.0;
/// Space around an open list: the gap to the button, the frame margin and
/// border, and a little room from the window edge.
const CHROME: f32 = 4.0 + 12.0 + 2.0 + 8.0;
/// Width of a button beside its text: the left padding, the chevron and
/// the gaps around it, as `paint_button` lays them out.
const TEXT_ROOM: f32 = 40.0;
/// Where the open list's room is kept. Only one list is open at a time.
const ROOM_ID: &str = "system-info-dropdown-room";

/// How the button looks.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Look {
    /// A filled field, like the other controls in a form.
    Field,
    /// Text and a chevron only, for a toolbar or a pill.
    Inline,
}

/// A select of `width` showing `current`. The open list is at least
/// `list_width` wide. `content` fills the open list, usually with
/// [`option`] rows inside [`list`]. Returns what `content` returned while
/// the list is open.
pub fn dropdown<R>(
    ui: &mut Ui,
    id_salt: impl Hash,
    current: impl Into<WidgetText>,
    width: f32,
    list_width: f32,
    look: Look,
    content: impl FnOnce(&mut Ui) -> R,
) -> Option<R> {
    let id = ui.make_persistent_id(id_salt);
    let (_, rect) = ui.allocate_space(vec2(width, CONTROL_HEIGHT));
    let response = ui
        .interact(rect, id, Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let open = Popup::is_id_open(ui.ctx(), Popup::default_response_id(&response));
    paint_button(ui, &response, current.into(), open, look);
    // Open toward the side with room for a full list, else the side with
    // more room. The list fits its height to that room, so a field near
    // the bottom of the window still gets a usable list.
    let screen = ui.ctx().content_rect();
    let below = screen.bottom() - rect.bottom() - CHROME;
    let above = rect.top() - screen.top() - CHROME;
    let down = below >= LIST_HEIGHT || below >= above;
    let room = if down { below } else { above };
    let sides: &[RectAlign] = if down {
        &[RectAlign::BOTTOM_START, RectAlign::BOTTOM_END]
    } else {
        &[RectAlign::TOP_START, RectAlign::TOP_END]
    };
    if open || response.clicked() {
        ui.data_mut(|data| data.insert_temp(Id::new(ROOM_ID), room));
    }
    Popup::from_toggle_button_response(&response)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .align(sides[0])
        .align_alternatives(sides)
        .width(width.max(list_width))
        .gap(4.0)
        .frame(
            egui::Frame::new()
                .fill(SURFACE)
                .stroke(Stroke::new(1.0_f32, BORDER))
                .corner_radius(8)
                .inner_margin(6)
                .shadow(egui::epaint::Shadow {
                    offset: [0, 8],
                    blur: 24,
                    spread: 0,
                    color: Color32::from_black_alpha(120),
                }),
        )
        .show(|ui| {
            // The popup only takes its width when it first opens. Fix the
            // content width, so the list follows the field after a resize.
            ui.set_width(width.max(list_width) - 12.0);
            ui.spacing_mut().item_spacing = vec2(6.0, 2.0);
            content(ui)
        })
        .map(|inner| inner.inner)
}

fn paint_button(ui: &Ui, response: &Response, current: WidgetText, open: bool, look: Look) {
    let rect = response.rect;
    let painter = ui.painter();
    let hovered = response.hovered();
    match look {
        Look::Field => {
            let stroke = if open || hovered {
                ACCENT.gamma_multiply(0.7)
            } else {
                BORDER
            };
            painter.rect(
                rect,
                6,
                INSET,
                Stroke::new(1.0_f32, stroke),
                StrokeKind::Inside,
            );
        }
        Look::Inline => {
            if open || hovered {
                painter.rect_filled(rect, 6, HOVER);
            }
        }
    }
    let chevron =
        Rect::from_center_size(pos2(rect.right() - 14.0, rect.center().y), vec2(10.0, 10.0));
    paint_chevron(
        painter,
        chevron,
        open,
        if open || hovered { TEXT } else { MUTED },
    );
    let room = (chevron.left() - rect.left() - 14.0).max(0.0);
    let galley = current.into_galley(ui, Some(TextWrapMode::Truncate), room, TextStyle::Body);
    let at = pos2(rect.left() + 10.0, rect.center().y - galley.size().y / 2.0);
    painter.galley(at, galley, TEXT);
}

/// A small V, pointing up while the list is open.
fn paint_chevron(painter: &egui::Painter, rect: Rect, open: bool, color: Color32) {
    let (top, bottom) = (
        rect.top() + rect.height() * 0.3,
        rect.bottom() - rect.height() * 0.3,
    );
    let (from, tip) = if open { (bottom, top) } else { (top, bottom) };
    painter.add(Shape::line(
        vec![
            pos2(rect.left(), from),
            pos2(rect.center().x, tip),
            pos2(rect.right(), from),
        ],
        Stroke::new(1.5_f32, color),
    ));
}

/// The scrolling part of an open list. It takes the room left on the side
/// the list opened toward, up to [`LIST_HEIGHT`].
pub fn list<R>(ui: &mut Ui, content: impl FnOnce(&mut Ui) -> R) -> R {
    let room = ui
        .data(|data| data.get_temp::<f32>(Id::new(ROOM_ID)))
        .unwrap_or(LIST_HEIGHT);
    let used = ui.cursor().top() - ui.min_rect().top();
    let height = (room - used).clamp(ROW_HEIGHT * 3.0, LIST_HEIGHT);
    ScrollArea::vertical()
        .max_height(height)
        .min_scrolled_height(height)
        .auto_shrink([false, true])
        .scroll_source(NO_DRAG)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            content(ui)
        })
        .inner
}

/// One full width row. `detail` shows muted on the right, such as a live
/// value. Choosing a row closes the list. Returns whether it was chosen.
pub fn option(ui: &mut Ui, selected: bool, label: &str, detail: Option<&str>) -> bool {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, selected, label)
    });
    let painter = ui.painter();
    if selected {
        painter.rect_filled(rect, 5, SELECTED);
        painter.rect_filled(
            Rect::from_min_size(rect.min + vec2(0.0, 6.0), vec2(3.0, rect.height() - 12.0)),
            2,
            ACCENT,
        );
    } else if response.hovered() {
        painter.rect_filled(rect, 5, HOVER);
    }
    let mut text_right = rect.right() - 10.0;
    if let Some(detail) = detail {
        let galley = painter.layout_no_wrap(detail.to_owned(), FontId::monospace(11.5), MUTED);
        text_right -= galley.size().x + 10.0;
        painter.galley(
            pos2(
                rect.right() - 10.0 - galley.size().x,
                rect.center().y - galley.size().y / 2.0,
            ),
            galley,
            MUTED,
        );
    }
    let text = Rect::from_min_max(
        pos2(rect.left() + 12.0, rect.top()),
        pos2(text_right, rect.bottom()),
    );
    ui.painter_at(text).text(
        pos2(text.left(), rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(13.0),
        if selected {
            TEXT
        } else {
            TEXT.gamma_multiply(0.85)
        },
    );
    let chosen = response.on_hover_cursor(CursorIcon::PointingHand).clicked();
    if chosen {
        ui.close();
    }
    chosen
}

/// A small upper case heading between rows.
pub fn heading(ui: &mut Ui, text: &str) {
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        ui.label(
            RichText::new(text.to_uppercase())
                .size(10.5)
                .color(MUTED)
                .extra_letter_spacing(0.7),
        );
    });
}

/// A search field for the top of a list. It takes the keyboard when the
/// list opens.
pub fn search(ui: &mut Ui, text: &mut String, hint: &str) -> Response {
    let response = ui.add_sized(
        [ui.available_width(), CONTROL_HEIGHT],
        egui::TextEdit::singleline(text)
            .hint_text(RichText::new(hint).color(MUTED))
            .margin(vec2(8.0, 4.0))
            .vertical_align(egui::Align::Center),
    );
    if ui.memory(|memory| memory.focused().is_none()) {
        response.request_focus();
    }
    ui.add_space(4.0);
    response
}

/// A select with fixed options. Returns whether the value changed. It is
/// at least as wide as its longest label needs, so no label is clipped.
pub fn select<T: PartialEq + Copy>(
    ui: &mut Ui,
    id_salt: impl Hash,
    value: &mut T,
    options: &[(T, &str)],
    width: f32,
    look: Look,
) -> bool {
    let font = TextStyle::Body.resolve(ui.style());
    let widest = options
        .iter()
        .map(|(_, label)| {
            ui.painter()
                .layout_no_wrap((*label).to_owned(), font.clone(), TEXT)
                .size()
                .x
        })
        .fold(0.0_f32, f32::max);
    let width = width.max((widest + TEXT_ROOM).ceil());
    let current = options
        .iter()
        .find(|(option, _)| option == value)
        .map_or("", |(_, label)| label);
    let mut changed = false;
    dropdown(ui, id_salt, current, width, MIN_LIST_WIDTH, look, |ui| {
        list(ui, |ui| {
            for (choice, label) in options {
                if option(ui, *value == *choice, label, None) && *value != *choice {
                    *value = *choice;
                    changed = true;
                }
            }
        });
    });
    changed
}
