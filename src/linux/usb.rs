//! TRYX displays on Linux through usbfs.
//!
//! The display is a USB printer-class interface. RustyKanali claims it
//! directly and detaches the usblp kernel driver if it is bound. A udev rule
//! from the package gives the signed-in user and the service account access
//! to TRYX devices.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use nusb::MaybeFuture;
use nusb::descriptors::TransferType;
use nusb::transfer::{Buffer, Bulk, Direction, In, Out};

use crate::device::{Found, FrameSink, Transport, VENDOR_ID};
use crate::error::{Context, Error, ErrorKind, Result};

/// USB interface class of printers.
const PRINTER_CLASS: u8 = 7;
const KEY_PREFIX: &str = "usb:";
/// Bytes per bulk IN read. A multiple of every USB packet size.
const READ_SIZE: usize = 16 * 1024;
/// Reads kept pending at once, so the display never finds the host idle.
const PENDING_READS: usize = 2;
/// How often the reader checks whether the session closed.
const READER_POLL: Duration = Duration::from_millis(100);
const HANDOFF_TIMEOUT: Duration = Duration::from_secs(8);

/// Where an interface sits in the USB tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Address {
    bus: String,
    ports: Vec<u8>,
    interface: u8,
}

impl Address {
    /// A key that stays the same while the display stays on its port, such
    /// as `usb:1-2.3:0`.
    fn key(&self) -> String {
        let ports: Vec<String> = self.ports.iter().map(u8::to_string).collect();
        format!(
            "{KEY_PREFIX}{}-{}:{}",
            self.bus,
            ports.join("."),
            self.interface
        )
    }
}

/// Whether `key` has the form that [`Address::key`] produces.
pub(crate) fn valid_key(key: &str) -> bool {
    key.strip_prefix(KEY_PREFIX).is_some_and(|rest| {
        !rest.is_empty()
            && rest
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | ':'))
    })
}

/// Linux reports enumeration failures in the kernel log, not to programs.
pub(crate) fn descriptor_failed_on_display_port() -> bool {
    false
}

fn usb_error(error: impl Into<io::Error>) -> Error {
    let error: io::Error = error.into();
    if error.kind() == io::ErrorKind::PermissionDenied {
        return Error::from(error).context(
            "No permission to use the display. Install the RustyKanali package, which adds a udev \
             rule for TRYX devices, then reconnect the display.",
        );
    }
    Error::from(error)
}

/// Connected TRYX printer-class interfaces.
pub(crate) fn interfaces() -> Result<Vec<Found>> {
    let devices = nusb::list_devices()
        .wait()
        .map_err(usb_error)
        .context("Could not list the USB devices.")?;
    let mut found = Vec::new();
    for device in devices.filter(|device| device.vendor_id() == VENDOR_ID) {
        let product_id = format!("{:04x}", device.product_id());
        for interface in device
            .interfaces()
            .filter(|interface| interface.class() == PRINTER_CLASS)
        {
            let address = Address {
                bus: device.bus_id().to_owned(),
                ports: device.port_chain().to_vec(),
                interface: interface.interface_number(),
            };
            found.push(Found {
                product_id: product_id.clone(),
                key: address.key(),
                address,
            });
        }
    }
    Ok(found)
}

/// Claims an interface for exclusive use.
pub(crate) fn open(address: &Address) -> Result<Arc<dyn Transport>> {
    let info = nusb::list_devices()
        .wait()
        .map_err(usb_error)?
        .find(|device| {
            device.vendor_id() == VENDOR_ID
                && device.bus_id() == address.bus
                && device.port_chain() == address.ports.as_slice()
        })
        .ok_or_else(crate::device::no_display)?;
    let device = info
        .open()
        .wait()
        .map_err(usb_error)
        .context("Opening the USB device failed.")?;
    let interface = device
        .detach_and_claim_interface(address.interface)
        .wait()
        .map_err(usb_error)
        .context(
            "Claiming the USB printer interface failed. Close other programs that use the display.",
        )?;
    let descriptor = interface
        .descriptor()
        .ok_or("The USB interface has no descriptor.")?;
    let bulk = |direction| {
        descriptor
            .endpoints()
            .find(|endpoint| {
                endpoint.transfer_type() == TransferType::Bulk && endpoint.direction() == direction
            })
            .map(|endpoint| endpoint.address())
    };
    let (Some(input), Some(output)) = (bulk(Direction::In), bulk(Direction::Out)) else {
        return Err("The USB printer interface has no bulk endpoints.".into());
    };
    let input = interface.endpoint::<Bulk, In>(input).map_err(usb_error)?;
    let output = interface.endpoint::<Bulk, Out>(output).map_err(usb_error)?;
    Ok(Arc::new(Device {
        input: Mutex::new(Some(input)),
        output: Mutex::new(output),
    }))
}

struct Device {
    /// Taken by the reader thread.
    input: Mutex<Option<nusb::Endpoint<Bulk, In>>>,
    output: Mutex<nusb::Endpoint<Bulk, Out>>,
}

