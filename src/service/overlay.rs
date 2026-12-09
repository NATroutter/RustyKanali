//! The live overlay that the playback host keeps on the display.
//!
//! The host sends the layout (201) after every media change, because the
//! media activation clears it, and then new label texts (300) once per
//! interval from the keepalive loop. A background thread reads the sensors,
//! so a slow sensor source never delays the keepalive pings.

use std::collections::HashMap;
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use chrono::{Local, NaiveDateTime};

use super::ipc::OverlayConfig;
use crate::device::Session;
use crate::error::{Context, Result};
use crate::overlay::model::{TextKind, WebSource};
use crate::overlay::text::{self, Values};
use crate::overlay::{firmware, link};
use crate::sensors::{Reader, Reading};
use crate::settings;

/// Creates the sensor reader for a sensor source on the sampling thread.
type MakeReader = fn(&str) -> Reader;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Sampled {
    metrics: Vec<String>,
    interval: Duration,
    values: HashMap<String, Reading>,
}

/// Reads sensors on its own thread once per interval. Dropping it ends the
/// thread after its current read.
struct Sampler {
    /// The sensor source the thread reads. A new source needs a new thread.
    source: String,
    shared: Arc<Mutex<Sampled>>,
    wake: SyncSender<()>,
}

impl Sampler {
    fn start(make: MakeReader, source: String, metrics: Vec<String>, interval: Duration) -> Self {
        let shared = Arc::new(Mutex::new(Sampled {
            metrics,
            interval,
            values: HashMap::new(),
        }));
        let (wake, woken) = mpsc::sync_channel(1);
        let state = Arc::clone(&shared);
        let address = source.clone();
        let started = std::thread::Builder::new()
            .name("sensor sampler".into())
            .spawn(move || {
                let mut reader = make(&address);
                loop {
                    let (metrics, interval) = {
                        let sampled = lock(&state);
                        (sampled.metrics.clone(), sampled.interval)
                    };
                    let values = reader.read(&metrics);
                    lock(&state).values = values;
                    if let Err(RecvTimeoutError::Disconnected) = woken.recv_timeout(interval) {
                        return;
                    }
                }
            });
        if let Err(error) = started {
            log::warn!("Could not start reading the sensors. {error}");
        }
        Self {
            source,
            shared,
            wake,
        }
    }

    /// Changes what the thread reads and reads again at once.
    fn update(&self, metrics: Vec<String>, interval: Duration) {
        {
            let mut sampled = lock(&self.shared);
            sampled.metrics = metrics;
            sampled.interval = interval;
        }
        let _ = self.wake.try_send(());
    }

    fn latest(&self) -> HashMap<String, Reading> {
        lock(&self.shared).values.clone()
    }
}

/// Requests one web source and returns its JSON body.
type FetchSource = fn(&WebSource) -> std::result::Result<serde_json::Value, String>;

fn fetch_body(source: &WebSource) -> std::result::Result<serde_json::Value, String> {
    crate::web::fetch(source).map(|fetched| fetched.body)
}

/// Failures in a row after which a source's value is dropped, so its
/// elements show their fallback.
const FAILURES_TO_CLEAR: u8 = 3;
/// How long the thread waits when no source is scheduled.
const IDLE_WAIT: Duration = Duration::from_secs(3600);

struct Scheduled {
    source: WebSource,
    next: Instant,
    failures: u8,
}

struct WebState {
    sources: Vec<Scheduled>,
    values: text::WebValues,
}

/// Requests web sources on its own thread, each once per its refresh time.
/// Dropping it ends the thread after its current request.
struct WebFetcher {
    /// The thread has its own copy. Tests run passes with this one.
    #[cfg_attr(not(test), allow(dead_code))]
    fetch: FetchSource,
    shared: Arc<Mutex<WebState>>,
    wake: SyncSender<()>,
    /// Ends with the thread. Kept so `new` alone works in tests.
    woken: Option<mpsc::Receiver<()>>,
}

impl WebFetcher {
    /// A fetcher without its thread.
    fn new(fetch: FetchSource, sources: Vec<WebSource>) -> Self {
        let now = Instant::now();
        let (wake, woken) = mpsc::sync_channel(1);
        Self {
            fetch,
            shared: Arc::new(Mutex::new(WebState {
                sources: sources
                    .into_iter()
                    .map(|source| Scheduled {
                        source,
                        next: now,
                        failures: 0,
                    })
                    .collect(),
                values: text::WebValues::new(),
            })),
            wake,
            woken: Some(woken),
        }
    }

