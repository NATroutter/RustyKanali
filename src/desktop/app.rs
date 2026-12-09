use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use eframe::egui::{self, Frame, Label, ProgressBar, RichText, TextureHandle};
use egui::vec2;

use crate::device::{self, DisplayInterface, DisplayList, Model};
use crate::download::DownloadProgress;
use crate::error::{Error, ErrorKind};
use crate::overlay::model::{SystemInfo, WebSource, format_key};
use crate::overlay::text::WebValues;
use crate::playback::media::DisplayStatus;
use crate::playback::{
    ffmpeg,
    media::{Format, Layout, Target},
    render::{self, Framing},
};
use crate::sensors::{Reader, Reading, Sensor};
use crate::service::ipc::{Link, OverlayConfig};
use crate::service::{self, ServiceChange, State};
use crate::settings;

use super::process_job::ProcessJob;
use super::settings_ui::{self, SettingsTab, card_heading, setting};
use super::system_info::dropdown;
use super::system_info::editor::Editor;
use super::system_info::web_sources::WebResponse;
use super::tasks::{self, Choice, Event, Events, Work};
use super::toasts::{Level, Toasts};
use super::{
    backup,
    cache::{self, Recent},
    crop, tray, update,
};

#[path = "app_view.rs"]
pub(super) mod view;
#[cfg(windows)]
use view::primary;
use view::{
    ACCENT, AMBER, BORDER, CarouselMotion, GREEN, INSET, MUTED, RecentTile, SURFACE, TEXT,
    load_thumbnail, show_progress, status_dot, toggle_switch,
};

/// Wait before reading a display again after it did not answer in time.
const DISPLAY_READ_RETRY: Duration = Duration::from_secs(5);
/// Quiet time after the last overlay edit before the overlay is saved and
/// sent to the display.
const OVERLAY_SETTLE: Duration = Duration::from_millis(500);

