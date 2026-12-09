//! The Manage sources window: the shared web sources and their requests.
//!
//! The window edits copies of the sources. Save checks them and applies
//! renames to the elements that use them. Cancel drops them.

use std::collections::HashMap;
use std::time::Instant;

use eframe::egui::{
    self, Align, Align2, Color32, CursorIcon, FontId, Frame, Key, Margin, RichText, ScrollArea,
    Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};

use super::dropdown::{self, Look};
use super::json_tree;
use super::web_sources::{self, WebResponse, masked, unique_name};
use super::widgets::{
    CONTROL_HEIGHT, Icon, caps, check, compact, field, field_with_button, hint, icon_button,
    number_fill, section, tag,
};
use crate::desktop::app::view::{
    ACCENT, AMBER, BORDER, GREEN, HOVER, INSET, MUTED, SELECTED, TEXT, editor_modal, primary,
};
use crate::overlay::model::{
    Header, MAX_HEADERS, MAX_REFRESH, MAX_REQUEST_BODY, MAX_SOURCE_NAME, MAX_SOURCES, MAX_TIMEOUT,
    MAX_URL, MIN_REFRESH, Method, SystemInfo, WebSource, validate_sources,
};

const WIDTH: f32 = 940.0;
const HEIGHT: f32 = 660.0;
const LIST_WIDTH: f32 = 230.0;
const ROW_HEIGHT: f32 = 34.0;
/// Width of the method select in front of the address.
const METHOD_WIDTH: f32 = 96.0;
/// Width kept for the Secret checkbox of a header row.
const SECRET_WIDTH: f32 = 68.0;
/// Size of the remove button at the end of a header row.
const REMOVE_SIZE: f32 = 28.0;
/// Height of the title and its hint above the columns.
const TITLE_HEIGHT: f32 = 64.0;
/// Height of the divider and the buttons under the columns.
const FOOTER_HEIGHT: f32 = 62.0;
/// Width of the Save and Cancel buttons.
const BUTTON_WIDTH: f32 = 96.0;

/// A source being edited.
#[derive(Clone, Debug)]
pub struct Draft {
    /// The saved name, `None` for a source added in this window.
    pub original: Option<String>,
    pub source: WebSource,
    /// Per header: the saved secret value shows masked until Replace.
    masked: Vec<bool>,
}

impl Draft {
    pub fn new(original: Option<String>, source: WebSource) -> Self {
        let masked = source
            .headers
            .iter()
            .map(|header| original.is_some() && header.secret && !header.value.is_empty())
            .collect();
        Self {
            original,
            source,
            masked,
        }
    }
}

/// The state of the Manage sources window.
#[derive(Default)]
pub struct SourcesWindow {
    open: bool,
    drafts: Vec<Draft>,
    selected: Option<usize>,
    error: Option<String>,
    /// A Delete that waits for confirmation, as a draft index.
    confirm_delete: Option<usize>,
}

impl SourcesWindow {
    /// Opens the window on copies of `sources`, with `select` chosen when
    /// it names one.
    pub fn open(&mut self, sources: &[WebSource], select: &str) {
        self.drafts = sources
            .iter()
            .map(|source| Draft::new(Some(source.name.clone()), source.clone()))
            .collect();
        self.selected = self
            .drafts
            .iter()
            .position(|draft| draft.source.name == select)
            .or((!self.drafts.is_empty()).then_some(0));
        self.error = None;
        self.confirm_delete = None;
        self.open = true;
    }

    fn close(&mut self) {
        *self = Self::default();
    }

    /// The sources as drafted, for new unique names.
    fn sources(&self) -> Vec<WebSource> {
        self.drafts
            .iter()
            .map(|draft| draft.source.clone())
            .collect()
    }

    fn add(&mut self) {
        let source = WebSource {
            name: unique_name(&self.sources(), "Source"),
            ..WebSource::default()
        };
        self.drafts.push(Draft::new(None, source));
        self.selected = Some(self.drafts.len() - 1);
        self.confirm_delete = None;
    }