    fn start(fetch: FetchSource, sources: Vec<WebSource>) -> Self {
        let mut fetcher = Self::new(fetch, sources);
        let Some(woken) = fetcher.woken.take() else {
            return fetcher;
        };
        let state = Arc::clone(&fetcher.shared);
        let started = std::thread::Builder::new()
            .name("web sources".into())
            .spawn(move || {
                loop {
                    pass(&state, fetch, Instant::now());
                    let wait = lock(&state)
                        .sources
                        .iter()
                        .map(|scheduled| scheduled.next)
                        .min()
                        .map_or(IDLE_WAIT, |next| {
                            next.saturating_duration_since(Instant::now())
                        });
                    if let Err(RecvTimeoutError::Disconnected) = woken.recv_timeout(wait) {
                        return;
                    }
                }
            });
        if let Err(error) = started {
            log::warn!("Could not start requesting web sources. {error}");
        }
        fetcher
    }

    /// Replaces the sources. New and changed ones are requested at once.
    /// Removed and changed ones lose their values, so their elements show
    /// the fallback until a request of the new definition works.
    fn update(&self, sources: Vec<WebSource>) {
        let now = Instant::now();
        {
            let mut state = lock(&self.shared);
            let mut old = std::mem::take(&mut state.sources);
            let mut kept = Vec::new();
            state.sources = sources
                .into_iter()
                .map(
                    |source| match old.iter().position(|scheduled| scheduled.source == source) {
                        Some(index) => {
                            kept.push(source.name.clone());
                            old.swap_remove(index)
                        }
                        None => Scheduled {
                            source,
                            next: now,
                            failures: 0,
                        },
                    },
                )
                .collect();
            state.values.retain(|name, _| kept.contains(name));
        }
        let _ = self.wake.try_send(());
    }

    fn latest(&self) -> text::WebValues {
        lock(&self.shared).values.clone()
    }

    /// Runs one pass on the calling thread with every source due.
    #[cfg(test)]
    fn round(&self) {
        let longest = u64::from(crate::overlay::model::MAX_REFRESH);
        let later = Instant::now() + Duration::from_secs(longest + 1);
        pass(&self.shared, self.fetch, later);
    }
}

/// Requests every source due at `now`. The lock is not held while a request
/// runs, so `latest` never waits for the network.
fn pass(state: &Mutex<WebState>, fetch: FetchSource, now: Instant) {
    let due: Vec<WebSource> = lock(state)
        .sources
        .iter()
        .filter(|scheduled| scheduled.next <= now)
        .map(|scheduled| scheduled.source.clone())
        .collect();
    for source in due {
        let result = fetch(&source);
        let mut state = lock(state);
        let state = &mut *state;
        // The source may have changed or gone while the request ran.
        let Some(scheduled) = state
            .sources
            .iter_mut()
            .find(|scheduled| scheduled.source == source)
        else {
            continue;
        };
        scheduled.next = Instant::now() + Duration::from_secs(u64::from(source.refresh_seconds));
        match result {
            Ok(body) => {
                scheduled.failures = 0;
                state.values.insert(source.name.clone(), body);
            }
            Err(error) => {
                log::warn!("Web source \"{}\" failed. {error}", source.name);
                scheduled.failures = scheduled.failures.saturating_add(1);
                if scheduled.failures >= FAILURES_TO_CLEAR {
                    state.values.remove(&source.name);
                }
            }
        }
    }
}

/// The overlay state of the playback host.
pub struct Overlay {
    config: Option<OverlayConfig>,
    make: MakeReader,
    sampler: Option<Sampler>,
    fetch: FetchSource,
    web: Option<WebFetcher>,
    /// Whether the display shows the layout.
    shown: bool,
    /// When the next text update is due.
    next: Option<Instant>,
}

impl Overlay {
    /// The service restores its saved overlay. The desktop's worker starts
    /// empty and gets the overlay from the desktop.
    pub fn load(host_is_service: bool) -> Self {
        let mut overlay = Self::with_reader(Reader::new, fetch_body);
        if host_is_service {
            match settings::overlay() {
                Ok(config) => overlay.config = config,
                Err(error) => log::warn!("Could not read the saved overlay. {error}"),
            }
        }
        overlay
    }

