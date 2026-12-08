use std::ptr::null_mut;

use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_GETIDLIST_FILTER_ENUMERATOR, CM_GETIDLIST_FILTER_PRESENT, CM_Get_DevNode_PropertyW,
    CM_Get_DevNode_Status, CM_Get_Device_ID_List_SizeW, CM_Get_Device_ID_ListW,
    CM_LOCATE_DEVNODE_NORMAL, CM_LOCATE_DEVNODE_PHANTOM, CM_Locate_DevNodeW,
    CM_PROB_FAILED_POST_START, CR_BUFFER_SMALL, CR_SUCCESS,
};
use windows_sys::Win32::Devices::Properties::{
    DEVPKEY_Device_Address, DEVPKEY_Device_CompatibleIds, DEVPKEY_Device_Parent,
    DEVPROP_TYPE_STRING, DEVPROP_TYPE_STRING_LIST, DEVPROP_TYPE_UINT32, DEVPROPTYPE,
};
use windows_sys::Win32::Foundation::DEVPROPKEY;
use windows_sys::core::w;

/// Whether Windows failed to identify a device (Code 43, descriptor failure)
/// on a USB port where a supported TRYX display was last seen.
pub(crate) fn descriptor_failed_on_display_port() -> bool {
    let failed_ports: Vec<_> = usb_instances(CM_GETIDLIST_FILTER_PRESENT)
        .iter()
        .filter(|id| id.starts_with(r"USB\VID_0000&"))
        .filter_map(|id| device_node(id, CM_LOCATE_DEVNODE_NORMAL))
        .filter(|&node| has_descriptor_failure(node))
        .filter_map(usb_port)
        .collect();
    if failed_ports.is_empty() {
        return false;
    }

    usb_instances(0)
        .iter()
        .filter_map(|id| {
            let product = id
                .strip_prefix(r"USB\VID_391A&PID_")?
                .split(['&', '\\'])
                .next()?;
            crate::device::device_model(product)?;
            // A present TRYX device never identifies an unknown device on another port.
            if device_node(id, CM_LOCATE_DEVNODE_NORMAL).is_some() {
                return None;
            }
            usb_port(device_node(id, CM_LOCATE_DEVNODE_PHANTOM)?)
        })
        .any(|port| failed_ports.contains(&port))
}

fn usb_instances(flags: u32) -> Vec<String> {
    let filter = w!("USB");
    let flags = flags | CM_GETIDLIST_FILTER_ENUMERATOR;
    for _ in 0..3 {
        let mut size = 0;
        if unsafe { CM_Get_Device_ID_List_SizeW(&mut size, filter, flags) } != CR_SUCCESS {
            break;
        }
        let mut ids = vec![0_u16; size as usize];
        match unsafe { CM_Get_Device_ID_ListW(filter, ids.as_mut_ptr(), size, flags) } {
            CR_SUCCESS => {
                return ids
                    .split(|&unit| unit == 0)
                    .take_while(|id| !id.is_empty())
                    .map(|id| String::from_utf16_lossy(id).to_ascii_uppercase())
                    .collect();
            }
            CR_BUFFER_SMALL => continue,
            _ => break,
        }
    }
    Vec::new()
}

fn device_node(id: &str, flags: u32) -> Option<u32> {
    let id: Vec<u16> = id.encode_utf16().chain([0]).collect();
    let mut node = 0;
    (unsafe { CM_Locate_DevNodeW(&mut node, id.as_ptr(), flags) } == CR_SUCCESS).then_some(node)
}

fn has_descriptor_failure(node: u32) -> bool {
    let mut status = 0;
    let mut problem = 0;
    let result = unsafe { CM_Get_DevNode_Status(&mut status, &mut problem, node, 0) };
    result == CR_SUCCESS
        && problem == CM_PROB_FAILED_POST_START
        && property(
            node,
            &DEVPKEY_Device_CompatibleIds,
            DEVPROP_TYPE_STRING_LIST,
        )
        .is_some_and(|ids| {
            utf16(&ids).split(|&unit| unit == 0).any(|id| {
                String::from_utf16_lossy(id).eq_ignore_ascii_case(r"USB\DEVICE_DESCRIPTOR_FAILURE")
            })
        })
}

fn usb_port(node: u32) -> Option<(String, u32)> {
    let parent = property(node, &DEVPKEY_Device_Parent, DEVPROP_TYPE_STRING)?;
    let parent = String::from_utf16(&utf16(&parent)).ok()?;
    let address = property(node, &DEVPKEY_Device_Address, DEVPROP_TYPE_UINT32)?;
    let address = u32::from_le_bytes(address.try_into().ok()?);
    let parent = parent.trim_end_matches('\0');
    (!parent.is_empty() && address > 0).then(|| (parent.to_ascii_uppercase(), address))
}

fn utf16(bytes: &[u8]) -> Vec<u16> {
    let (pairs, _) = bytes.as_chunks();
    pairs.iter().copied().map(u16::from_le_bytes).collect()
}

fn property(node: u32, key: &DEVPROPKEY, expected: DEVPROPTYPE) -> Option<Vec<u8>> {
    let mut kind = 0;
    let mut size = 0;
    let result =
        unsafe { CM_Get_DevNode_PropertyW(node, key, &mut kind, null_mut(), &mut size, 0) };
    if result != CR_BUFFER_SMALL {
        return None;
    }
    let mut bytes = vec![0; size as usize];
    let result =
        unsafe { CM_Get_DevNode_PropertyW(node, key, &mut kind, bytes.as_mut_ptr(), &mut size, 0) };
    bytes.truncate(size as usize);
    (result == CR_SUCCESS && kind == expected).then_some(bytes)
}