    fn duplicate(&mut self, index: usize) {
        let mut copy = self.drafts[index].clone();
        copy.original = None;
        copy.source.name = unique_name(&self.sources(), &copy.source.name);
        self.drafts.push(copy);
        self.selected = Some(self.drafts.len() - 1);
        self.confirm_delete = None;
    }

    fn delete(&mut self, index: usize) {
        self.drafts.remove(index);
        self.confirm_delete = None;
        self.selected = if self.drafts.is_empty() {
            None
        } else {
            Some(index.min(self.drafts.len() - 1))
        };
    }
}

/// What the window did in one frame.
#[derive(Default)]
pub struct SourcesAction {
    /// The sources were saved into the settings.
    pub saved: bool,
    /// A draft to request now, from Send request.
    pub request: Option<WebSource>,
}

/// Stores the drafts as the sources. Renamed sources take their elements
/// along. Elements of removed sources stay and show their fallback.
/// Nothing changes when the drafts are not valid.
pub fn apply(drafts: &[Draft], info: &mut SystemInfo) -> Result<(), String> {
    let sources: Vec<WebSource> = drafts
        .iter()
        .map(|draft| WebSource {
            name: draft.source.name.trim().to_owned(),
            url: draft.source.url.trim().to_owned(),
            ..draft.source.clone()
        })
        .collect();
    validate_sources(&sources)?;
    // Two steps, so swapped names do not merge: every renamed source first
    // gets a name no source can have, then its new one.
    let renamed: Vec<(String, String)> = drafts
        .iter()
        .zip(&sources)
        .filter_map(|(draft, source)| {
            let old = draft.original.as_ref()?;
            (old.trim() != source.name).then(|| (old.clone(), source.name.clone()))
        })
        .collect();
    for (index, (old, _)) in renamed.iter().enumerate() {
        web_sources::rename(info, old, &placeholder_name(index));
    }
    for (index, (_, new)) in renamed.iter().enumerate() {
        web_sources::rename(info, &placeholder_name(index), new);
    }
    info.web_sources = sources;
    Ok(())
}

/// A name with a control character, which no saved source can have.
fn placeholder_name(index: usize) -> String {
    format!("\u{1}rename {index}")
}

/// Shows the window while it is open.
pub fn show(
    ctx: &egui::Context,
    window: &mut SourcesWindow,
    info: &mut SystemInfo,
    responses: &HashMap<String, WebResponse>,
) -> SourcesAction {
    let mut action = SourcesAction::default();
    if !window.open {
        return action;
    }
    let mut save = false;
    let mut cancel = false;
    let modal = editor_modal("system-info-sources").show(ctx, |ui| {
        compact(ui);
        let viewport = ctx.content_rect().size();
        let size = vec2(
            (viewport.x - 80.0).clamp(640.0, WIDTH),
            (viewport.y - 100.0).clamp(440.0, HEIGHT),
        );
        ui.set_width(size.x);
        title(ui);
        let body = size.y - TITLE_HEIGHT - FOOTER_HEIGHT;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            ui.allocate_ui_with_layout(
                vec2(LIST_WIDTH, body),
                egui::Layout::top_down(Align::Min),
                |ui| {
                    ui.set_width(LIST_WIDTH);
                    ui.set_height(body);
                    source_list(ui, window, responses);
                },
            );
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), body),
                egui::Layout::top_down(Align::Min),
                |ui| {
                    ui.set_height(body);
                    match window.selected.filter(|&index| index < window.drafts.len()) {
                        Some(index) => {
                            if let Some(request) = source_panel(ui, window, index, info, responses)
                            {
                                match validate_sources(std::slice::from_ref(&request)) {
                                    Ok(()) => {
                                        window.error = None;
                                        action.request = Some(request);
                                    }
                                    Err(error) => window.error = Some(error),
                                }
                            }
                        }
                        None => empty_form(ui),
                    }
                },
            );
        });
        (save, cancel) = footer(ui, window.error.as_deref());
    });
    if save {
        match apply(&window.drafts, info) {
            Ok(()) => {
                window.close();
                action.saved = true;
            }
            Err(error) => window.error = Some(error),
        }
    } else if cancel || modal.should_close() {
        window.close();
    }
    action
}

