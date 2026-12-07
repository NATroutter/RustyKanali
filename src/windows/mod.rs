//! Windows integration: display discovery, the USB transport, the playback
//! service and shell shortcuts.

pub mod http;
mod overlapped;
mod security;
pub mod service;
pub mod shortcut;
mod usb_diagnostics;
pub mod usbprint;
pub mod watchdog;

use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_Get_Device_Interface_List_SizeW,
    CM_Get_Device_Interface_ListW, CR_BUFFER_SMALL, CR_SUCCESS,
};
use windows_sys::core::GUID;

use crate::error::{Error, ErrorKind, Result};
use crate::playback::media::Format;

/// Device interface class of USB printer-class functions (usbprint.sys).
const GUID_DEVINTERFACE_USBPRINT: GUID = GUID::from_u128(0x28d78fad_5a12_11d1_ae5b_0000f803a8c2);
/// Lowercase interface path prefix of every TRYX USB function.
const TRYX_INTERFACE_PREFIX: &str = r"\\?\usb#vid_391a&pid_";

/// A supported TRYX display model.
#[derive(Debug, PartialEq, Eq)]
pub struct Model {
    /// USB product ID in lowercase hexadecimal, as Windows spells it.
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

/// Encodes text as the NUL-terminated UTF-16 string that Windows expects.
pub(crate) fn wide(text: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    text.as_ref().encode_wide().chain([0]).collect()
}

/// Copies a NUL-terminated UTF-16 string that Windows returned.
/// `None` means the pointer is null or the text is not valid UTF-16.
///
/// # Safety
///
/// A non-null `text` must point to a NUL-terminated UTF-16 string.
pub(crate) unsafe fn string_from_wide(text: *const u16) -> Option<String> {
    if text.is_null() {
        return None;
    }
    let units = unsafe {
        let length = (0..).take_while(|&index| *text.add(index) != 0).count();
        std::slice::from_raw_parts(text, length)
    };
    String::from_utf16(units).ok()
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
    /// NUL-terminated interface path for `CreateFileW`.
    pub path: Vec<u16>,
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

/// Connected displays for the user interface. Reports a display that Windows
/// could not identify as an error, because it needs the user's attention.
pub fn detected_displays() -> Result<Vec<DisplayInterface>> {
    let displays = display_interfaces()?;
    if displays.is_empty() && usb_diagnostics::descriptor_failed_on_display_port() {
        return Err(display_not_identified());
    }
    Ok(displays)
}

/// Connected TRYX interfaces, sorted by product ID and path.
fn display_interfaces() -> Result<Vec<DisplayInterface>> {
    let mut displays: Vec<_> = printer_interfaces()?
        .into_iter()
        .filter_map(|path| {
            let name = String::from_utf16_lossy(&path).to_ascii_lowercase();
            let product_id = name
                .strip_prefix(TRYX_INTERFACE_PREFIX)?
                .split(['#', '&'])
                .next()?;
            Some(DisplayInterface {
                model: model(product_id)?,
                path,
            })
        })
        .collect();
    displays
        .sort_unstable_by(|a, b| (a.model.product_id, &a.path).cmp(&(b.model.product_id, &b.path)));
    displays.dedup();
    Ok(displays)
}

fn printer_interfaces() -> Result<Vec<Vec<u16>>> {
    // A device can arrive between the size query and the list query.
    for _ in 0..3 {
        let mut size = 0;
        // The size counts UTF-16 code units, including the final NUL.
        let result = unsafe {
            CM_Get_Device_Interface_List_SizeW(
                &mut size,
                &GUID_DEVINTERFACE_USBPRINT,
                std::ptr::null(),
                CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
            )
        };
        if result != CR_SUCCESS {
            return Err(
                format!("Configuration Manager size query failed (0x{result:08x}).").into(),
            );
        }
        if size == 0 {
            return Ok(Vec::new());
        }
        let mut buffer = vec![0_u16; size as usize];
        let result = unsafe {
            CM_Get_Device_Interface_ListW(
                &GUID_DEVINTERFACE_USBPRINT,
                std::ptr::null(),
                buffer.as_mut_ptr(),
                size,
                CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
            )
        };
        match result {
            CR_SUCCESS => {
                return Ok(buffer
                    .split(|&unit| unit == 0)
                    .take_while(|path| !path.is_empty())
                    .map(|path| path.iter().copied().chain([0]).collect())
                    .collect());
            }
            CR_BUFFER_SMALL => {}
            _ => {
                return Err(
                    format!("Configuration Manager list query failed (0x{result:08x}).").into(),
                );
            }
        }
    }
    Err("The USB interface list kept changing during discovery. Try again.".into())
}

#[cfg(test)]
#[path = "../../tests/unit/discovery.rs"]
mod tests;
