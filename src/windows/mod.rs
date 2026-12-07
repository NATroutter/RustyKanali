pub mod service;
pub mod shortcut;
pub mod usbprint;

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
const PASE_INTERFACE_PREFIX: &str = r"\\?\usb#vid_391a&pid_1021#";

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

pub fn count_panorama_se_interfaces() -> Result<usize, String> {
    Ok(panorama_se_interfaces()?.len())
}

pub fn panorama_se_interfaces() -> Result<Vec<Vec<u16>>, String> {
    let mut paths = printer_interfaces()?;
    paths.retain(|path| {
        String::from_utf16_lossy(path)
            .to_ascii_lowercase()
            .starts_with(PASE_INTERFACE_PREFIX)
    });
    Ok(paths)
}

pub fn detected_models() -> Result<Vec<(&'static str, &'static str)>, String> {
    const MODELS: &[(&str, &str)] = &[
        ("1011", "PANORAMA"),
        ("1021", "PANORAMA SE"),
        ("1031", "PANORAMA WB"),
        ("1041", "STAGE ARGB 360"),
        ("1051", "HOLO 360"),
        ("1061", "PANORAMA SE"),
        ("1071", "PANORAMA SE V2"),
        ("10a1", "PANORAMA WB"),
        ("10b1", "PANORAMA"),
        ("2011", "TURRIS 620"),
    ];
    Ok(printer_interfaces()?
        .iter()
        .filter_map(|path| {
            let path = String::from_utf16_lossy(path).to_ascii_lowercase();
            let pid = path
                .strip_prefix(r"\\?\usb#vid_391a&pid_")?
                .split(['#', '&'])
                .next()?;
            MODELS.iter().copied().find(|&(id, _)| id == pid)
        })
        .collect())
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