fn title(ui: &mut Ui) {
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), TITLE_HEIGHT),
        egui::Layout::top_down(Align::Min),
        |ui| {
            ui.set_min_height(TITLE_HEIGHT);
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.label(RichText::new("Web sources").size(20.0).strong().color(TEXT));
            hint(
                ui,
                "Requests that Web data elements read. Every display size shares them.",
            );
        },
    );
}

/// A divider and the Cancel and Save buttons, with the error on the left.
/// Returns whether Save and whether Cancel was clicked.
fn footer(ui: &mut Ui, error: Option<&str>) -> (bool, bool) {
    ui.add_space(14.0);
    divider(ui);
    ui.add_space(12.0);
    let mut clicked = (false, false);
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), 34.0),
        egui::Layout::right_to_left(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            clicked.0 = ui
                .add(primary("Save").min_size(vec2(BUTTON_WIDTH, 34.0)))
                .clicked();
            clicked.1 = ui
                .add(egui::Button::new("Cancel").min_size(vec2(BUTTON_WIDTH, 34.0)))
                .clicked();
            if let Some(error) = error {
                ui.add_space(8.0);
                ui.add(egui::Label::new(RichText::new(error).color(ACCENT)).truncate())
                    .on_hover_text(error);
            }
        },
    );
    clicked
}

fn divider(ui: &mut Ui) {
    let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(line, 0, BORDER);
}

/// The rows of the sources in a sunken box, with Add source under them.
fn source_list(ui: &mut Ui, window: &mut SourcesWindow, responses: &HashMap<String, WebResponse>) {
    Frame::new()
        .fill(INSET)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(8)
        .inner_margin(6)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(ui.available_height());
            let rows = ui.available_height() - CONTROL_HEIGHT - 8.0;
            ScrollArea::vertical()
                .id_salt("system-info-source-list")
                .auto_shrink([false, false])
                .max_height(rows)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for index in 0..window.drafts.len() {
                        if source_row(ui, window, index, responses) {
                            window.selected = Some(index);
                            window.confirm_delete = None;
                        }
                    }
                    if window.drafts.is_empty() {
                        ui.add_space(16.0);
                        ui.vertical_centered(|ui| hint(ui, "No sources yet."));
                    }
                });
            ui.add_space(8.0);
            let full = window.drafts.len() >= MAX_SOURCES;
            if ui
                .add_enabled(
                    !full,
                    egui::Button::new("+  Add source")
                        .min_size(vec2(ui.available_width(), CONTROL_HEIGHT)),
                )
                .on_disabled_hover_text(format!("At most {MAX_SOURCES} sources"))
                .clicked()
            {
                window.add();
            }
        });
}

/// One row of the list: the state of its last request, the name and the
/// method. Returns whether it was clicked.
fn source_row(
    ui: &mut Ui,
    window: &SourcesWindow,
    index: usize,
    responses: &HashMap<String, WebResponse>,
) -> bool {
    let draft = &window.drafts[index];
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::click());
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    let selected = window.selected == Some(index);
    let painter = ui.painter_at(rect);
    if selected {
        painter.rect_filled(rect, 6, SELECTED);
        painter.rect_filled(
            egui::Rect::from_min_size(rect.min + vec2(0.0, 8.0), vec2(3.0, rect.height() - 16.0)),
            2,
            ACCENT,
        );
    } else if response.hovered() {
        painter.rect_filled(rect, 6, HOVER);
    }
    let (dot, state) = match responses.get(&draft.source.name).map(|last| &last.result) {
        Some(Ok(_)) => (GREEN, "The last request worked"),
        Some(Err(_)) => (ACCENT, "The last request failed"),
        None => (MUTED.gamma_multiply(0.6), "Not requested yet"),
    };
    painter.circle_filled(rect.left_center() + vec2(16.0, 0.0), 4.0, dot);
    let method = painter.layout_no_wrap(
        draft.source.method.name().to_owned(),
        FontId::monospace(11.0),
        MUTED,
    );
    let method_width = method.size().x;
    painter.galley(
        pos2(
            rect.right() - 10.0 - method_width,
            rect.center().y - method.size().y / 2.0,
        ),
        method,
        MUTED,
    );
    let color = if selected {
        TEXT
    } else {
        TEXT.gamma_multiply(0.85)
    };
    let mut job = egui::text::LayoutJob::simple_singleline(
        shown_name(&draft.source.name).to_owned(),
        FontId::proportional(13.5),
        color,
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width() - 48.0 - method_width);
    let name = painter.layout_job(job);
    painter.galley(
        pos2(rect.left() + 30.0, rect.center().y - name.size().y / 2.0),
        name,
        color,
    );
    response.on_hover_text(state).clicked()
}

