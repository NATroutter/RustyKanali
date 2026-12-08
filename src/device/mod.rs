//! TRYX displays: the supported models, discovery and the USB session.
//!
//! The protocol and the session logic are the same on every platform. Each
//! platform supplies the USB enumeration, the bulk transport and the lock
//! that lets one process hold the display.

mod session;

pub use self::session::{
    DisplayList, MAX_DISPLAY_KEY, Session, VerifiedDisplay, list_verified, valid_display_key,
};
pub(crate) use self::session::{FrameSink, Transport};

#[cfg(target_os = "linux")]
pub(crate) use crate::linux::usb as platform;
#[cfg(windows)]
pub(crate) use crate::windows::usb as platform;

pub use self::platform::PlaybackStop;

use crate::error::{Error, ErrorKind, Result};
use crate::playback::media::Format;

/// USB vendor ID of TRYX. Windows matches displays by interface path instead.
#[cfg_attr(windows, allow(dead_code))]
pub const VENDOR_ID: u16 = 0x391a;

/// A supported TRYX display model.
#[derive(Debug, PartialEq, Eq)]
pub struct Model {
    /// USB product ID in lowercase hexadecimal.
    pub product_id: &'static str,
    pub name: &'static str,
    pub format: Format,
    /// Product names that the firmware reports for this model.
    product_names: &'static [&'static str],
}

impl Model {
    /// Whether the product name from DeviceInfo belongs to this model.
    pub fn matches_product(&self, product: &str) -> bool {
        let product = product.trim().to_ascii_uppercase();
        let product = product.strip_prefix("TRYX ").unwrap_or(&product);
        self.product_names.contains(&product)
    }
}

const PANORAMA_NAMES: &[&str] = &["PANO", "PANORAMA", "PANORAMA ARGB"];
const PANORAMA_SE_NAMES: &[&str] = &["PASE", "PANORAMA SE"];
const PANORAMA_WB_NAMES: &[&str] = &["PAWB", "PANORAMA WB"];

const MODELS: &[Model] = &[
    Model {
        product_id: "1011",
        name: "PANORAMA",
        format: Format::Panorama,
        product_names: PANORAMA_NAMES,
    },
    Model {
        product_id: "1021",
        name: "PANORAMA SE",
        format: Format::Panorama,
        product_names: PANORAMA_SE_NAMES,
    },
    Model {
        product_id: "1031",
        name: "PANORAMA WB",
        format: Format::Panorama,
        product_names: PANORAMA_WB_NAMES,
    },
    Model {
        product_id: "1041",
        name: "STAGE ARGB 360",
        format: Format::Stage,
        product_names: &["HICU", "STAGE", "STAGE ARGB 360"],
    },
    Model {
        product_id: "1051",
        name: "HOLO 360",
        format: Format::Holo,
        product_names: &["HOLO", "HOLO 360", "HOLO ARGB 360"],
    },
    Model {
        product_id: "1061",
        name: "PANORAMA SE",
        format: Format::Panorama,
        product_names: PANORAMA_SE_NAMES,
    },
    Model {
        product_id: "1071",
        name: "PANORAMA SE V2",
        format: Format::Panorama,
        product_names: &["PASEV2", "PASE V2", "PANORAMA SE V2"],
    },
    Model {
        product_id: "10a1",
        name: "PANORAMA WB",
        format: Format::Panorama,
        product_names: PANORAMA_WB_NAMES,
    },
    Model {
        product_id: "10b1",
        name: "PANORAMA",
        format: Format::Panorama,
        product_names: PANORAMA_NAMES,
    },
    Model {
        product_id: "2011",
        name: "TURRIS 620",
        format: Format::Turris,
        product_names: &["TURRIS", "TURRIS 620"],
    },
];

pub fn model(product_id: &str) -> Option<&'static Model> {
    MODELS
        .iter()
        .find(|model| model.product_id.eq_ignore_ascii_case(product_id))
}

pub fn device_format(product_id: &str) -> Option<Format> {
    model(product_id).map(|model| model.format)
}

pub fn device_model(product_id: &str) -> Option<&'static str> {
    model(product_id).map(|model| model.name)
}

pub fn no_display() -> Error {
    Error::new(
        ErrorKind::NoDisplay,
        "No recognized TRYX display connected.",
    )
}

pub fn display_not_identified() -> Error {
    Error::new(
        ErrorKind::DisplayNotIdentified,
        "Windows could not identify a USB device on a port previously used by a TRYX display \
         (Code 43). The display firmware stopped responding. Switch the PC off at the power \
         supply, or unplug the display's USB cable, for ten seconds to reset it.",
    )
}

/// A connected TRYX printer-class USB interface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayInterface {
    pub model: &'static Model,
    /// Identifies the interface across processes and restarts.
    pub key: String,
    /// What the platform needs to open the interface.
    pub(crate) address: platform::Address,
}

pub fn count_display_interfaces() -> Result<usize> {
    Ok(display_interfaces()?.len())
}

pub fn connected_format() -> Result<Format> {
    let interfaces = display_interfaces()?;
    let mut formats = interfaces.iter().map(|interface| interface.model.format);
    let first = formats.next().ok_or_else(no_display)?;
    if formats.any(|format| format != first) {
        return Err("Multiple display profiles detected. Connect one display or use Playback to verify the connected device.".into());
    }
    Ok(first)
}

/// Connected displays for the user interface. Reports a display that the
/// system could not identify as an error, because it needs the user's
/// attention.
pub fn detected_displays() -> Result<Vec<DisplayInterface>> {
    let displays = display_interfaces()?;
    if displays.is_empty() && platform::descriptor_failed_on_display_port() {
        return Err(display_not_identified());
    }
    Ok(displays)
}

/// Connected TRYX interfaces, sorted by product ID and key.
fn display_interfaces() -> Result<Vec<DisplayInterface>> {
    let mut displays: Vec<_> = platform::interfaces()?
        .into_iter()
        .filter_map(|found| {
            Some(DisplayInterface {
                model: model(&found.product_id)?,
                key: found.key,
                address: found.address,
            })
        })
        .collect();
    displays
        .sort_unstable_by(|a, b| (a.model.product_id, &a.key).cmp(&(b.model.product_id, &b.key)));
    displays.dedup_by(|a, b| a.key == b.key);
    Ok(displays)
}

/// A TRYX interface that the platform found.
pub(crate) struct Found {
    /// USB product ID in lowercase hexadecimal.
    pub product_id: String,
    pub key: String,
    pub address: platform::Address,
}

#[cfg(test)]
#[path = "../../tests/unit/discovery.rs"]
mod tests;