/// Whether the overlay edits have settled long enough to send them.
fn overlay_due(dirty: Option<Instant>, now: Instant) -> bool {
    dirty.is_some_and(|edited| now.saturating_duration_since(edited) >= OVERLAY_SETTLE)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Playback,
    SystemInfo,
    Settings,
    About,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ServiceState {
    Absent,
    Starting,
    Stopping,
    Running,
    Stopped,
    Unavailable,
}

impl ServiceState {
    fn action(self) -> Option<bool> {
        match self {
            Self::Absent => Some(true),
            Self::Running | Self::Stopped => Some(false),
            _ => None,
        }
    }

    /// Whether the desktop's own worker drives the display, because no
    /// service is running.
    fn standalone(self) -> bool {
        matches!(self, Self::Absent | Self::Stopped)
    }

    fn installed(self) -> bool {
        matches!(
            self,
            Self::Running | Self::Stopped | Self::Starting | Self::Stopping
        )
    }
}

enum EncoderJob {
    Testing,
    Downloading(Option<DownloadProgress>),
}

enum PlaybackStatus {
    Idle,
    Working(String, Option<f32>),
    Playing,
    Recovering(String),
    Failed(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Slot {
    Full = 0,
    Left = 1,
    Right = 2,
}

impl Slot {
    fn label(self) -> &'static str {
        match self {
            Self::Full => "Full screen",
            Self::Left => "Side A",
            Self::Right => "Side B",
        }
    }
}

struct CropDialog {
    id: u64,
    slot: Slot,
    target: Target,
    editor: Option<crop::Editor>,
}

struct DisplayDetails {
    usb_id: String,
    firmware: String,
    app: String,
}

pub struct Desktop {
    logo: Option<TextureHandle>,
    page: Page,
    toasts: Toasts,
    _child_processes: Arc<ProcessJob>,
    events: Events,
    inbox: Receiver<Event>,
    /// Models of the connected displays, one entry per USB interface.
    devices: Result<Vec<&'static Model>, Error>,
    /// The connected interfaces, kept to notice when they change.
    device_topology: Result<Vec<DisplayInterface>, Error>,
    display_generation: u64,
    display_list: DisplayList,
    list_requested: bool,
    select_display: Option<String>,
    display_format: Format,
    service: ServiceState,
    standalone_active: bool,
    standalone_retry: bool,
    next_refresh: Instant,
    service_busy: bool,
    service_autostart: Option<bool>,
    /// Whether this process runs the copy that the installer put in
    /// Program Files.
    installed_copy: bool,
    folder: Option<PathBuf>,
    encoder: Option<PathBuf>,
    automatic_encoder: bool,
    encoder_job: Option<EncoderJob>,
    shortcut_busy: bool,
    /// A backup or a restore runs on a worker.
    backup_busy: bool,
    /// A backup chosen for restore, waiting for the user to confirm.
    restore_confirm: Option<(PathBuf, backup::Manifest)>,
    /// A Recent tile to remove, waiting for the user to confirm.
    remove_recent: Option<Layout<Recent>>,
    /// The open part of the Settings page.
    settings_tab: SettingsTab,
    /// Displays whose details are open in Settings, by list index.
    display_details_open: HashSet<usize>,
    /// Whether the last FFmpeg test passed. `None` before a test.
    ffmpeg_status: Option<bool>,
    update_checks: bool,
    update_busy: bool,
    next_update: Instant,
    update_available: Option<update::Release>,
    /// Progress of the update download. Some(None) while connecting.
    update_download: Option<Option<DownloadProgress>>,
    worker: Sender<Work>,
    work_busy: bool,
    pending: Option<Layout<Choice>>,
    read_display: bool,
    display_retry: Option<Instant>,
    brightness_write: Option<(u8, Instant)>,
    brightness: Option<u8>,
    brightness_confirmed: Option<u8>,
    display_details: Option<DisplayDetails>,
    display_error: Option<String>,
    split: bool,
    choices: [Option<Choice>; 3],
    previews: [Option<TextureHandle>; 3],
    active: Option<Layout<Recent>>,
    recent: Vec<RecentTile>,
    recent_offset: f32,
    move_recent: Option<CarouselMotion>,
    crop: Option<CropDialog>,
    /// Background of the last media fitted to the frame. The next editor
    /// starts with it.
    background: [u8; 3],
    next_preview: u64,
    playback_status: PlaybackStatus,
    /// The notification area icon. Absent in tests and when the shell has no
    /// notification area.
    tray: Option<tray::Tray>,
    close_to_tray: bool,
    /// Set by the tray to bring the window back.
    show_window: bool,
    /// Lets the next close request end the app instead of hiding it.
    quitting: bool,
    system_info: SystemInfo,
    /// When the overlay was last edited and not yet saved.
    overlay_dirty: Option<Instant>,
    /// Whether the overlay waits to be sent to the playback host.
    overlay_push: bool,
    overlay_error: Option<String>,
    /// Whether a page shows live sensor values and needs the sensor list.
    sensors_wanted: bool,
    sensors: Vec<Sensor>,
    sensors_error: Option<String>,
    sensors_busy: bool,
    next_sensors: Instant,
    /// The latest value of each sensor in `sensors`, by id.
    readings: HashMap<String, Reading>,
    /// The editor's last request of each web source, by name.
    web_responses: HashMap<String, WebResponse>,
    /// The last good body of each web source, for the canvas preview.
    web_values: WebValues,
    /// Sources with a request in flight.
    web_busy: HashSet<String>,
    /// The sources of the layout were requested since the page opened.
    web_requested: bool,
    editor: Editor,
    /// The display format whose layout the editor history belongs to.
    editor_format: Format,
    /// Shapes over black wait for the worker, for a display of this format.
    bake_pending: Option<Format>,
    /// "Apply to media" runs.
    shapes_applying: bool,
    /// When "Apply to media" last finished.
    shapes_applied: Option<Instant>,
}

impl Desktop {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let mut desktop = Self::with_context(&cc.egui_ctx);
        desktop.tray = tray::Tray::new(&desktop.events);
        desktop
    }

    fn with_context(ctx: &egui::Context) -> Self {
        view::configure_style(ctx);
        let logo = image::load_from_memory(include_bytes!("../../assets/branding/logo.png"))
            .ok()
            .map(|png| {
                let rgba = png.to_rgba8();
                let size = [rgba.width() as usize, rgba.height() as usize];
                ctx.load_texture(
                    "sidebar-logo",
                    egui::ColorImage::from_rgba_unmultiplied(size, &rgba),
                    egui::TextureOptions::LINEAR,
                )
            });
        let (sender, inbox) = mpsc::channel();
        let child_processes = Arc::new(ProcessJob::default());
        let events = Events {
            sender,
            context: ctx.clone(),
            child_processes: Arc::downgrade(&child_processes),
        };
        let worker = tasks::playback_worker(&events);
        let encoder = settings::configured_ffmpeg().ok().flatten();
        let folder = encoder
            .as_ref()
            .and_then(|path| path.parent().map(PathBuf::from))
            .or_else(|| settings::default_install_folder().ok());
        // Tests start with System info off, so the user's settings cannot
        // add overlay work to what a test dispatches.
        let system_info = if cfg!(test) {
            SystemInfo::default()
        } else {
            settings::system_info().unwrap_or_else(|error| {
                log::warn!("Could not read the system info settings. {error}");
                SystemInfo::default()
            })
        };
        Self {
            logo,
            page: Page::Playback,
            toasts: Toasts::default(),
            _child_processes: child_processes,
            events,
            inbox,
            devices: Ok(Vec::new()),
            device_topology: Ok(Vec::new()),
            display_generation: 0,
            display_list: DisplayList::default(),
            list_requested: false,
            select_display: None,
            display_format: Format::Panorama,
            service: ServiceState::Unavailable,
            standalone_active: false,
            standalone_retry: true,
            next_refresh: Instant::now(),
            service_busy: false,
            service_autostart: None,
            installed_copy: service::runs_installed_executable(),
            folder,
            encoder,
            automatic_encoder: settings::automatic_ffmpeg().unwrap_or(true),
            encoder_job: None,
            shortcut_busy: false,
            backup_busy: false,
            restore_confirm: None,
            remove_recent: None,
            settings_tab: SettingsTab::default(),
            display_details_open: HashSet::new(),
            ffmpeg_status: None,
            update_checks: settings::update_checks().unwrap_or(true),
            update_busy: false,
            next_update: Instant::now(),
            update_available: None,
            update_download: None,
            worker,
            work_busy: false,
            pending: None,
            read_display: false,
            display_retry: None,
            brightness_write: None,
            brightness: None,
            brightness_confirmed: None,
            display_details: None,
            display_error: None,
            split: false,
            choices: [None, None, None],
            previews: [None, None, None],
            active: None,
            recent: cache::recent()
                .into_iter()
                .map(|item| RecentTile::new(ctx, item))
                .collect(),
            recent_offset: 0.0,
            move_recent: None,
            crop: None,
            background: [0, 0, 0],
            next_preview: 0,
            playback_status: PlaybackStatus::Idle,
            tray: None,
            close_to_tray: settings::close_to_tray().unwrap_or(true),
            show_window: false,
            quitting: false,
            overlay_push: system_info.enabled,
            system_info,
            overlay_dirty: None,
            overlay_error: None,
            sensors_wanted: false,
            sensors: Vec::new(),
            sensors_error: None,
            sensors_busy: false,
            next_sensors: Instant::now(),
            readings: HashMap::new(),
            web_responses: HashMap::new(),
            web_values: WebValues::new(),
            web_busy: HashSet::new(),
            web_requested: false,
            editor: Editor::default(),
            editor_format: Format::Panorama,
            bake_pending: None,
            shapes_applying: false,
            shapes_applied: None,
        }
    }

    /// Remembers which shapes the media on a display of `format` carries.
    /// `None` means media without shapes.
    fn remember_bake(&mut self, format: Format, hash: Option<u64>) {
        let key = format_key(format);
        let previous = match hash {
            Some(hash) => self.system_info.baked_hashes.insert(key.into(), hash),
            None => self.system_info.baked_hashes.remove(key),
        };
        if previous != hash
            && let Err(error) = settings::set_system_info(&self.system_info)
        {
            log::warn!("Could not save the system info settings. {error}");
        }
    }

    /// Bakes the saved shapes into the media on the display. Without media
    /// from RustyKanali the shapes go over black.
    fn apply_shapes(&mut self) {
        // The worker reads the saved layout.
        self.overlay_dirty = None;
        if let Err(error) = settings::set_system_info(&self.system_info) {
            self.toasts.push(
                Level::Error,
                format!("Could not save the system info settings. {error}"),
            );
            return;
        }
        self.push_overlay();
        let format = self.playback_format();
        self.shapes_applied = None;
        let replay = self
            .active
            .clone()
            .filter(|active| active.items().all(|item| item.target.format == format));
        if let Some(active) = replay {
            self.play_recent(active);
        }
        if self.pending.is_some() {
            self.shapes_applying = true;
            return;
        }
        let no_shapes = self
            .system_info
            .layouts
            .get(format_key(format))
            .is_none_or(|layout| layout.shapes.is_empty());
        if no_shapes {
            // Nothing to bake and no media to restore.
            self.remember_bake(format, None);
            self.shapes_applied = Some(Instant::now());
        } else {
            self.shapes_applying = true;
            self.bake_pending = Some(format);
        }
    }

    /// Sends the overlay to the playback host on the next free turn.
    fn push_overlay(&mut self) {
        self.overlay_push = true;
    }

    /// Requests a web source for the editor on its own thread. A second
    /// request for a source in flight is ignored.
    pub(super) fn request_source(&mut self, source: WebSource) {
        if !self.web_busy.insert(source.name.clone()) {
            return;
        }
        self.events.work(move |events| {
            let result = crate::web::fetch(&source);
            events.send(Event::WebFetched {
                name: source.name,
                result,
            });
        });
    }

    /// The overlay for the display in use. Shapes stay out because they are
    /// baked into the media.
    fn overlay_config(&self) -> OverlayConfig {
        let layout: crate::overlay::model::Layout = self
            .system_info
            .layouts
            .get(format_key(self.playback_format()))
            .map(|layout| layout.text_only())
            .unwrap_or_default();
        // Only the sources this layout reads go to the host, so unused secrets
        // stay out of the service.
        let web_sources =
            super::system_info::web_sources::used_by(&self.system_info.web_sources, &layout)
                .into_iter()
                .cloned()
                .collect();
        OverlayConfig {
            enabled: self.system_info.enabled,
            interval_seconds: self.system_info.interval_seconds,
            sensor_source: self.system_info.sensor_source.clone(),
            layout,
            web_sources,
        }
    }

    /// Saves settled overlay edits and sends them. Reads the sensor list
    /// once per interval while a page shows live values.
    fn poll_overlay(&mut self) {
        let now = Instant::now();
        if overlay_due(self.overlay_dirty, now) {
            self.overlay_dirty = None;
            if let Err(error) = settings::set_system_info(&self.system_info) {
                self.toasts.push(
                    Level::Error,
                    format!("Could not save the system info settings. {error}"),
                );
            }
            self.push_overlay();
        } else if let Some(edited) = self.overlay_dirty {
            self.events
                .context
                .request_repaint_after((edited + OVERLAY_SETTLE).saturating_duration_since(now));
        }
        if self.sensors_wanted && !self.sensors_busy {
            if now >= self.next_sensors {
                self.sensors_busy = true;
                let source = self.system_info.sensor_source.clone();
                self.events.work(move |events| {
                    events.send(Event::SensorsListed(Reader::new(&source).list()));
                });
            } else {
                self.events
                    .context
                    .request_repaint_after(self.next_sensors.saturating_duration_since(now));
            }
        }
    }

    fn refresh(&mut self) {
        let topology = device::detected_displays();
        let service = match service::state() {
            Ok(None) => ServiceState::Absent,
            Ok(Some(State::Starting)) => ServiceState::Starting,
            Ok(Some(State::Stopping)) => ServiceState::Stopping,
            Ok(Some(State::Running { .. })) => ServiceState::Running,
            Ok(Some(State::Stopped | State::Other)) => ServiceState::Stopped,
            Err(_) => ServiceState::Unavailable,
        };
        self.service_autostart = service
            .installed()
            .then(service::automatic_startup)
            .and_then(Result::ok);
        if topology != self.device_topology || service != self.service {
            self.standalone_retry = true;
            self.display_details = None;
            self.display_error = None;
            self.display_retry = None;
            self.brightness = None;
            self.brightness_confirmed = None;
            self.brightness_write = None;
            self.devices = topology
                .as_ref()
                .map(|displays| displays.iter().map(|display| display.model).collect())
                .map_err(Clone::clone);
            self.device_topology = topology;
            self.display_generation = self.display_generation.wrapping_add(1);
            self.display_list = DisplayList::default();
            self.list_requested = self
                .devices
                .as_ref()
                .is_ok_and(|devices| !devices.is_empty())
                && (self.devices.as_ref().is_ok_and(|devices| devices.len() > 1)
                    || settings::preferred_display(service == ServiceState::Running)
                        .ok()
                        .flatten()
                        .is_some());
            let previous = std::mem::replace(&mut self.service, service);
            self.take_over_playback(previous);
            if let Some(format) = self.connected_format() {
                self.set_display_format(format);
            }
            self.read_display = self.can_control_display();
        }
        self.standalone_active = device::PlaybackStop::is_active();
        self.next_refresh = Instant::now() + Duration::from_secs(2);
    }

    /// Queues the media that the service played for the desktop's worker
    /// once the service stops or is removed, so playback continues.
    fn take_over_playback(&mut self, previous: ServiceState) {
        if self.service.standalone()
            && matches!(previous, ServiceState::Running | ServiceState::Stopping)
            && self.pending.is_none()
            && let Some(active) = &self.active
        {
            self.pending = Some(active.as_ref().map(|item| Choice::Cached(item.clone())));
        }
    }

    fn can_control_display(&self) -> bool {
        (self.service.standalone() || self.service == ServiceState::Running)
            && self
                .devices
                .as_ref()
                .is_ok_and(|devices| !devices.is_empty())
    }

    fn connected_format(&self) -> Option<Format> {
        if let Some(key) = self.display_list.current()
            && let Some(display) = self
                .display_list
                .verified
                .iter()
                .find(|display| display.key == key)
        {
            return device::device_format(&display.id);
        }
        if let Some(display) = &self.display_details {
            return device::device_format(&display.usb_id);
        }
        let mut formats = self.devices.as_ref().ok()?.iter().map(|model| model.format);
        let first = formats.next()?;
        formats.all(|format| format == first).then_some(first)
    }

    fn playback_format(&self) -> Format {
        self.connected_format().unwrap_or(self.display_format)
    }

    fn set_display_format(&mut self, format: Format) {
        if self.display_format == format {
            return;
        }
        self.display_format = format;
        self.reset_display_playback();
        // Each display size has its own overlay layout.
        if self.system_info.enabled {
            self.push_overlay();
        }
    }

    fn reset_display_playback(&mut self) {
        self.split = false;
        self.choices = [None, None, None];
        self.previews = [None, None, None];
        self.active = None;
        self.crop = None;
        self.pending = None;
        self.playback_status = PlaybackStatus::Idle;
        self.move_recent = Some(CarouselMotion::new(0.0, 0.0));
    }

    fn event(&mut self, event: Event) {
        match event {
            Event::PreviewDone(id, path, result) => {
                if let Some(dialog) = &mut self.crop
                    && dialog.id == id
                {
                    match result {
                        Ok(preview) => {
                            let animated = preview.animated;
                            let mut editor = crop::Editor::new(
                                &self.events.context,
                                path.clone(),
                                dialog.target,
                                preview,
                                self.background,
                            );
                            if animated {
                                let events = self.events.clone();
                                editor = editor.with_frames(std::sync::Arc::new(move |at| {
                                    render::frame(&path, at, |command| events.spawn_owned(command))
                                }));
                            }
                            dialog.editor = Some(editor);
                        }
                        Err(error) => {
                            self.crop = None;
                            self.toasts.push(Level::Error, error);
                        }
                    }
                }
            }
            Event::PlaybackProgress(message, fraction) => {
                self.playback_status = PlaybackStatus::Working(message, fraction);
            }
            Event::PlaybackDone(result) => {
                self.work_busy = false;
                match result {
                    Ok(applied) => {
                        self.playback_status = PlaybackStatus::Playing;
                        self.standalone_retry = true;
                        if let Some(error) = applied.cache_error {
                            self.toasts.push(Level::Warning, error);
                        }
                        if let Some(item) = applied.layout.items().next() {
                            self.remember_bake(item.target.format, applied.baked);
                        }
                        if std::mem::take(&mut self.shapes_applying) {
                            self.shapes_applied = Some(Instant::now());
                        }
                        self.active = Some(applied.layout);
                        self.recent = cache::recent()
                            .into_iter()
                            .map(|item| RecentTile::new(&self.events.context, item))
                            .collect();
                        self.recent_offset = 0.0;
                        self.move_recent = Some(CarouselMotion::new(0.0, 0.0));
                        self.refresh();
                        self.read_display |=
                            self.brightness.is_none() && self.can_control_display();
                    }
                    Err(error) => {
                        let error = String::from(error);
                        self.shapes_applying = false;
                        self.playback_status = PlaybackStatus::Failed(error.clone());
                        self.toasts.push(Level::Error, error);
                    }
                }
            }
            Event::BakeDone(format, result) => {
                self.work_busy = false;
                self.shapes_applying = false;
                match result {
                    Ok(hash) => {
                        self.playback_status = PlaybackStatus::Playing;
                        self.standalone_retry = true;
                        self.remember_bake(format, Some(hash));
                        self.shapes_applied = Some(Instant::now());
                    }
                    Err(error) => {
                        let error = String::from(error);
                        self.playback_status = PlaybackStatus::Failed(error.clone());
                        self.toasts.push(Level::Error, error);
                    }
                }
            }
            Event::PlaybackDeferred(layout, error) => {
                self.work_busy = false;
                self.refresh();
                if layout
                    .items()
                    .all(|item| item.recent().target.format == self.playback_format())
                {
                    self.pending.get_or_insert(*layout);
                    self.playback_status = PlaybackStatus::Recovering(error.into());
                }
            }
            Event::StandaloneLink(link) => {
                if self.service.standalone()
                    && !matches!(
                        self.playback_status,
                        PlaybackStatus::Working(..) | PlaybackStatus::Failed(_)
                    )
                {
                    self.playback_status = match link {
                        Link::Ready => PlaybackStatus::Playing,
                        Link::Idle => PlaybackStatus::Idle,
                        Link::Retrying(error) => PlaybackStatus::Recovering(error),
                    };
                }
            }
            Event::StandaloneExited { unexpected } => {
                // A new worker starts without the overlay.
                if self.system_info.enabled {
                    self.push_overlay();
                }
                if self.service.standalone()
                    && matches!(
                        self.playback_status,
                        PlaybackStatus::Playing | PlaybackStatus::Recovering(_)
                    )
                {
                    let error = "The standalone playback worker exited unexpectedly.";
                    self.playback_status = if !unexpected {
                        PlaybackStatus::Idle
                    } else if self.can_control_display()
                        && std::mem::take(&mut self.standalone_retry)
                    {
                        self.read_display = true;
                        PlaybackStatus::Recovering(error.into())
                    } else {
                        PlaybackStatus::Failed(error.into())
                    };
                }
            }
            Event::DisplayRead(result) => {
                self.work_busy = false;
                if !self.can_control_display() {
                    return;
                }
                match result {
                    Ok(status) => self.update_display_details(status),
                    Err(error) => {
                        // A busy display often answers the next read.
                        if error.kind() == ErrorKind::TimedOut {
                            self.display_retry = Some(Instant::now() + DISPLAY_READ_RETRY);
                        }
                        self.display_failed(error);
                    }
                }
            }
            Event::BrightnessSet(result) => {
                self.work_busy = false;
                if !self.can_control_display() {
                    return;
                }
                match result {
                    Ok(level) => {
                        self.brightness_confirmed = Some(level);
                        if self.brightness_write.is_none() {
                            self.brightness = Some(level);
                        }
                        self.display_error = None;
                    }
                    Err(error) => {
                        self.toasts.push(Level::Error, error.message());
                        self.display_failed(error);
                    }
                }
            }
            Event::DisplayListDone(generation, result) => {
                self.work_busy = false;
                if generation != self.display_generation {
                    return;
                }
                match result {
                    Ok(list) => {
                        self.display_list = list;
                        if let Some(format) = self.connected_format() {
                            self.set_display_format(format);
                        }
                    }
                    Err(error) => {
                        self.display_list = DisplayList::default();
                        self.display_error = Some(error.into());
                    }
                }
            }
            Event::DisplaySelected(key, result) => {
                self.work_busy = false;
                self.list_requested = true;
                match result {
                    Ok(()) => {
                        self.display_list.selected = Some(key);
                        self.display_list.active = None;
                        self.display_details = None;
                        self.display_error = None;
                        self.brightness = None;
                        self.brightness_confirmed = None;
                        if let Some(format) = self.connected_format() {
                            self.display_format = format;
                        }
                        self.reset_display_playback();
                        self.read_display = self.can_control_display();
                        if self.system_info.enabled {
                            self.push_overlay();
                        }
                    }
                    Err(error) => self.toasts.push(Level::Error, error),
                }
            }
            Event::OverlaySet(result) => {
                self.work_busy = false;
                match result {
                    Ok(()) => self.overlay_error = None,
                    Err(error) => {
                        let message = error.message().to_owned();
                        if self.overlay_error.as_ref() != Some(&message) {
                            self.toasts.push(Level::Error, error);
                        }
                        self.overlay_error = Some(message);
                    }
                }
            }
            Event::SensorsListed(result) => {
                self.sensors_busy = false;
                self.next_sensors = Instant::now()
                    + Duration::from_secs(u64::from(self.system_info.interval_seconds));
                match result {
                    Ok(sensors) => {
                        self.readings = sensors
                            .iter()
                            .filter_map(|sensor| {
                                let value = sensor.value?;
                                Some((
                                    sensor.id.clone(),
                                    Reading {
                                        value,
                                        unit: sensor.unit,
                                    },
                                ))
                            })
                            .collect();
                        self.sensors = sensors;
                        self.sensors_error = None;
                    }
                    Err(error) => {
                        self.sensors.clear();
                        self.readings.clear();
                        self.sensors_error = Some(error.message().to_owned());
                    }
                }
            }
            Event::WebFetched { name, result } => {
                self.web_busy.remove(&name);
                // The editor requests a source only when the page opens and
                // after Save, so a failure means the saved request does not
                // work. The preview then shows the fallback, not an old body.
                match &result {
                    Ok(fetched) => {
                        self.web_values.insert(name.clone(), fetched.body.clone());
                    }
                    Err(_) => {
                        self.web_values.remove(&name);
                    }
                }
                self.web_responses.insert(
                    name,
                    WebResponse {
                        result,
                        at: Instant::now(),
                    },
                );
            }
            Event::DownloadProgress(progress) => {
                self.encoder_job = Some(EncoderJob::Downloading(Some(progress)));
            }
            Event::ShortcutDone(result) => {
                self.shortcut_busy = false;
                match result {
                    Ok(path) => self.toasts.push(
                        Level::Success,
                        format!("Shortcut created in {}.", path.display()),
                    ),
                    Err(error) if error.kind() == ErrorKind::Canceled => {
                        self.toasts.push(Level::Info, error)
                    }
                    Err(error) => self.toasts.push(Level::Error, error),
                }
            }
            Event::BackupCreated(result) => {
                self.backup_busy = false;
                match result {
                    Ok(manifest) => self.toasts.push(
                        Level::Success,
                        format!("Backup saved with {} media.", manifest.media()),
                    ),
                    Err(error) => self.toasts.push(Level::Error, error),
                }
            }
            Event::BackupInspected(path, result) => {
                self.backup_busy = false;
                match result {
                    Ok(manifest) => self.restore_confirm = Some((path, manifest)),
                    Err(error) => self.toasts.push(Level::Error, error),
                }
            }
            Event::BackupRestored(result) => {
                self.backup_busy = false;
                match result {
                    Ok(restored) => {
                        self.reload_settings();
                        let mut message =
                            format!("Backup restored. {} media added.", restored.added);
                        if restored.removed > 0 {
                            message.push_str(&format!(
                                " {} media not in the backup were removed.",
                                restored.removed
                            ));
                        }
                        if restored.skipped > 0 {
                            message
                                .push_str(&format!(" {} damaged media skipped.", restored.skipped));
                        }
                        if let Some(reason) = self.play_restored(&restored.playing) {
                            message.push(' ');
                            message.push_str(reason);
                        }
                        self.toasts.push(Level::Success, message);
                    }
                    Err(error) => self.toasts.push(Level::Error, error),
                }
            }
            Event::UpdateChecked { manual, result } => {
                self.update_busy = false;
                if manual || self.update_checks {
                    match result {
                        Ok(Some(release))
                            if manual
                                || settings::ignored_release().ok().flatten().as_ref()
                                    != Some(&release.version) =>
                        {
                            self.update_available = Some(release);
                        }
                        Ok(None) if manual => {
                            self.update_available = None;
                            self.toasts.push(Level::Info, "No newer release found.");
                        }
                        Err(error) if manual => self.toasts.push(Level::Error, error),
                        _ => {}
                    }
                }
            }
            Event::UpdateProgress(progress) => {
                self.update_download = Some(Some(progress));
            }
            Event::UpdateDownloaded(result) => {
                self.update_download = None;
                match result.and_then(|installer| self.run_installer(&installer)) {
                    // The installer replaces this executable, so quit.
                    Ok(()) => self.quit(),
                    Err(error) => self.toasts.push(Level::Error, error),
                }
            }
            Event::DownloadDone(result) => {
                self.encoder_job = None;
                self.encoder = settings::configured_ffmpeg().ok().flatten();
                self.toasts.result(result, "FFmpeg installed and selected.");
            }
            Event::FfmpegCheck(result) => {
                self.encoder_job = None;
                self.ffmpeg_status = Some(result.is_ok());
                self.toasts
                    .result(result, "FFmpeg is ready. libx264 is available.");
            }
            Event::ServiceDone { change, result } => {
                self.service_busy = false;
                self.refresh();
                self.read_display |= self.can_control_display();
                if let Err(error) = &result
                    && error.kind() == ErrorKind::Canceled
                {
                    self.toasts.push(Level::Warning, error.message());
                } else {
                    // Without media to take over, nothing plays after the
                    // service stops. Otherwise refresh queued the takeover.
                    if matches!(change, ServiceChange::Stop | ServiceChange::Uninstall)
                        && result.is_ok()
                        && self.pending.is_none()
                    {
                        self.playback_status = PlaybackStatus::Idle;
                    }
                    self.toasts.result(result, change.success());
                }
            }
            Event::Tray(action) => self.tray_action(action),
        }
    }

    fn tray_action(&mut self, action: tray::Action) {
        match action {
            tray::Action::Open => self.show_window = true,
            tray::Action::Brightness(level) => {
                if self.can_control_display() {
                    self.brightness = Some(level);
                    self.brightness_write = Some((level, Instant::now()));
                }
            }
            tray::Action::Play(index) => {
                let layout = self
                    .tray_recent()
                    .nth(index)
                    .map(|tile| tile.layout.clone());
                if self.can_control_display()
                    && let Some(layout) = layout
                {
                    self.play_recent(layout);
                }
            }
            tray::Action::Quit => self.quit(),
        }
    }

    /// Recent media that the tray menu lists, newest first.
    fn tray_recent(&self) -> impl Iterator<Item = &RecentTile> {
        let format = self.playback_format();
        self.recent
            .iter()
            .filter(move |tile| tile.layout.items().all(|item| item.target.format == format))
            .take(tray::RECENT_ITEMS)
    }

    fn tray_menu(&self) -> tray::Menu {
        tray::Menu {
            can_control: self.can_control_display(),
            brightness: self.brightness,
            recent: self
                .tray_recent()
                .map(|tile| {
                    tile.layout
                        .items()
                        .map(|item| item.name.as_str())
                        .collect::<Vec<_>>()
                        .join(" + ")
                })
                .collect(),
        }
    }

    /// Hides the window to the tray instead of closing it, when the user
    /// chose that and the tray icon exists.
    fn close_to_tray(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        if self.quitting
            || !self.close_to_tray
            || self.tray.is_none()
            || !ctx.input(|input| input.viewport().close_requested())
        {
            return;
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        tray::hide_window(ctx, frame);
    }

    fn display_failed(&mut self, error: Error) {
        if self.brightness_write.is_none() {
            self.brightness = self.brightness_confirmed;
        }
        self.display_error = Some(error.into());
    }

    fn update_display_details(&mut self, status: DisplayStatus) {
        let Some(model) = device::model(&status.product_id) else {
            self.display_error =
                Some("The playback host returned an unrecognized USB identity.".into());
            return;
        };
        if !self
            .devices
            .as_ref()
            .is_ok_and(|devices| devices.contains(&model))
        {
            // The USB device changed while the host was reading it.
            return;
        }
        let format = model.format;
        self.set_display_format(format);
        self.brightness_confirmed = Some(status.brightness);
        if self.brightness_write.is_none() {
            self.brightness = Some(status.brightness);
        }
        self.display_details = Some(DisplayDetails {
            usb_id: model.product_id.into(),
            firmware: status.firmware,
            app: status.app,
        });
        self.display_error = None;
        let mut media = status.media.iter().map(String::as_str);
        let first = media.next();
        let second = media.next();
        // Media with shapes is stored on the display under its baked id.
        let shapes_hash = self
            .system_info
            .baked_hashes
            .get(format_key(format))
            .copied();
        let from_device = |name: &str| {
            let id = name.strip_prefix("RustyKanali-")?.split('.').next()?;
            let id = u128::from_str_radix(id, 16).ok()?;
            cache::find_shown(id, shapes_hash).filter(|item| item.target.format == format)
        };
        let full_or_left = first.and_then(from_device);
        let right = second.and_then(from_device);
        let has_media = full_or_left.as_ref().is_some_and(|first| {
            !first.target.half || right.as_ref().is_some_and(|item| item.target.half)
        });
        if self.service == ServiceState::Running && has_media {
            self.playback_status = PlaybackStatus::Playing;
        }
        if self.active.is_none() {
            match (full_or_left, right) {
                (Some(full), _) if !full.target.half => {
                    if self.choices[Slot::Full as usize].is_none() {
                        self.store_choice(Slot::Full, Choice::Cached(full.clone()));
                    }
                    self.active = Some(Layout::Full(full));
                }
                (Some(left), Some(right)) if left.target.half && left.target == right.target => {
                    let untouched = self.choices.iter().all(Option::is_none) && self.crop.is_none();
                    if !self.recent.iter().any(|tile| {
                        matches!(&tile.layout, Layout::Split(a, b) if a.id == left.id && b.id == right.id)
                    }) && cache::remember_split(left.id, right.id).is_ok() {
                        self.recent = cache::recent().into_iter()
                            .map(|layout| RecentTile::new(&self.events.context, layout)).collect();
                    }
                    if self.choices[Slot::Left as usize].is_none() {
                        self.store_choice(Slot::Left, Choice::Cached(left.clone()));
                    }
                    if self.choices[Slot::Right as usize].is_none() {
                        self.store_choice(Slot::Right, Choice::Cached(right.clone()));
                    }
                    self.active = Some(Layout::Split(left, right));
                    self.split |= untouched;
                }
                _ => {}
            }
        }
    }

    fn dispatch(&mut self) {
        if self.work_busy || self.service_busy {
            return;
        }
        let work = if let Some(key) = self.select_display.take() {
            Work::SelectDisplay(key)
        } else if self.can_control_display()
            && let Some(layout) = self.pending.take()
        {
            self.playback_status = PlaybackStatus::Working("Preparing media…".into(), None);
            Work::Apply(Box::new(layout))
        } else if self.can_control_display()
            && let Some(format) = self.bake_pending.take()
        {
            self.playback_status = PlaybackStatus::Working("Rendering shapes…".into(), None);
            Work::Bake(format)
        } else if let Some((level, deadline)) = self.brightness_write {
            if Instant::now() < deadline {
                self.events
                    .context
                    .request_repaint_after(deadline.saturating_duration_since(Instant::now()));
                return;
            }
            self.brightness_write = None;
            Work::SetBrightness(level)
        } else if std::mem::take(&mut self.read_display) {
            Work::ReadDisplay
        } else if std::mem::take(&mut self.list_requested) {
            Work::ListDisplays(self.display_generation)
        } else if self.can_control_display() && std::mem::take(&mut self.overlay_push) {
            Work::SetOverlay(self.overlay_config())
        } else if self.can_control_display()
            && self
                .display_retry
                .is_some_and(|retry| Instant::now() >= retry)
        {
            Work::ReadDisplay
        } else {
            return;
        };
        if matches!(work, Work::ReadDisplay) {
            self.display_retry = None;
        }
        self.work_busy = self.worker.send(work).is_ok();
        if !self.work_busy {
            let error = "The playback worker is unavailable.";
            self.playback_status = PlaybackStatus::Failed(error.into());
            self.toasts.push(Level::Error, error);
        }
    }

    fn store_choice(&mut self, slot: Slot, choice: Choice) {
        let index = slot as usize;
        self.previews[index] = load_thumbnail(&self.events.context, choice.recent());
        self.choices[index] = Some(choice);
    }

    fn select(&mut self, slot: Slot, choice: Choice) {
        self.store_choice(slot, choice);
        self.queue_layout(slot != Slot::Full);
    }

    fn queue_layout(&mut self, split: bool) {
        let Some(target) = Target::new(self.playback_format(), split) else {
            return;
        };
        let selection = if split {
            self.choices[Slot::Left as usize]
                .clone()
                .zip(self.choices[Slot::Right as usize].clone())
                .map(|(left, right)| Layout::Split(left, right))
        } else {
            self.choices[Slot::Full as usize].clone().map(Layout::Full)
        };
        if let Some(layout) = selection
            && layout.items().all(|item| item.recent().target == target)
        {
            self.pending = Some(layout);
        }
    }

    fn play_recent(&mut self, layout: Layout<Recent>) {
        match layout {
            Layout::Full(item) => {
                self.split = false;
                self.select(Slot::Full, Choice::Cached(item));
            }
            Layout::Split(left, right) => {
                self.split = true;
                self.store_choice(Slot::Left, Choice::Cached(left));
                self.store_choice(Slot::Right, Choice::Cached(right));
                self.queue_layout(true);
            }
        }
        // The Display card is laid out before Recent media.
        self.events
            .context
            .request_discard("Recent media changed the Display card");
        self.events.context.request_repaint();
    }
    fn choose_media(&mut self, slot: Slot) {
        let Some(target) = Target::new(self.playback_format(), slot != Slot::Full) else {
            return;
        };
        let path = rfd::FileDialog::new()
            .set_title(match slot {
                Slot::Full => "Choose media for the cooler",
                Slot::Left => "Choose media for side A",
                Slot::Right => "Choose media for side B",
            })
            .add_filter(
                "Local media",
                &[
                    "png", "jpg", "jpeg", "bmp", "gif", "mp4", "mov", "mkv", "webm", "avi",
                ],
            )
            .pick_file();
        let Some(path) = path else { return };
        self.next_preview += 1;
        let id = self.next_preview;
        self.crop = Some(CropDialog {
            id,
            slot,
            target,
            editor: None,
        });
        self.events.work(move |events| {
            let preview = render::preview(&path, |command| events.spawn_owned(command));
            events.send(Event::PreviewDone(id, path, preview));
        });
    }

    fn crop_dialog(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &mut self.crop else { return };
        let result = if let Some(editor) = &mut dialog.editor {
            editor.show(ctx)
        } else {
            let modal = view::editor_modal("preview-loading").show(ctx, |ui| {
                ui.set_min_width(260.0);
                section(ui, "Opening media…");
                show_progress(ui, None);
                ui.button("Cancel").clicked()
            });
            (modal.inner || modal.should_close()).then_some(None)
        };
        if let Some(result) = result {
            let slot = dialog.slot;
            self.crop = None;
            if let Some(source) = result {
                if let Framing::Fit { background } = source.framing {
                    self.background = background;
                }
                self.select(slot, Choice::Source(source));
            }
        }
    }

    fn settings_page(&mut self, ui: &mut egui::Ui) {
        heading(ui, "Settings");
        ui.add_space(8.0);
        ui.vertical(|ui| {
            ui.set_max_width(settings_ui::MAX_WIDTH);
            settings_ui::tabs(ui, &mut self.settings_tab);
            match self.settings_tab {
                SettingsTab::Display => settings_ui::card(ui, |ui| self.device_card(ui)),
                SettingsTab::Playback => {
                    settings_ui::card(ui, |ui| self.service_card(ui));
                    settings_ui::card(ui, |ui| self.ffmpeg_card(ui));
                }
                SettingsTab::App => {
                    settings_ui::card(ui, |ui| self.general_card(ui));
                    settings_ui::card(ui, |ui| self.backup_card(ui));
                }
            }
        });
    }

    fn service_card(&mut self, ui: &mut egui::Ui) {
        // The Linux package installs the unit. Enabling it starts the service
        // now and at every boot.
        let (heading, install, uninstall) = if cfg!(windows) {
            ("Background service", "Install service", "Uninstall service")
        } else {
            ("System service", "Enable service", "Disable service")
        };
        let chip = match self.service {
            ServiceState::Running => ("Running", GREEN),
            ServiceState::Stopped => ("Stopped", AMBER),
            ServiceState::Starting => ("Starting", AMBER),
            ServiceState::Stopping => ("Stopping", AMBER),
            ServiceState::Absent => ("Not installed", MUTED),
            ServiceState::Unavailable => ("Unavailable", AMBER),
        };
        card_heading(ui, heading, Some(chip), |_| {});
        let idle = !self.service_busy && !self.work_busy;
        setting(
            ui,
            "Service",
            Some("Keeps the display playing when this window is closed"),
            |ui| {
                let (title, change) =
                    if matches!(self.service, ServiceState::Running | ServiceState::Stopping) {
                        ("Stop service", ServiceChange::Stop)
                    } else {
                        ("Start service", ServiceChange::Start)
                    };
                let enabled =
                    idle && matches!(self.service, ServiceState::Running | ServiceState::Stopped);
                if settings_ui::button(ui, title, enabled).clicked() {
                    self.change_service(change);
                }
            },
        );
        // On Linux an enabled service always starts at boot.
        #[cfg(windows)]
        {
            let label = "Start with Windows";
            setting(
                ui,
                label,
                Some("Starts the service when Windows starts"),
                |ui| {
                    let on = self.service.installed() && self.service_autostart == Some(true);
                    let enabled =
                        idle && self.service.installed() && self.service_autostart.is_some();
                    if toggle_switch(ui, label, on, enabled) {
                        self.change_service(ServiceChange::Startup(!on));
                    }
                },
            );
        }
        setting(
            ui,
            "Installation",
            Some("Installs the service for this PC"),
            |ui| {
                let action = self.service.action();
                let title = match (self.service_busy, action) {
                    (true, _) => "Working…",
                    (_, Some(true)) => install,
                    (_, Some(false)) => uninstall,
                    _ => "Manage service",
                };
                // Only the installed copy can become the service.
                let blocked = action == Some(true) && !self.installed_copy;
                if settings_ui::button(ui, title, action.is_some() && idle && !blocked)
                    .on_disabled_hover_text(if blocked { service::NOT_INSTALLED } else { "" })
                    .clicked()
                    && let Some(install) = action
                {
                    self.change_service(if install {
                        ServiceChange::Install
                    } else {
                        ServiceChange::Uninstall
                    });
                }
            },
        );
    }

    fn general_card(&mut self, ui: &mut egui::Ui) {
        card_heading(ui, "General", None, |_| {});
        let label = "Check for updates";
        setting(
            ui,
            label,
            Some("Looks for a new RustyKanali release on GitHub"),
            |ui| {
                if toggle_switch(ui, label, self.update_checks, true) {
                    let enabled = !self.update_checks;
                    match settings::set_update_checks(enabled) {
                        Ok(()) => {
                            self.update_checks = enabled;
                            self.update_available = None;
                            self.next_update = Instant::now();
                        }
                        Err(error) => self.toasts.push(Level::Error, error.to_string()),
                    }
                }
                let title = if self.update_busy {
                    "Checking…"
                } else {
                    "Check now"
                };
                if settings_ui::button(ui, title, !self.update_busy).clicked() {
                    self.start_update_check(true);
                }
            },
        );
        let label = "Keep running in the tray";
        setting(
            ui,
            label,
            Some("Closing the window hides it to the tray"),
            |ui| {
                if toggle_switch(ui, label, self.close_to_tray, true) {
                    let enabled = !self.close_to_tray;
                    match settings::set_close_to_tray(enabled) {
                        Ok(()) => self.close_to_tray = enabled,
                        Err(error) => self.toasts.push(Level::Error, error.to_string()),
                    }
                }
            },
        );
        // The Linux package adds the app to the desktop's application menu.
        #[cfg(windows)]
        setting(
            ui,
            "App shortcut",
            Some("Adds a shortcut to the folder you choose"),
            |ui| {
                if settings_ui::button(ui, "Create shortcut…", !self.shortcut_busy).clicked()
                    && let Some(directory) = rfd::FileDialog::new()
                        .set_title("Choose where to create the RustyKanali shortcut")
                        .pick_folder()
                {
                    self.shortcut_busy = true;
                    self.events.work(move |events| {
                        events.send(Event::ShortcutDone(tasks::create_shortcut(directory)));
                    });
                }
            },
        );
    }

    fn backup_card(&mut self, ui: &mut egui::Ui) {
        card_heading(ui, "Backup and restore", None, |_| {});
        let idle = !self.backup_busy && !self.work_busy;
        let (create, restore) = if self.backup_busy {
            ("Working…", "Working…")
        } else {
            ("Create backup…", "Restore…")
        };
        setting(
            ui,
            "Back up everything",
            Some("Settings, layouts, web sources and media"),
            |ui| {
                if settings_ui::button(ui, create, idle).clicked()
                    && let Some(target) = rfd::FileDialog::new()
                        .set_title("Save a RustyKanali backup")
                        .set_file_name(backup::file_name(chrono::Local::now().date_naive()))
                        .add_filter("Backup", &["zip"])
                        .save_file()
                {
                    let target = backup::with_zip_extension(target);
                    // What the display plays now, so a restore can play it again.
                    let playing: Vec<u128> = self
                        .active
                        .as_ref()
                        .map(|layout| layout.items().map(|item| item.id).collect())
                        .unwrap_or_default();
                    self.backup_busy = true;
                    self.events.work(move |events| {
                        events.send(Event::BackupCreated(backup::create(&target, &playing)));
                    });
                }
            },
        );
        setting(
            ui,
            "Restore from backup",
            Some("Replaces settings and media with a backup"),
            |ui| {
                if settings_ui::button(ui, restore, idle).clicked()
                    && let Some(path) = rfd::FileDialog::new()
                        .set_title("Choose a RustyKanali backup")
                        .add_filter("Backup", &["zip"])
                        .pick_file()
                {
                    self.backup_busy = true;
                    self.events.work(move |events| {
                        let manifest = backup::inspect(&path);
                        events.send(Event::BackupInspected(path, manifest));
                    });
                }
            },
        );
        settings_ui::divider(ui);
        ui.add_space(8.0);
        ui.label(
            RichText::new(
                "Backups contain web source header values such as API keys in plain text.",
            )
            .size(12.5)
            .color(AMBER),
        );
    }

    /// Asks before a restore replaces the settings.
    fn restore_dialog(&mut self, ctx: &egui::Context) {
        let Some((path, manifest)) = &self.restore_confirm else {
            return;
        };
        let created = chrono::DateTime::parse_from_rfc3339(&manifest.created).map_or_else(
            |_| manifest.created.clone(),
            |time| time.format("%Y-%m-%d %H:%M").to_string(),
        );
        let mut restore = false;
        let mut cancel = false;
        let modal = view::editor_modal("backup-restore").show(ctx, |ui| {
            ui.set_width(420.0);
            ui.label(RichText::new("Restore this backup?").size(17.0).strong());
            ui.add_space(4.0);
            ui.label(format!(
                "Made {created} with RustyKanali {}.",
                manifest.app_version
            ));
            ui.label("Your settings, layouts and web sources are replaced.");
            ui.label(format!(
                "Your media library is replaced with the {} media in the backup. Media added after this backup is removed from it. Your original files stay.",
                manifest.media()
            ));
            if !manifest.playing.is_empty() {
                ui.label("The display plays what it played when the backup was made.");
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                cancel = ui.button("Cancel").clicked();
                restore = ui.add(view::primary("Restore")).clicked();
            });
        });
        if restore {
            let path = path.clone();
            self.backup_busy = true;
            self.events.work(move |events| {
                events.send(Event::BackupRestored(backup::restore(&path)));
            });
        }
        if restore || cancel || modal.should_close() {
            self.restore_confirm = None;
        }
    }

    /// Asks before a Recent tile's prepared media is deleted.
    fn remove_recent_dialog(&mut self, ctx: &egui::Context) {
        let Some(layout) = &self.remove_recent else {
            return;
        };
        let name = view::layout_name(layout);
        let mut remove = false;
        let mut cancel = false;
        let modal = view::editor_modal("remove-recent").show(ctx, |ui| {
            ui.set_width(400.0);
            ui.label(
                RichText::new(format!("Remove \"{name}\" from Recent?"))
                    .size(17.0)
                    .strong(),
            );
            ui.add_space(4.0);
            ui.label("The prepared copy is deleted. Your original file stays.");
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                cancel = ui.button("Cancel").clicked();
                remove = ui.add(view::primary("Remove")).clicked();
            });
        });
        if remove && let Some(layout) = self.remove_recent.take() {
            match cache::remove(&layout) {
                Ok(()) => {
                    let context = self.events.context.clone();
                    self.recent = cache::recent()
                        .into_iter()
                        .map(|item| RecentTile::new(&context, item))
                        .collect();
                    self.toasts
                        .push(Level::Success, format!("Removed \"{name}\" from Recent."));
                }
                Err(error) => self.toasts.push(
                    Level::Error,
                    format!("Could not remove \"{name}\" from Recent. {error}"),
                ),
            }
        } else if cancel || modal.should_close() {
            self.remove_recent = None;
        }
    }

    /// Plays the media the backup played, as a click on its Recent tile
    /// would. That also paints the restored shapes in. Returns why it did
    /// not play.
    fn play_restored(&mut self, ids: &[u128]) -> Option<&'static str> {
        if ids.is_empty() {
            return None;
        }
        let items: Option<Vec<Recent>> =
            ids.iter().map(|id| cache::find_shown(*id, None)).collect();
        let layout = match items.as_deref() {
            Some([full]) => Layout::Full(full.clone()),
            Some([left, right]) => Layout::Split(left.clone(), right.clone()),
            _ => {
                return Some("The media the backup played is missing, so playback did not change.");
            }
        };
        if !self.can_control_display() {
            return Some("Connect the display to play the backup's media.");
        }
        let split = matches!(layout, Layout::Split(..));
        let fits = Target::new(self.playback_format(), split)
            .is_some_and(|target| layout.items().all(|item| item.target == target));
        if !fits {
            return Some(
                "The backup's media is for another display size, so playback did not change.",
            );
        }
        self.play_recent(layout);
        None
    }

    /// Reads the restored settings and media library as at start, then
    /// sends the restored overlay to the display.
    fn reload_settings(&mut self) {
        match settings::system_info() {
            Ok(info) => self.system_info = info,
            Err(error) => log::warn!("Could not read the restored system info. {error}"),
        }
        self.update_checks = settings::update_checks().unwrap_or(true);
        self.close_to_tray = settings::close_to_tray().unwrap_or(true);
        self.automatic_encoder = settings::automatic_ffmpeg().unwrap_or(true);
        self.encoder = settings::configured_ffmpeg().ok().flatten();
        self.folder = self
            .encoder
            .as_ref()
            .and_then(|path| path.parent().map(PathBuf::from))
            .or_else(|| settings::default_install_folder().ok());
        let context = self.events.context.clone();
        self.recent = cache::recent()
            .into_iter()
            .map(|item| RecentTile::new(&context, item))
            .collect();
        self.recent_offset = 0.0;
        // The chosen media may be gone with the replaced library. Reading
        // the display finds what it plays again.
        self.choices = [None, None, None];
        self.previews = [None, None, None];
        self.read_display = true;
        self.editor = Editor::default();
        self.web_responses.clear();
        self.web_values.clear();
        self.web_busy.clear();
        self.web_requested = false;
        // Also when off, so a display that showed the old overlay stops.
        self.push_overlay();
    }

    fn change_service(&mut self, change: ServiceChange) {
        self.service_busy = true;
        self.events.work(move |events| {
            events.send(Event::ServiceDone {
                change,
                result: tasks::manage_service(change),
            });
        });
    }

    fn device_card(&mut self, ui: &mut egui::Ui) {
        let chip = match &self.devices {
            Ok(devices) if !devices.is_empty() => ("Connected", GREEN),
            Ok(_) => ("No display", MUTED),
            Err(_) => ("USB error", AMBER),
        };
        let mut refresh = false;
        card_heading(ui, "Displays", Some(chip), |ui| {
            refresh = settings_ui::button(ui, "Refresh", true).clicked();
        });
        if refresh {
            self.refresh();
            self.read_display = self.can_control_display();
            self.list_requested = self
                .devices
                .as_ref()
                .is_ok_and(|devices| !devices.is_empty());
        }
        let devices = match &self.devices {
            Ok(devices) if !devices.is_empty() => devices.clone(),
            Ok(_) => {
                settings_ui::divider(ui);
                status_dot(ui, MUTED, "No supported TRYX display connected");
                return;
            }
            Err(error) => {
                settings_ui::divider(ui);
                status_dot(ui, AMBER, error.message());
                return;
            }
        };
        for (index, model) in devices.iter().enumerate() {
            let verified = self
                .display_details
                .as_ref()
                .filter(|display| {
                    display.usb_id == model.product_id
                        && devices
                            .iter()
                            .filter(|candidate| candidate.product_id == model.product_id)
                            .count()
                            == 1
                })
                .map(|display| (display.firmware.clone(), display.app.clone()));
            let name = model.name;
            let (width, height) = model.format.dimensions();
            let layouts = if model.format.supports_split() {
                "Full screen and split screen"
            } else {
                "Full screen"
            };
            let mut summary = vec![format!("{width} × {height}")];
            match &verified {
                Some((firmware, _)) if !firmware.is_empty() => {
                    summary.push(format!("firmware {firmware}"));
                }
                Some(_) => {}
                None => summary.push("not verified yet".into()),
            }
            summary.push(layouts.to_lowercase());
            let title = if verified.is_some() {
                format!("TRYX {name}")
            } else {
                name.to_owned()
            };
            let open = self.display_details_open.contains(&index);
            let mut toggle = false;
            setting(ui, &title, Some(&summary.join(" · ")), |ui| {
                let label = if open { "Hide details" } else { "Details" };
                toggle = settings_ui::button(ui, label, true).clicked();
            });
            if toggle && !self.display_details_open.remove(&index) {
                self.display_details_open.insert(index);
            }
            if open {
                let usb_id = model.product_id.to_ascii_uppercase();
                let mut rows = vec![
                    ("USB ID", format!("391A:{usb_id}")),
                    ("Connection", "USB printer interface".to_owned()),
                    ("Resolution", format!("{width} × {height}")),
                    ("Playback layouts", layouts.to_owned()),
                ];
                if let Some((firmware, app)) = verified {
                    if !firmware.is_empty() {
                        rows.push(("Firmware", firmware));
                    }
                    if !app.is_empty() {
                        rows.push(("Device app", app));
                    }
                }
                settings_ui::details(ui, ("display-device", index), &rows);
            }
        }
        self.display_selector(ui);
        if let Some(error) = &self.display_error {
            ui.label(RichText::new(error).color(AMBER));
        }
    }

    fn display_selector(&mut self, ui: &mut egui::Ui) {
        let list = &self.display_list;
        let enabled = !self.work_busy && !self.service_busy;
        let mut selected = None;
        match list.verified.as_slice() {
            displays if displays.len() > 1 => {
                let current = list
                    .current()
                    .and_then(|key| displays.iter().position(|display| display.key == key));
                let labels: Vec<String> = (0..displays.len())
                    .map(|index| display_label(displays, index))
                    .collect();
                setting(
                    ui,
                    "Playback display",
                    Some("Used when more than one display is connected"),
                    |ui| {
                        ui.add_enabled_ui(enabled, |ui| {
                            let shown = current.map_or_else(
                                || "Choose a display".to_owned(),
                                |index| labels[index].clone(),
                            );
                            dropdown::dropdown(
                                ui,
                                "playback-display",
                                shown,
                                220.0,
                                dropdown::MIN_LIST_WIDTH,
                                dropdown::Look::Field,
                                |ui| {
                                    dropdown::list(ui, |ui| {
                                        for (index, label) in labels.iter().enumerate() {
                                            if dropdown::option(
                                                ui,
                                                current == Some(index),
                                                label,
                                                None,
                                            ) {
                                                selected = Some(displays[index].key.clone());
                                            }
                                        }
                                    });
                                },
                            );
                        });
                    },
                );
            }
            [display]
                if list
                    .selected
                    .as_ref()
                    .is_some_and(|key| key != &display.key) =>
            {
                setting(
                    ui,
                    "Selected display is disconnected",
                    Some("Play on the display that is connected now"),
                    |ui| {
                        if settings_ui::button(ui, "Use connected display", enabled).clicked() {
                            selected = Some(display.key.clone());
                        }
                    },
                );
            }
            _ => {}
        }
        if let Some(key) = selected {
            self.pending = None;
            self.brightness_write = None;
            self.crop = None;
            self.select_display = Some(key);
        }
    }
    fn ffmpeg_card(&mut self, ui: &mut egui::Ui) {
        let chip = match self.ffmpeg_status {
            Some(true) => Some(("Works", GREEN)),
            Some(false) => Some(("Failed", AMBER)),
            None => None,
        };
        card_heading(ui, "FFmpeg", chip, |_| {});
        let idle = self.encoder_job.is_none();
        let label = "Find FFmpeg automatically";
        setting(
            ui,
            label,
            Some("Uses the FFmpeg on the system PATH"),
            |ui| {
                if toggle_switch(ui, label, self.automatic_encoder, idle) {
                    let enabled = !self.automatic_encoder;
                    match settings::set_automatic_ffmpeg(enabled) {
                        Ok(()) => self.automatic_encoder = enabled,
                        Err(error) => self.toasts.push(Level::Error, error.to_string()),
                    }
                }
            },
        );
        let download_to = self
            .folder
            .clone()
            .filter(|folder| ffmpeg::folder_is_empty(folder));
        let (label, location) = if self.automatic_encoder {
            (
                "Search location",
                std::env::var_os("RUSTYKANALI_FFMPEG")
                    .map(|path| path.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "System PATH".into()),
            )
        } else if let Some(folder) = &download_to {
            ("Download folder", folder.display().to_string())
        } else if let Some(encoder) = &self.encoder {
            ("Selected executable", encoder.display().to_string())
        } else {
            (
                "Selected executable",
                "Choose a folder containing FFmpeg".into(),
            )
        };
        settings_ui::divider(ui);
        ui.add_space(10.0);
        ui.label(RichText::new(label).size(13.5).color(TEXT));
        ui.add_space(4.0);
        Frame::new()
            .fill(INSET)
            .corner_radius(7)
            .inner_margin(egui::Margin::symmetric(10, 7))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.add(Label::new(RichText::new(location).size(12.5).color(MUTED)).wrap());
            });
        ui.add_space(8.0);
        // The actions sit at the right, the one used most at the far right.
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), 30.0),
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let testing = matches!(self.encoder_job, Some(EncoderJob::Testing));
                if (self.automatic_encoder || self.encoder.is_some())
                    && settings_ui::button(
                        ui,
                        if testing { "Testing…" } else { "Test FFmpeg" },
                        idle,
                    )
                    .clicked()
                {
                    self.encoder_job = Some(EncoderJob::Testing);
                    self.events
                        .work(|events| events.send(Event::FfmpegCheck(ffmpeg::check())));
                }
                // Linux distributions package FFmpeg, so only Windows downloads it.
                #[cfg(windows)]
                if !self.automatic_encoder
                    && let Some(folder) = download_to
                    && ui
                        .add_enabled(idle, primary("Download FFmpeg").min_size(vec2(0.0, 30.0)))
                        .clicked()
                {
                    self.encoder_job = Some(EncoderJob::Downloading(None));
                    self.events.work(move |events| {
                        let result = ffmpeg::download(&folder, |progress| {
                            events.send(Event::DownloadProgress(progress))
                        })
                        .and_then(|executable| Ok(settings::set_ffmpeg(&executable)?));
                        events.send(Event::DownloadDone(result));
                    });
                }
                if !self.automatic_encoder
                    && settings_ui::button(ui, "Choose folder…", idle).clicked()
                {
                    self.browse_encoder();
                }
            },
        );
        if let Some(EncoderJob::Downloading(progress)) = &self.encoder_job {
            let (label, fraction) = download_progress(progress.as_ref());
            ui.label(RichText::new(label).color(MUTED));
            ui.add(
                ProgressBar::new(fraction.unwrap_or(0.35))
                    .fill(ACCENT)
                    .animate(fraction.is_none()),
            );
        }
    }

    fn browse_encoder(&mut self) {
        let mut picker = rfd::FileDialog::new().set_title("Choose an FFmpeg folder");
        if let Some(folder) = self.folder.as_ref().filter(|folder| folder.is_dir()) {
            picker = picker.set_directory(folder);
        }
        let Some(folder) = picker.pick_folder() else {
            return;
        };
        let executable = [
            folder.join(settings::FFMPEG),
            folder.join("bin").join(settings::FFMPEG),
        ]
        .into_iter()
        .find(|candidate| candidate.is_file());
        if let Some(executable) = executable {
            let result = settings::set_ffmpeg(&executable).map_err(|error| error.to_string());
            if result.is_ok() {
                self.encoder = Some(executable);
                self.folder = Some(folder);
            }
            self.toasts.result(result, "FFmpeg location saved.");
        } else if ffmpeg::folder_is_empty(&folder) {
            self.folder = Some(folder);
        } else {
            self.toasts.push(
                Level::Warning,
                "Choose a folder containing FFmpeg or an empty folder for download.",
            );
        }
    }

    fn poll_updates(&mut self, ctx: &egui::Context) {
        if !self.update_checks || self.update_busy {
            return;
        }
        let now = Instant::now();
        if now >= self.next_update {
            self.start_update_check(false);
        } else {
            ctx.request_repaint_after(self.next_update.saturating_duration_since(now));
        }
    }

    /// Downloads the installer of the available update.
    fn download_update(&mut self) {
        let Some(installer) = self
            .update_available
            .as_ref()
            .and_then(|release| release.installer.clone())
        else {
            return;
        };
        self.update_download = Some(None);
        self.events.work(move |events| {
            let result = update::download(&installer, |progress| {
                events.send(Event::UpdateProgress(progress))
            });
            events.send(Event::UpdateDownloaded(result));
        });
    }

    fn run_installer(&self, installer: &std::path::Path) -> crate::error::Result<()> {
        #[cfg(windows)]
        return update::install(installer);
        #[cfg(not(windows))]
        {
            let _ = installer;
            Err("Update RustyKanali with your package manager.".into())
        }
    }

    /// Closes the window and ends the app.
    fn quit(&mut self) {
        self.quitting = true;
        self.events
            .context
            .send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn start_update_check(&mut self, manual: bool) {
        self.update_busy = true;
        self.next_update = Instant::now() + Duration::from_secs(12 * 60 * 60);
        self.events.work(move |events| {
            let result = tasks::check_for_update();
            events.send(Event::UpdateChecked { manual, result });
        });
    }
}