fn shown_name(name: &str) -> &str {
    if name.trim().is_empty() {
        "Untitled"
    } else {
        name
    }
}

fn empty_form(ui: &mut Ui) {
    ui.add_space(60.0);
    ui.vertical_centered(|ui| {
        ui.label(RichText::new("No source selected").size(15.0).color(TEXT));
        ui.add_space(4.0);
        hint(ui, "Add a source to request JSON from a web address.");
    });
}

/// The heading of the selected source with Duplicate and Delete, then its
/// fields. Returns the source when Send request was pressed.
fn source_panel(
    ui: &mut Ui,
    window: &mut SourcesWindow,
    index: usize,
    info: &SystemInfo,
    responses: &HashMap<String, WebResponse>,
) -> Option<WebSource> {
    let full = window.drafts.len() >= MAX_SOURCES;
    let users = window.drafts[index]
        .original
        .as_deref()
        .map_or(0, |name| web_sources::uses(info, name));
    let (mut duplicate, mut delete) = (false, false);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let draft = &window.drafts[index];
        ui.add(
            egui::Label::new(
                RichText::new(shown_name(&draft.source.name))
                    .size(16.0)
                    .strong()
                    .color(TEXT),
            )
            .truncate(),
        );
        if draft.original.is_none() {
            tag(ui, "new", AMBER);
        }
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            delete = icon_button(ui, Icon::Delete, "Delete this source", true, 28.0).clicked();
            let tip = if full {
                format!("At most {MAX_SOURCES} sources")
            } else {
                "Duplicate this source".to_owned()
            };
            duplicate = icon_button(ui, Icon::Duplicate, &tip, !full, 28.0).clicked();
        });
    });
    if window.confirm_delete == Some(index) {
        ui.add_space(4.0);
        match confirm_strip(ui, users) {
            Some(true) => {
                window.delete(index);
                return None;
            }
            Some(false) => window.confirm_delete = None,
            None => {}
        }
    }
    ui.add_space(6.0);
    divider(ui);
    if duplicate {
        window.duplicate(index);
        return None;
    }
    if delete {
        if users > 0 {
            window.confirm_delete = Some(index);
        } else {
            window.delete(index);
        }
        return None;
    }
    // The space goes outside the scroll area. Inside, it would count as
    // content and give the first section a second divider.
    ui.add_space(8.0);
    ScrollArea::vertical()
        .id_salt("system-info-source-form")
        .auto_shrink([false, false])
        .max_height(ui.available_height())
        .show(ui, |ui| {
            // Room for the scroll bar.
            ui.set_width(ui.available_width() - 12.0);
            source_form(ui, &mut window.drafts[index], responses)
        })
        .inner
}

