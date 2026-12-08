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

/// The overlay state of the playback host.
pub struct Overlay {
    config: Option<OverlayConfig>,
    make: MakeReader,
    sampler: Option<Sampler>,
    /// Whether the display shows the layout.
    shown: bool,
    /// When the next text update is due.
    next: Option<Instant>,
}

impl Overlay {
    /// The service restores its saved overlay. The desktop's worker starts
    /// empty and gets the overlay from the desktop.
    pub fn load(host_is_service: bool) -> Self {
        let mut overlay = Self::with_reader(Reader::new);
        if host_is_service {
            match settings::overlay() {
                Ok(config) => overlay.config = config,
                Err(error) => log::warn!("Could not read the saved overlay. {error}"),
            }
        }
        overlay
    }

    fn with_reader(make: MakeReader) -> Self {
        Self {
            config: None,
            make,
            sampler: None,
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
        Ok(())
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
    /// the first time a sensor element needs it.
    fn bodies(&mut self, now: NaiveDateTime) -> (Vec<u8>, Vec<u8>) {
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
        let texts = text::label_texts(&config.layout, Values::Live(&values), now);
        (
            firmware::layout_body(&config.layout, &texts),
            firmware::batch_body(&texts),
        )
    }
}

#[cfg(test)]
mod tests {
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
        Overlay::with_reader(|_| Reader::with_backend(Box::new(Empty)))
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