fn display_label(displays: &[device::VerifiedDisplay], index: usize) -> String {
    let display = &displays[index];
    let model = device::device_model(&display.id).unwrap_or("TRYX display");
    let id = display.id.to_ascii_uppercase();
    if displays
        .iter()
        .filter(|other| other.id == display.id)
        .count()
        > 1
    {
        let ordinal = displays[..=index]
            .iter()
            .filter(|other| other.id == display.id)
            .count();
        format!("{model} · {id} ({ordinal})")
    } else {
        format!("{model} · {id}")
    }
}

impl eframe::App for Desktop {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        while let Ok(event) = self.inbox.try_recv() {
            self.event(event);
        }
        self.close_to_tray(ctx, frame);
        if std::mem::take(&mut self.show_window) {
            tray::show_window(ctx, frame);
        }
        if Instant::now() >= self.next_refresh {
            self.refresh();
        }
        ctx.request_repaint_after(self.next_refresh.saturating_duration_since(Instant::now()));
        self.render_window(ctx);
        self.poll_updates(ctx);
        self.crop_dialog(ctx);
        self.restore_dialog(ctx);
        self.remove_recent_dialog(ctx);
        self.sensors_wanted = self.page == Page::SystemInfo;
        if self.page != Page::SystemInfo {
            self.web_requested = false;
        }
        self.poll_overlay();
        self.dispatch();
        self.toasts.show(ctx);
        let menu = self.tray.is_some().then(|| self.tray_menu());
        if let (Some(tray), Some(menu)) = (&mut self.tray, menu) {
            tray.set_menu(&menu);
        }
    }
}