/// Asks before deleting a source that elements use. Returns `Some(true)`
/// for Delete and `Some(false)` for Keep.
fn confirm_strip(ui: &mut Ui, users: usize) -> Option<bool> {
    let mut answer = None;
    Frame::new()
        .fill(ACCENT.gamma_multiply(0.12))
        .stroke(Stroke::new(1.0_f32, ACCENT.gamma_multiply(0.5)))
        .corner_radius(6)
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            // A fixed height keeps the centered row from spreading over the
            // whole column.
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), CONTROL_HEIGHT),
                egui::Layout::right_to_left(Align::Center),
                |ui| {
                    if ui
                        .add(egui::Button::new(
                            RichText::new("Delete").strong().color(ACCENT),
                        ))
                        .clicked()
                    {
                        answer = Some(true);
                    }
                    if ui.button("Keep").clicked() {
                        answer = Some(false);
                    }
                    let text = if users == 1 {
                        "1 element uses this source. It will show its fallback.".to_owned()
                    } else {
                        format!("{users} elements use this source. They will show their fallback.")
                    };
                    ui.with_layout(egui::Layout::left_to_right(Align::Center), |ui| {
                        ui.add(
                            egui::Label::new(RichText::new(text).size(12.5).color(TEXT)).truncate(),
                        );
                    });
                },
            );
        });
    answer
}

/// The fields of one source. Returns the source when Send request was
/// pressed.
fn source_form(
    ui: &mut Ui,
    draft: &mut Draft,
    responses: &HashMap<String, WebResponse>,
) -> Option<WebSource> {
    let mut send = false;
    let source = &mut draft.source;
    section(ui, "Request");
    field(ui, "Name", |ui| {
        ui.add_sized(
            [ui.available_width(), CONTROL_HEIGHT],
            egui::TextEdit::singleline(&mut source.name)
                .char_limit(MAX_SOURCE_NAME)
                .margin(vec2(10.0, 0.0))
                .vertical_align(Align::Center),
        );
    });
    field(ui, "Address", |ui| {
        let options = Method::ALL.map(|method| (method, method.name()));
        dropdown::select(
            ui,
            "system-info-source-method",
            &mut source.method,
            &options,
            METHOD_WIDTH,
            Look::Field,
        );
        let (field, clicked) = field_with_button(
            ui,
            &mut source.url,
            "https://api.example.com/data",
            "Send request",
        );
        if source.url.len() > MAX_URL {
            source.url.truncate(MAX_URL);
        }
        send = clicked || field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
    });

    section(ui, "Headers");
    headers(ui, draft);
    let source = &mut draft.source;

    if source.method.has_body() {
        section(ui, "Body");
        ui.add(
            egui::TextEdit::multiline(&mut source.body)
                .char_limit(MAX_REQUEST_BODY)
                .code_editor()
                .desired_rows(5)
                .desired_width(f32::INFINITY)
                .margin(vec2(8.0, 6.0))
                .hint_text(RichText::new("{\"query\": 1}").color(MUTED)),
        );
    }

    section(ui, "Options");
    ui.columns(2, |columns| {
        field(&mut columns[0], "Timeout", |ui| {
            number_fill(ui, &mut source.timeout_seconds, 1..=MAX_TIMEOUT, " s")
                .on_hover_text("How long one request may take");
        });
        field(&mut columns[1], "Refresh every", |ui| {
            number_fill(
                ui,
                &mut source.refresh_seconds,
                MIN_REFRESH..=MAX_REFRESH,
                " s",
            )
            .on_hover_text("How often the display requests the source");
        });
    });
    field(ui, "", |ui| {
        check(
            ui,
            &mut source.skip_certificate_check,
            "Skip certificate check",
            13.0,
        );
    });
    if source.skip_certificate_check {
        field(ui, "", |ui| {
            ui.label(
                RichText::new("Only for your own servers. The connection is not verified.")
                    .size(11.5)
                    .color(AMBER),
            );
        });
    }

    section(ui, "Response");
    response(ui, responses.get(&source.name));
    send.then(|| WebSource {
        name: source.name.trim().to_owned(),
        url: source.url.trim().to_owned(),
        ..source.clone()
    })
}