    fn with_reader(make: MakeReader, fetch: FetchSource) -> Self {
        Self {
            config: None,
            make,
            sampler: None,
            fetch,
            web: None,
            shown: false,
            next: None,
        }
    }

    /// Whether the overlay is turned on and has something to show.
    pub fn active(&self) -> bool {
        self.config
            .as_ref()
            .is_some_and(|config| config.enabled && !config.layout.texts.is_empty())
    }

    fn wants_sensors(&self) -> bool {
        self.active()
            && self
                .config
                .as_ref()
                .is_some_and(|config| config.layout.uses_sensors())
    }

    fn interval(&self) -> Duration {
        let seconds = self
            .config
            .as_ref()
            .map_or(crate::overlay::model::DEFAULT_INTERVAL, |config| {
                config.interval_seconds
            });
        Duration::from_secs(u64::from(seconds))
    }

    /// Replaces the overlay. `persist` saves it for the next start.
    pub fn set(&mut self, config: OverlayConfig, persist: bool) -> Result<()> {
        let config = config.checked()?;
        if persist {
            settings::set_overlay(&config).context("Could not save the overlay.")?;
        }
        let same_source = self
            .sampler
            .as_ref()
            .is_some_and(|sampler| sampler.source == config.sensor_source);
        self.config = Some(config);
        self.next = None;
        if !self.wants_sensors() || !same_source {
            // The next text update starts a thread for the new source.
            self.sampler = None;
        } else if let Some(sampler) = &self.sampler {
            sampler.update(self.metrics(), self.interval());
        }
        let sources = self.web_sources();
        if sources.is_empty() {
            self.web = None;
        } else if let Some(web) = &self.web {
            web.update(sources);
        }
        Ok(())
    }

    /// The web sources that the overlay's Web data elements read. Empty when
    /// the overlay is off.
    fn web_sources(&self) -> Vec<WebSource> {
        let Some(config) = self.config.as_ref().filter(|_| self.active()) else {
            return Vec::new();
        };
        config
            .web_sources
            .iter()
            .filter(|source| {
                config.layout.texts.iter().any(|text| {
                    matches!(&text.kind, TextKind::Web { source: name, .. }
                        if name.trim().eq_ignore_ascii_case(source.name.trim()))
                })
            })
            .cloned()
            .collect()
    }

    fn metrics(&self) -> Vec<String> {
        self.config
            .as_ref()
            .map(|config| config.layout.metrics())
            .unwrap_or_default()
    }

    /// Sends the layout with the current texts.
    pub fn show(&mut self, session: &mut Session) -> Result<()> {
        if !self.active() {
            return Ok(());
        }
        if let Some(config) = &mut self.config {
            config.layout.sanitize(session.format.dimensions());
        }
        let (layout, _) = self.bodies(Local::now().naive_local());
        link::send_layout(session, &layout)?;
        self.shown = true;
        self.sent(Instant::now());
        Ok(())
    }

    /// Removes the overlay from the display and stops reading sensors.
    pub fn hide(&mut self, session: &mut Session) -> Result<()> {
        let shown = self.shown;
        self.forget_display();
        if shown {
            link::clear(session)?;
        }
        Ok(())
    }

    /// Forgets the display after the host released it.
    pub fn forget_display(&mut self) {
        self.sampler = None;
        self.web = None;
        self.shown = false;
        self.next = None;
    }

    /// Sends new label texts when they are due. Returns when to run next.
    pub fn tick(&mut self, session: &Session) -> Result<Option<Instant>> {
        if !self.active() || !self.shown {
            return Ok(None);
        }
        let now = Instant::now();
        if self.due(now) {
            let (_, batch) = self.bodies(Local::now().naive_local());
            link::send_batch(session, &batch)?;
            self.sent(now);
        }
        Ok(self.next)
    }

    fn due(&self, now: Instant) -> bool {
        self.next.is_none_or(|next| now >= next)
    }

    fn sent(&mut self, now: Instant) {
        self.next = Some(now + self.interval());
    }

