//! The playback loop.
//!
//! The loop owns the USB link to the display. It answers requests, keeps the
//! link alive while media plays, and restores playback when the display
//! returns. The Windows service and the standalone desktop worker both run it.

use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TryRecvError};
use std::time::Duration;

use super::ipc::{Link, OverlayConfig, Request, Response};
use super::overlay::Overlay;
use crate::device::{self, Session};
use crate::error::{Context, Result};
use crate::playback::media::{self, Layout, Prepared};
use crate::settings;
use crate::watchdog;

/// A request and the channel for its reply.
pub type Job = (Request, SyncSender<Result<Response>>);

/// Seconds for reading the display, changing brightness or restoring media.
const DISPLAY_DEADLINE: u64 = 25;
/// Seconds for probing the connected displays.
const DISCOVERY_DEADLINE: u64 = 12;
/// Seconds without a keepalive heartbeat before the watchdog ends the process.
const KEEPALIVE_DEADLINE: u64 = 8;
/// Wait between reconnect attempts while playback should resume.
const RESUME_POLL: Duration = Duration::from_secs(2);
/// Wait for requests while there is nothing to play.
const IDLE_POLL: Duration = Duration::from_secs(1);

/// The process that runs the loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Host {
    /// The Windows service. It remembers across restarts whether media
    /// plays. `restore_on_install` resumes the media that the standalone
    /// worker played before the service was installed.
    Service { restore_on_install: bool },
    /// The desktop's worker process. It holds the link while it runs.
    Standalone,
}

impl Host {
    fn is_service(self) -> bool {
        matches!(self, Self::Service { .. })
    }
}