/// The header rows under Name and Value column labels, then Add header.
fn headers(ui: &mut Ui, draft: &mut Draft) {
    let source = &mut draft.source;
    let spacing = 6.0;
    let rest = ui.available_width() - SECRET_WIDTH - REMOVE_SIZE - spacing * 3.0;
    let name_width = (rest * 0.36).floor();
    let value_width = rest - name_width;
    if source.headers.is_empty() {
        hint(ui, "None. Add one for an API key or a content type.");
    } else {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = spacing;
            ui.allocate_ui_with_layout(
                vec2(name_width, 14.0),
                egui::Layout::left_to_right(Align::Center),
                |ui| {
                    ui.set_width(name_width);
                    ui.label(caps("Name"));
                },
            );
            ui.label(caps("Value"));
        });
    }
    let mut remove = None;
    for (index, header) in source.headers.iter_mut().enumerate() {
        let hidden = &mut draft.masked[index];
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = spacing;
            ui.add_sized(
                [name_width, CONTROL_HEIGHT],
                egui::TextEdit::singleline(&mut header.name)
                    .hint_text(RichText::new("Authorization").color(MUTED))
                    .margin(vec2(10.0, 0.0))
                    .vertical_align(Align::Center),
            );
            if *hidden {
                if masked_value(ui, header, value_width) {
                    header.value.clear();
                    *hidden = false;
                }
            } else {
                ui.add_sized(
                    [value_width, CONTROL_HEIGHT],
                    egui::TextEdit::singleline(&mut header.value)
                        .hint_text(RichText::new("Value").color(MUTED))
                        .password(header.secret)
                        .margin(vec2(10.0, 0.0))
                        .vertical_align(Align::Center),
                );
            }
            ui.allocate_ui_with_layout(
                vec2(SECRET_WIDTH, CONTROL_HEIGHT),
                egui::Layout::left_to_right(Align::Center),
                |ui| {
                    ui.set_width(SECRET_WIDTH);
                    check(ui, &mut header.secret, "Secret", 12.5)
                        .on_hover_text("Hidden in the editor after Save");
                },
            );
            if icon_button(ui, Icon::Delete, "Remove header", true, REMOVE_SIZE).clicked() {
                remove = Some(index);
            }
        });
    }
    if let Some(index) = remove {
        source.headers.remove(index);
        draft.masked.remove(index);
    }
    let full = source.headers.len() >= MAX_HEADERS;
    if ui
        .add_enabled(
            !full,
            egui::Button::new("+  Add header").min_size(vec2(0.0, CONTROL_HEIGHT)),
        )
        .on_disabled_hover_text(format!("At most {MAX_HEADERS} headers"))
        .clicked()
    {
        source.headers.push(Header::default());
        draft.masked.push(false);
    }
}

/// A saved secret value, shown masked, with Replace inside the field.
/// Returns whether Replace was clicked.
fn masked_value(ui: &mut Ui, header: &Header, width: f32) -> bool {
    let (rect, _) = ui.allocate_exact_size(vec2(width, CONTROL_HEIGHT), Sense::hover());
    let painter = ui.painter();
    painter.rect(
        rect,
        6,
        INSET,
        Stroke::new(1.0_f32, BORDER),
        StrokeKind::Inside,
    );
    painter.text(
        rect.left_center() + vec2(10.0, 0.0),
        Align2::LEFT_CENTER,
        masked(header),
        FontId::proportional(13.0),
        MUTED,
    );
    let button = egui::Rect::from_min_max(
        pos2(rect.right() - 76.0, rect.top() + 3.0),
        rect.max - vec2(3.0, 3.0),
    );
    ui.put(
        button,
        egui::Button::new(RichText::new("Replace").size(12.0)),
    )
    .clicked()
}

/// The last request of the source: its status and the fields of its body.
fn response(ui: &mut Ui, last: Option<&WebResponse>) {
    let Some(last) = last else {
        notice(ui, MUTED, "Press Send request to see the response.");
        return;
    };
    let time = wall_time(last.at);
    match &last.result {
        Ok(fetched) => {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                tag(ui, &format!("HTTP {}", fetched.status), GREEN);
                ui.label(
                    RichText::new(format!(
                        "{} · {} ms · {time}",
                        size_text(fetched.bytes),
                        fetched.elapsed.as_millis()
                    ))
                    .size(12.0)
                    .color(MUTED),
                );
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    hint(ui, "Click a value to copy its placeholder");
                });
            });
            ui.add_space(2.0);
            Frame::new()
                .fill(INSET)
                .stroke(Stroke::new(1.0_f32, BORDER))
                .corner_radius(6)
                .inner_margin(8)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    if let Some(placeholder) =
                        json_tree::show(ui, "system-info-source-tree", &fetched.body)
                    {
                        ui.ctx().copy_text(placeholder);
                    }
                });
        }
        Err(error) => notice(ui, ACCENT, &format!("{error} · {time}")),
    }
}