    /// The layout body and the text update body. Starts the sensor thread
    /// the first time a sensor element needs it, and the web thread the
    /// first time a Web data element does.
    fn bodies(&mut self, now: NaiveDateTime) -> (Vec<u8>, Vec<u8>) {
        let sources = self.web_sources();
        let web = if sources.is_empty() {
            text::WebValues::new()
        } else {
            let fetch = self.fetch;
            self.web
                .get_or_insert_with(|| WebFetcher::start(fetch, sources))
                .latest()
        };
        let Some(config) = &self.config else {
            return (Vec::new(), Vec::new());
        };
        let values = if self.wants_sensors() {
            let (metrics, interval) = (self.metrics(), self.interval());
            let source = config.sensor_source.clone();
            let make = self.make;
            self.sampler
                .get_or_insert_with(|| Sampler::start(make, source, metrics, interval))
                .latest()
        } else {
            HashMap::new()
        };
        let texts = text::label_texts(&config.layout, Values::Live(&values), &web, now);
        (
            firmware::layout_body(&config.layout, &texts),
            firmware::batch_body(&texts),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use chrono::NaiveDate;

    use super::*;
    use crate::overlay::model::tests::{sensor, text};
    use crate::overlay::model::{ClockFormat, Layout, TextElement, TextKind};
    use crate::sensors::{Backend, Sensor};

    struct Empty;

    impl Backend for Empty {
        fn sensors(&mut self) -> crate::error::Result<Vec<Sensor>> {
            Ok(Vec::new())
        }
    }

    fn overlay() -> Overlay {
        Overlay::with_reader(
            |_| Reader::with_backend(Box::new(Empty)),
            |_| Err("offline".into()),
        )
    }

    fn web_source(name: &str) -> WebSource {
        WebSource {
            name: name.into(),
            url: "http://127.0.0.1/data".into(),
            ..WebSource::default()
        }
    }

    fn web_text(id: u32, source: &str) -> TextElement {
        text(
            id,
            TextKind::Web {
                source: source.into(),
                template: "{t}".into(),
                decimals: None,
                fallback: "–".into(),
            },
        )
    }

    #[test]
    fn web_values_keep_the_last_good_body() {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        fn once(_: &WebSource) -> std::result::Result<serde_json::Value, String> {
            match CALLS.fetch_add(1, Ordering::SeqCst) {
                0 => Ok(serde_json::json!({"t": 1})),
                _ => Err("down".into()),
            }
        }
        let fetcher = WebFetcher::new(once, vec![web_source("s")]);
        fetcher.round();
        assert_eq!(fetcher.latest()["s"]["t"], 1);
        fetcher.round();
        assert_eq!(fetcher.latest()["s"]["t"], 1);
    }

    #[test]
    fn third_failure_in_a_row_clears_the_value() {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        fn once(_: &WebSource) -> std::result::Result<serde_json::Value, String> {
            match CALLS.fetch_add(1, Ordering::SeqCst) {
                0 => Ok(serde_json::json!({"t": 1})),
                _ => Err("down".into()),
            }
        }
        let fetcher = WebFetcher::new(once, vec![web_source("s")]);
        fetcher.round();
        fetcher.round();
        fetcher.round();
        assert!(fetcher.latest().contains_key("s"), "two failures keep it");
        fetcher.round();
        assert!(!fetcher.latest().contains_key("s"));
    }

    #[test]
    fn a_changed_source_drops_its_old_value() {
        fn answer(_: &WebSource) -> std::result::Result<serde_json::Value, String> {
            Ok(serde_json::json!({"t": 1}))
        }
        let fetcher = WebFetcher::new(answer, vec![web_source("s"), web_source("same")]);
        fetcher.round();
        let broken = WebSource {
            url: "http://127.0.0.1/broken".into(),
            ..web_source("s")
        };
        fetcher.update(vec![broken, web_source("same")]);
        let values = fetcher.latest();
        assert!(!values.contains_key("s"), "the old body is gone");
        assert!(values.contains_key("same"), "an unchanged source keeps it");
    }

    #[test]
    fn unused_sources_are_not_requested() {
        static NAMES: Mutex<Vec<String>> = Mutex::new(Vec::new());
        fn record(source: &WebSource) -> std::result::Result<serde_json::Value, String> {
            lock(&NAMES).push(source.name.clone());
            Ok(serde_json::json!({"t": 1}))
        }
        let mut overlay = Overlay::with_reader(|_| Reader::with_backend(Box::new(Empty)), record);
        let mut both = config(vec![web_text(1, "a")]);
        both.web_sources = vec![web_source("a"), web_source("b")];
        overlay.set(both, false).unwrap();
        overlay.bodies(noon());
        overlay.web.as_ref().unwrap().round();
        let names = lock(&NAMES).clone();
        assert!(!names.is_empty());
        assert!(names.iter().all(|name| name == "a"), "{names:?}");
    }

    #[test]
    fn overlay_without_web_text_has_no_fetcher() {
        let mut overlay = overlay();
        let mut unused = config(vec![clock(1)]);
        unused.web_sources = vec![web_source("a")];
        overlay.set(unused, false).unwrap();
        overlay.bodies(noon());
        assert!(overlay.web.is_none());
    }

    fn clock(id: u32) -> TextElement {
        text(
            id,
            TextKind::Clock {
                format: ClockFormat::Time24,
            },
        )
    }

    fn config(texts: Vec<TextElement>) -> OverlayConfig {
        OverlayConfig {
            enabled: true,
            interval_seconds: 2,
            sensor_source: crate::sensors::DEFAULT_SOURCE.into(),
            layout: Layout {
                texts,
                shapes: Vec::new(),
            },
            web_sources: Vec::new(),
        }
    }

    fn noon() -> chrono::NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, 8)
            .unwrap()
            .and_hms_opt(12, 0, 0)
            .unwrap()
    }