impl Transport for Device {
    fn write(&self, frame: &[u8], deadline: Instant) -> Result<()> {
        let mut output = self
            .output
            .lock()
            .map_err(|_| "The USB writer failed earlier.")?;
        output.submit(Buffer::from(frame.to_vec()));
        let timeout = deadline.saturating_duration_since(Instant::now());
        let completion = match output.wait_next_complete(timeout) {
            Some(completion) => completion,
            None => {
                output.cancel_all();
                // A cancelled transfer completes quickly. Collect it so the
                // next write starts with an empty queue.
                let _ = output.wait_next_complete(Duration::from_secs(1));
                return Err(Error::new(
                    ErrorKind::TimedOut,
                    "USB write did not complete. The display did not accept the data.",
                ));
            }
        };
        completion
            .status
            .map_err(usb_error)
            .context("USB write failed.")?;
        if completion.actual_len != frame.len() {
            return Err(format!(
                "Incomplete USB write ({} of {} bytes).",
                completion.actual_len,
                frame.len()
            )
            .into());
        }
        Ok(())
    }

    fn start_reader(self: Arc<Self>, mut sink: FrameSink) -> Result<Box<dyn Send>> {
        let mut input = self
            .input
            .lock()
            .map_err(|_| "The USB reader failed earlier.")?
            .take()
            .ok_or("The USB reader already runs.")?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("tryx-usb-reader".into())
            .spawn(move || {
                while input.pending() < PENDING_READS {
                    let buffer = input.allocate(READ_SIZE);
                    input.submit(buffer);
                }
                // Dropping `input` on return cancels the pending reads.
                while !stopped.load(Ordering::Relaxed) {
                    let Some(completion) = input.wait_next_complete(READER_POLL) else {
                        continue;
                    };
                    if let Err(error) = completion.status {
                        sink(Err(usb_error(error).context("USB read failed.")));
                        return;
                    }
                    if !completion.buffer.is_empty() && !sink(Ok(&completion.buffer)) {
                        return;
                    }
                    input.submit(completion.buffer);
                }
            })
            .context("Could not start the USB reader.")?;
        Ok(Box::new(Reader {
            stop,
            thread: Some(thread),
        }))
    }
}

struct Reader {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Lets one playback process of the user hold the display, and lets others
/// ask it to let go.
///
/// The holder keeps an exclusive lock on a file in the user's runtime
/// folder. Another process asks it to stop by creating a second file, and
/// waits until the lock is free.
/// Holds the playback lock until dropped.
pub struct PlaybackStop {
    _lock: File,
}

impl PlaybackStop {
    pub fn create() -> Result<Self> {
        Self::try_create()?.ok_or_else(|| {
            "USB playback is already active. Stop it before opening another file.".into()
        })
    }

    fn try_create() -> Result<Option<Self>> {
        let lock = Self::lock_file().context("Could not open the playback lock.")?;
        match lock.try_lock() {
            Ok(()) => {
                // A request left over from an earlier holder.
                let _ = fs::remove_file(Self::path("playback.stop")?);
                Ok(Some(Self { _lock: lock }))
            }
            Err(fs::TryLockError::WouldBlock) => Ok(None),
            Err(fs::TryLockError::Error(error)) => {
                Err(Error::from(error).context("Could not take the playback lock."))
            }
        }
    }

    pub fn take_over() -> Result<Self> {
        if let Some(stop) = Self::try_create()? {
            return Ok(stop);
        }
        Self::handoff()?;
        Self::create()
    }

    /// Asks the current holder to release the display and waits until it has.
    pub fn handoff() -> Result<()> {
        if !Self::signal()? {
            return Ok(());
        }
        let deadline = Instant::now() + HANDOFF_TIMEOUT;
        while Self::is_active() {
            if Instant::now() >= deadline {
                return Err("The previous playback worker is still releasing the display.".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    }

    pub fn request_stop() -> Result<()> {
        if Self::signal()? {
            Ok(())
        } else {
            Err("No background playback is running.".into())
        }
    }

    pub fn is_active() -> bool {
        // Opens without creating, so root through pkexec never leaves a lock
        // file that the user cannot open for writing.
        let lock = Self::path("playback.lock").and_then(File::open);
        lock.is_ok_and(|lock| match lock.try_lock() {
            Ok(()) => false,
            Err(fs::TryLockError::WouldBlock) => true,
            Err(fs::TryLockError::Error(_)) => false,
        })
    }

    pub fn requested(&self) -> bool {
        Self::path("playback.stop").is_ok_and(|path| path.exists())
    }

    fn signal() -> Result<bool> {
        if !Self::is_active() {
            return Ok(false);
        }
        File::create(Self::path("playback.stop")?).context("Could not ask playback to stop.")?;
        Ok(true)
    }

    fn lock_file() -> io::Result<File> {
        OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(Self::path("playback.lock")?)
    }

    fn path(name: &str) -> io::Result<PathBuf> {
        let directory = super::runtime_directory()?;
        fs::create_dir_all(&directory)?;
        Ok(directory.join(name))
    }
}

impl Drop for PlaybackStop {
    fn drop(&mut self) {
        if let Ok(path) = Self::path("playback.stop") {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(test)]
#[path = "../../tests/unit/usb_linux.rs"]
mod tests;