/// A tinted box with one line of text.
fn notice(ui: &mut Ui, color: Color32, text: &str) {
    Frame::new()
        .fill(color.gamma_multiply(0.08))
        .stroke(Stroke::new(1.0_f32, color.gamma_multiply(0.35)))
        .corner_radius(6)
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(text).size(12.5).color(color));
        });
}

/// The clock time of `at`.
fn wall_time(at: Instant) -> String {
    let ago = chrono::Duration::from_std(at.elapsed()).unwrap_or_default();
    (chrono::Local::now() - ago).format("%H:%M:%S").to_string()
}

fn size_text(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::system_info::web_sources::uses;
    use crate::overlay::model::tests::text;
    use crate::overlay::model::{Layout, TextKind};

    fn source(name: &str) -> WebSource {
        WebSource {
            name: name.into(),
            url: "https://example.com/data".into(),
            ..WebSource::default()
        }
    }

    fn web(id: u32, name: &str) -> crate::overlay::model::TextElement {
        text(
            id,
            TextKind::Web {
                source: name.into(),
                template: "{t}".into(),
                decimals: None,
                fallback: "–".into(),
            },
        )
    }

    fn info() -> SystemInfo {
        let mut info = SystemInfo {
            web_sources: vec![source("old"), source("gone")],
            ..SystemInfo::default()
        };
        info.layouts.insert(
            "small".into(),
            Layout {
                texts: vec![web(1, "old"), web(2, "gone"), web(3, "old")],
                shapes: Vec::new(),
            },
        );
        info
    }

    fn draft(original: Option<&str>, name: &str) -> Draft {
        Draft::new(original.map(str::to_owned), source(name))
    }

    #[test]
    fn saving_drafts_renames_and_removes() {
        let mut info = info();
        let drafts = [draft(Some("old"), "new"), draft(None, "fresh")];
        apply(&drafts, &mut info).unwrap();
        let names: Vec<_> = info.web_sources.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["new", "fresh"]);
        assert_eq!(uses(&info, "new"), 2);
        assert_eq!(uses(&info, "old"), 0);
        assert_eq!(uses(&info, "gone"), 1, "elements of a removed source stay");
    }

    #[test]
    fn swapped_names_follow_their_sources() {
        let mut info = info();
        let drafts = [draft(Some("old"), "gone"), draft(Some("gone"), "old")];
        apply(&drafts, &mut info).unwrap();
        assert_eq!(uses(&info, "gone"), 2);
        assert_eq!(uses(&info, "old"), 1);
    }

    #[test]
    fn invalid_drafts_change_nothing() {
        let mut info = info();
        let before = info.clone();
        let drafts = [draft(Some("old"), "dup"), draft(None, "DUP")];
        let error = apply(&drafts, &mut info).unwrap_err();
        assert!(error.contains("Two web sources"), "{error}");
        assert_eq!(info, before);
    }

    #[test]
    fn duplicate_and_delete_keep_a_valid_selection() {
        let mut window = SourcesWindow::default();
        window.open(&[source("a"), source("b")], "b");
        window.duplicate(1);
        assert_eq!(window.drafts.len(), 3);
        assert_eq!(window.selected, Some(2));
        assert_ne!(
            window.drafts[2].source.name, "b",
            "the copy gets its own name"
        );
        assert!(window.drafts[2].original.is_none());
        window.delete(2);
        assert_eq!(window.selected, Some(1));
        window.delete(0);
        window.delete(0);
        assert_eq!(window.selected, None);
    }
}