fn card(ui: &mut egui::Ui, content: impl FnOnce(&mut egui::Ui)) {
    Frame::new()
        .fill(SURFACE)
        .stroke(egui::Stroke::new(1.0_f32, BORDER))
        .corner_radius(14)
        .inner_margin(egui::Margin::symmetric(20, 14))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            content(ui);
        });
    ui.add_space(4.0);
}

fn heading(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(32.0).strong());
}

fn section(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(17.0).strong());
}

fn update_progress(progress: Option<&DownloadProgress>) -> (String, Option<f32>) {
    match progress {
        None => ("Connecting to GitHub…".into(), None),
        Some(DownloadProgress::Verifying) => ("Verifying the update…".into(), Some(1.0)),
        Some(DownloadProgress::Transfer {
            received,
            total: Some(total),
        }) => {
            let fraction = (*received as f32 / *total as f32).min(1.0);
            (
                format!("Downloading the update · {:.0}%", fraction * 100.0),
                Some(fraction),
            )
        }
        Some(DownloadProgress::Transfer { received, .. }) => (
            format!(
                "Downloading the update · {:.1} MiB",
                *received as f64 / 1048576.0
            ),
            None,
        ),
    }
}

fn download_progress(progress: Option<&DownloadProgress>) -> (String, Option<f32>) {
    let mib = |bytes| bytes as f64 / 1048576.0;
    match progress {
        None => ("Connecting to Gyan.dev…".into(), None),
        Some(DownloadProgress::Verifying) => ("Verifying and installing FFmpeg…".into(), Some(1.0)),
        Some(DownloadProgress::Transfer {
            received,
            total: None,
        }) => (
            format!("Downloading FFmpeg · {:.1} MiB", mib(*received)),
            None,
        ),
        Some(DownloadProgress::Transfer {
            received,
            total: Some(total),
        }) => {
            let fraction = (*received as f32 / *total as f32).min(1.0);
            (
                format!(
                    "Downloading FFmpeg · {:.0}% · {:.1} / {:.1} MiB",
                    fraction * 100.0,
                    mib(*received),
                    mib(*total)
                ),
                Some(fraction),
            )
        }
    }
}

#[cfg(test)]
#[path = "../../tests/desktop/app.rs"]
mod tests;