    #[test]
    fn clock_only_layout_never_creates_reader() {
        let mut overlay = overlay();
        overlay.set(config(vec![clock(1)]), false).unwrap();
        let (layout, batch) = overlay.bodies(noon());
        assert!(!layout.is_empty() && !batch.is_empty());
        assert!(overlay.sampler.is_none());

        overlay
            .set(config(vec![clock(1), sensor(2, "cpu.load")]), false)
            .unwrap();
        overlay.bodies(noon());
        assert!(overlay.sampler.is_some());

        overlay.set(config(vec![clock(1)]), false).unwrap();
        assert!(overlay.sampler.is_none());
    }

    #[test]
    fn new_sensor_source_restarts_the_sampler() {
        let mut overlay = overlay();
        let mut first = config(vec![sensor(1, "cpu.load")]);
        overlay.set(first.clone(), false).unwrap();
        overlay.bodies(noon());
        assert_eq!(
            overlay.sampler.as_ref().unwrap().source,
            crate::sensors::DEFAULT_SOURCE
        );

        first.interval_seconds = 5;
        overlay.set(first.clone(), false).unwrap();
        assert!(overlay.sampler.is_some(), "same source keeps the thread");

        first.sensor_source = "http://127.0.0.1:8785/data.json".into();
        overlay.set(first, false).unwrap();
        assert!(overlay.sampler.is_none());
        overlay.bodies(noon());
        assert_eq!(
            overlay.sampler.as_ref().unwrap().source,
            "http://127.0.0.1:8785/data.json"
        );
    }

    #[test]
    fn tick_is_not_due_before_interval() {
        let mut overlay = overlay();
        overlay.set(config(vec![clock(1)]), false).unwrap();
        let start = Instant::now();
        assert!(overlay.due(start));
        overlay.sent(start);
        assert!(!overlay.due(start + Duration::from_secs(1)));
        assert!(overlay.due(start + Duration::from_secs(2)));
    }

    #[test]
    fn disabled_overlay_is_not_active() {
        let mut overlay = overlay();
        assert!(!overlay.active());
        let mut disabled = config(vec![clock(1)]);
        disabled.enabled = false;
        overlay.set(disabled, false).unwrap();
        assert!(!overlay.active());
    }

    #[test]
    fn active_requires_texts() {
        let mut overlay = overlay();
        overlay.set(config(Vec::new()), false).unwrap();
        assert!(!overlay.active());
        overlay.set(config(vec![clock(1)]), false).unwrap();
        assert!(overlay.active());
    }

    #[test]
    fn bodies_use_missing_for_absent_sensor() {
        let mut overlay = overlay();
        overlay
            .set(config(vec![sensor(1, "cpu.temperature")]), false)
            .unwrap();
        let (_, batch) = overlay.bodies(noon());
        assert!(batch.windows(2).any(|bytes| bytes == b"--"), "{batch:?}");
    }

    #[test]
    fn invalid_layout_is_rejected_and_interval_snapped() {
        let mut overlay = overlay();
        let mut too_many = config(vec![clock(1); 65]);
        assert!(overlay.set(too_many.clone(), false).is_err());
        too_many.layout.texts.truncate(1);
        too_many.interval_seconds = 3;
        overlay.set(too_many, false).unwrap();
        assert_eq!(overlay.interval(), Duration::from_secs(2));
    }
}
