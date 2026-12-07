pub mod service;
pub mod shortcut;
mod usb_diagnostics;
pub mod usbprint;
pub use usb_diagnostics::DESCRIPTOR_FAILURE;
pub const NO_DISPLAY: &str = "No recognized TRYX display connected.";

use crate::playback::media::Format;
use std::ptr;

#[repr(C)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

const USB_PRINTER_INTERFACE: Guid = Guid {
    data1: 0x28d78fad,
    data2: 0x5a12,
    data3: 0x11d1,
    data4: [0xae, 0x5b, 0x00, 0x00, 0xf8, 0x03, 0xa8, 0xc2],
};
const CR_SUCCESS: u32 = 0;
const CR_BUFFER_SMALL: u32 = 0x1a;
const PRESENT: u32 = 0;
const MODELS: &[(&str, &str, Format)] = &[
    ("1011", "PANORAMA", Format::Panorama),
    ("1021", "PANORAMA SE", Format::Panorama),
    ("1031", "PANORAMA WB", Format::Panorama),
    ("1041", "STAGE ARGB 360", Format::Stage),
    ("1051", "HOLO 360", Format::Holo),
    ("1061", "PANORAMA SE", Format::Panorama),
    ("1071", "PANORAMA SE V2", Format::Panorama),
    ("10a1", "PANORAMA WB", Format::Panorama),
    ("10b1", "PANORAMA", Format::Panorama),
    ("2011", "TURRIS 620", Format::Turris),
];

pub fn device_format(id: &str) -> Option<Format> {
    MODELS
        .iter()
        .find(|&&(pid, _, _)| id.eq_ignore_ascii_case(pid))
        .map(|&(_, _, format)| format)
}

pub fn device_model(id: &str) -> Option<&'static str> {
    MODELS
        .iter()
        .find(|&&(pid, _, _)| id.eq_ignore_ascii_case(pid))
        .map(|&(_, name, _)| name)
}

#[link(name = "cfgmgr32")]
unsafe extern "system" {
    fn CM_Get_Device_Interface_List_SizeW(
        size: *mut u32,
        interface_class: *const Guid,
        device_id: *const u16,
        flags: u32,
    ) -> u32;
    fn CM_Get_Device_Interface_ListW(
        interface_class: *const Guid,
        device_id: *const u16,
        buffer: *mut u16,
        buffer_length: u32,
        flags: u32,
    ) -> u32;
}

pub fn count_display_interfaces() -> Result<usize, String> {
    Ok(display_interfaces()?.len())
}

pub fn connected_format() -> Result<Format, String> {
    let interfaces = display_interfaces()?;
    let mut formats = interfaces.into_iter().map(|(_, _, format, _)| format);
    let first = formats.next().ok_or(NO_DISPLAY)?;
    if formats.any(|format| format != first) {
        return Err("Multiple display profiles detected. Connect one display or use Playback to verify the connected device.".into());
    }
    Ok(first)
}

fn matches_product(id: &str, product: &str) -> bool {
    let product = product.trim().to_ascii_uppercase();
    let product = product.strip_prefix("TRYX ").unwrap_or(&product);
    match id {
        "1011" | "10b1" => matches!(product, "PANO" | "PANORAMA" | "PANORAMA ARGB"),
        "1021" | "1061" => matches!(product, "PASE" | "PANORAMA SE"),
        "1031" | "10a1" => matches!(product, "PAWB" | "PANORAMA WB"),
        "1041" => matches!(product, "HICU" | "STAGE" | "STAGE ARGB 360"),
        "1051" => matches!(product, "HOLO" | "HOLO 360" | "HOLO ARGB 360"),
        "1071" => matches!(product, "PASEV2" | "PASE V2" | "PANORAMA SE V2"),
        "2011" => matches!(product, "TURRIS" | "TURRIS 620"),
        _ => false,
    }
}

type DisplayInterface = (&'static str, &'static str, Format, Vec<u16>);

fn display_interfaces() -> Result<Vec<DisplayInterface>, String> {
    Ok(printer_interfaces()?
        .into_iter()
        .filter_map(|path| {
            let name = String::from_utf16_lossy(&path).to_ascii_lowercase();
            let pid = name
                .strip_prefix(r"\\?\usb#vid_391a&pid_")?
                .split(['#', '&'])
                .next()?;
            let &(id, model, format) = MODELS.iter().find(|&&(id, _, _)| pid == id)?;
            Some((id, model, format, path))
        })
        .collect())
}

pub fn detected_models() -> Result<Vec<(&'static str, &'static str)>, String> {
    Ok(detected_displays()?
        .into_iter()
        .map(|(id, model, _)| (id, model))
        .collect())
}

pub type DetectedDisplay = (&'static str, &'static str, Vec<u16>);

pub fn detected_displays() -> Result<Vec<DetectedDisplay>, String> {
    let mut devices: Vec<_> = display_interfaces()?
        .into_iter()
        .map(|(id, model, _, path)| (id, model, path))
        .collect();
    if devices.is_empty() && usb_diagnostics::descriptor_failed_on_display_port() {
        return Err(DESCRIPTOR_FAILURE.into());
    }
    devices.sort_unstable();
    devices.dedup();
    Ok(devices)
}

fn printer_interfaces() -> Result<Vec<Vec<u16>>, String> {
    for _ in 0..3 {
        let mut size = 0;
        // The size is measured in UTF-16 code units, including the final NUL.
        let result = unsafe {
            CM_Get_Device_Interface_List_SizeW(
                &mut size,
                &USB_PRINTER_INTERFACE,
                ptr::null(),
                PRESENT,
            )
        };
        if result != CR_SUCCESS {
            return Err(format!(
                "Configuration Manager size query failed (0x{result:08x})"
            ));
        }
        if size == 0 {
            return Ok(Vec::new());
        }

        let mut buffer = vec![0_u16; size as usize];
        // The buffer has room for exactly the requested number of UTF-16 units.
        let result = unsafe {
            CM_Get_Device_Interface_ListW(
                &USB_PRINTER_INTERFACE,
                ptr::null(),
                buffer.as_mut_ptr(),
                size,
                PRESENT,
            )
        };
        match result {
            CR_SUCCESS => {
                let paths = buffer
                    .split(|unit| *unit == 0)
                    .take_while(|path| !path.is_empty())
                    .map(|path| path.iter().copied().chain([0]).collect())
                    .collect();
                return Ok(paths);
            }
            // A device can arrive between the size query and the list query.
            CR_BUFFER_SMALL => continue,
            _ => {
                return Err(format!(
                    "Configuration Manager list query failed (0x{result:08x})"
                ));
            }
        }
    }
    Err("USB interface list changed during discovery. Try the probe again.".into())
}