/// Runs until `stopping` returns true or every job sender is dropped.
/// `report_link` hears about every change of the USB link.
pub fn run(
    jobs: Receiver<Job>,
    host: Host,
    stopping: impl Fn() -> bool,
    report_link: impl Fn(&Link),
) {
    let mut playback = Playback::new(host, report_link);
    let mut next = None;
    while !stopping() {
        let job = match next.take() {
            Some(job) => Some(job),
            None => match jobs.try_recv() {
                Ok(job) => Some(job),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => break,
            },
        };
        let handled_job = job.is_some();
        match job {
            Some((request, reply)) => playback.handle(request, reply),
            None => playback.try_resume(),
        }

        if let Some(session) = playback.session.as_mut() {
            let overlay = &mut playback.overlay;
            let result = watchdog::watched(KEEPALIVE_DEADLINE, |heartbeat| {
                session.keepalive(
                    None,
                    0,
                    // Leave the keepalive as soon as a request arrives.
                    || match jobs.try_recv() {
                        Ok(job) => {
                            next = Some(job);
                            true
                        }
                        Err(TryRecvError::Disconnected) => true,
                        Err(TryRecvError::Empty) => stopping(),
                    },
                    || {
                        let _ = heartbeat.send(());
                    },
                    |session| overlay.tick(session),
                )
            });
            if let Err(error) = result {
                playback.session = None;
                playback.overlay.forget_display();
                playback.reconnecting = true;
                playback.link(Link::Retrying(error.to_string()));
            }
        }

        if next.is_some() || stopping() {
            continue;
        }
        // After a request that left nothing playing, try to resume at once.
        if handled_job && playback.wants_session() && playback.session.is_none() {
            continue;
        }
        let delay = if playback.wants_session() {
            RESUME_POLL
        } else {
            IDLE_POLL
        };
        match jobs.recv_timeout(delay) {
            Ok(job) => next = Some(job),
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

struct Playback<L> {
    host: Host,
    /// The held link. Media plays while it is open.
    session: Option<Session>,
    /// The display the user chose. `None` accepts the only connected one.
    selected: Result<Option<String>>,
    /// Whether the loop should restore playback when it has no session.
    resume: bool,
    /// Whether the loop already reported that it is retrying.
    reconnecting: bool,
    /// The live overlay. It keeps the session open while it is active.
    overlay: Overlay,
    report_link: L,
}

impl<L: Fn(&Link)> Playback<L> {
    fn new(host: Host, report_link: L) -> Self {
        let resume = match host {
            Host::Service { restore_on_install } => {
                restore_on_install
                    || settings::service_playback().unwrap_or_else(|error| {
                        log::warn!("Could not read the saved playback state. {error}");
                        false
                    })
            }
            Host::Standalone => true,
        };
        Self {
            host,
            session: None,
            selected: settings::preferred_display(host.is_service())
                .context("Could not read the selected display."),
            resume,
            reconnecting: false,
            overlay: Overlay::load(host.is_service()),
            report_link,
        }
    }

    /// Whether the loop should hold a session.
    fn wants_session(&self) -> bool {
        self.resume || self.overlay.active()
    }

    fn handle(&mut self, request: Request, reply: SyncSender<Result<Response>>) {
        let result = match request {
            Request::Apply { layout, keep } => self.apply(&layout, keep).map(|()| Response::Done),
            Request::ReadDisplay => self
                .with_display(media::display_status)
                .map(Response::Display),
            Request::SetBrightness(level) => self
                .with_display(|session| media::set_brightness(session, level))
                .map(Response::Brightness),
            Request::ListDisplays => {
                self.list_displays(reply);
                return;
            }
            Request::SelectDisplay(key) => self.select_display(key).map(|()| Response::Done),
            Request::Restore => self.restore().map(|()| Response::Done),
            Request::Stop => self.stop().map(|()| Response::Done),
            Request::SetOverlay(config) => self.set_overlay(config).map(|()| Response::Done),
        };
        // The requester may have given up waiting.
        let _ = reply.send(result);
    }

    fn apply(&mut self, layout: &Layout<Prepared>, keep: bool) -> Result<()> {
        let result = watchdog::deadline(layout.usb_timeout(), || {
            if let Some(session) = self.session.as_mut() {
                return media::apply_to(session, layout);
            }
            let mut session = Session::open_selected(selected_key(&self.selected)?)?;
            media::apply_to(&mut session, layout)?;
            self.session = Some(session);
            Ok(())
        });
        if let Err(error) = &result {
            log::warn!("Media apply failed. {error}");
            return result;
        }
        log::info!("Media applied (keep playing: {keep}).");
        self.resume = keep;
        self.reconnecting = false;
        if keep || self.overlay.active() {
            // The media activation cleared the overlay.
            self.show_overlay();
        } else {
            self.release();
        }
        self.save_resume(keep)
    }

    /// Replaces the overlay and shows or removes it on the held display.
    /// Without a held display the loop opens one when the overlay needs it.
    fn set_overlay(&mut self, config: OverlayConfig) -> Result<()> {
        self.overlay.set(config, self.host.is_service())?;
        let Some(session) = self.session.as_mut() else {
            return Ok(());
        };
        let overlay = &mut self.overlay;
        if overlay.active() {
            return watchdog::deadline(DISPLAY_DEADLINE, || overlay.show(session));
        }
        watchdog::deadline(DISPLAY_DEADLINE, || overlay.hide(session))?;
        if !self.resume {
            self.release();
        }
        Ok(())
    }

    /// Sends the overlay layout to the held display. A failure is logged
    /// and does not fail the media request.
    fn show_overlay(&mut self) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let overlay = &mut self.overlay;
        if let Err(error) = watchdog::deadline(DISPLAY_DEADLINE, || overlay.show(session)) {
            log::warn!("Could not show the overlay. {error}");
        }
    }

    /// Closes the held session.
    fn release(&mut self) {
        self.session = None;
        self.overlay.forget_display();
    }

    /// Runs `work` on the held session, or on a session opened for it.
    fn with_display<T>(&mut self, work: impl FnOnce(&mut Session) -> Result<T>) -> Result<T> {
        watchdog::deadline(DISPLAY_DEADLINE, || {
            if let Some(session) = self.session.as_mut() {
                return work(session);
            }
            work(&mut Session::open_selected(selected_key(&self.selected)?)?)
        })
    }

    fn list_displays(&self, reply: SyncSender<Result<Response>>) {
        let selected = selected_key(&self.selected)
            .ok()
            .flatten()
            .map(str::to_owned);
        let active = self.session.as_ref().map(|session| session.key.clone());
        let list = move || {
            let result = watchdog::deadline(DISCOVERY_DEADLINE, || {
                device::list_verified(active.as_deref(), selected.as_deref())
            });
            let _ = reply.send(result.map(Response::Displays));
        };
        if self.session.is_some() {
            // Probing the other displays takes seconds. Keep the held
            // display's keepalive running meanwhile.
            std::thread::spawn(list);
        } else {
            list();
        }
    }

    fn select_display(&mut self, key: String) -> Result<()> {
        let held = self
            .session
            .as_ref()
            .is_some_and(|session| session.key == key);
        if !held {
            // Only a display that answers the TRYX identity query is accepted.
            watchdog::deadline(DISCOVERY_DEADLINE, || Session::open_selected(Some(&key)))?;
        }
        settings::set_preferred_display(self.host.is_service(), &key)
            .context("Could not save the selected display.")?;
        log::info!("Selected display {key}.");
        self.selected = Ok(Some(key));
        if !held {
            self.release();
            self.resume = true;
            self.reconnecting = false;
        }
        Ok(())
    }

    fn restore(&mut self) -> Result<()> {
        let playing = self.resume && self.session.is_some();
        self.resume = true;
        self.save_resume(true)?;
        if playing {
            return Ok(());
        }
        if self.session.is_none() && device::count_display_interfaces()? == 0 {
            // The restore stays pending until a display connects.
            return Ok(());
        }
        self.resume = self.restore_session(true)?;
        self.reconnecting = false;
        if !self.resume {
            self.save_resume(false)?;
        }
        Ok(())
    }

    fn stop(&mut self) -> Result<()> {
        self.resume = false;
        self.reconnecting = false;
        if !self.overlay.active() {
            self.release();
        }
        log::info!("Playback stopped.");
        self.save_resume(false)
    }

    /// Opens the display when playback should resume or the overlay is on.
    fn try_resume(&mut self) {
        if !self.wants_session()
            || self.session.is_some()
            || !device::count_display_interfaces().is_ok_and(|count| count > 0)
        {
            return;
        }
        match self.restore_session(self.resume) {
            Ok(restored) => {
                self.resume = restored;
                self.reconnecting = false;
                if restored && let Err(error) = self.save_resume(true) {
                    log::warn!("{error}");
                }
                self.link(if self.session.is_some() {
                    Link::Ready
                } else {
                    Link::Idle
                });
            }
            // Report the first failure only. The loop keeps retrying.
            Err(error) if !self.reconnecting => {
                self.reconnecting = true;
                self.link(Link::Retrying(error.to_string()));
            }
            Err(_) => {}
        }
    }

    /// Uses the held session or opens the display. Restarts the last media
    /// when `media` is true, then shows the overlay. The session stays open
    /// while media plays or the overlay is on. Returns whether media plays.
    fn restore_session(&mut self, media: bool) -> Result<bool> {
        let selected = selected_key(&self.selected)?;
        let (held, overlay) = (&mut self.session, &self.overlay);
        let result = watchdog::deadline(DISPLAY_DEADLINE, || -> Result<bool> {
            let mut session = match held.take() {
                Some(session) => session,
                None => Session::open_selected(selected)?,
            };
            let restored = media && media::resume(&mut session)?;
            if restored || overlay.active() {
                *held = Some(session);
            }
            Ok(restored)
        });
        if self.session.is_none() {
            self.overlay.forget_display();
        }
        let restored = result?;
        self.show_overlay();
        Ok(restored)
    }

    /// Remembers in the service whether media plays, so playback resumes
    /// after the service restarts.
    fn save_resume(&self, enabled: bool) -> Result<()> {
        if !self.host.is_service() {
            return Ok(());
        }
        settings::set_service_playback(enabled).context("Could not save the playback state.")
    }

    fn link(&self, link: Link) {
        match &link {
            Link::Ready => log::info!("Playback link restored."),
            Link::Idle => log::info!("No media to restore. The playback link is idle."),
            Link::Retrying(error) => log::warn!("Playback link lost. Retrying. {error}"),
        }
        (self.report_link)(&link);
    }
}

fn selected_key(selected: &Result<Option<String>>) -> Result<Option<&str>> {
    selected
        .as_ref()
        .map(Option::as_deref)
        .map_err(Clone::clone)
}
