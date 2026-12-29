//! Windows port enumeration.
//!
//! SetupAPI over the `Ports` AND `Modem` device classes supplies the
//! USB/PCI devices and their properties (problem devices and `LPT*` names
//! are skipped, like `serialport` 4); the `HARDWARE\DEVICEMAP\SERIALCOMM`
//! registry value list supplements the plain motherboard UARTs.
//! VID/PID/serial come from the device instance ID
//! (`enumerate::parse_usb_device_instance_id`), falling back to the parent
//! device for composite (`MI_`) children.

use std::io;

use windows_sys::{
    core::{GUID, PCWSTR},
    Win32::{
        Devices::DeviceAndDriverInstallation::{
            CM_Get_DevNode_Status, CM_Get_Device_IDW, CM_Get_Parent, SetupDiDestroyDeviceInfoList,
            SetupDiEnumDeviceInfo, SetupDiGetClassDevsW, SetupDiGetDeviceInstanceIdW,
            SetupDiGetDeviceRegistryPropertyW, SetupDiOpenDevRegKey, CR_SUCCESS, DICS_FLAG_GLOBAL,
            DIGCF_PRESENT, DIREG_DEV, GUID_DEVCLASS_MODEM, GUID_DEVCLASS_PORTS, HDEVINFO,
            MAX_DEVICE_ID_LEN, SPDRP_DEVICEDESC, SPDRP_FRIENDLYNAME, SPDRP_MFG, SP_DEVINFO_DATA,
        },
        Foundation::{ERROR_SUCCESS, INVALID_HANDLE_VALUE, WIN32_ERROR},
        System::Registry::{
            RegCloseKey, RegEnumValueW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE,
            KEY_READ, REG_SZ,
        },
    },
};

use crate::{
    enumerate::{devnode_is_healthy, keep_port_name, parse_usb_device_instance_id},
    info::{SerialPortInfo, SerialPortType, UsbPortInfo},
};

pub(super) fn available_ports() -> io::Result<Vec<SerialPortInfo>> {
    let mut ports: Vec<SerialPortInfo> = Vec::new();
    // serialport 4 enumerates the Ports AND Modem device classes (USB/PCI
    // serial adapters report under Ports, cellular modems under Modem).
    for class_guid in [GUID_DEVCLASS_PORTS, GUID_DEVCLASS_MODEM] {
        unsafe { collect_setupapi_ports(class_guid, &mut ports)? };
    }
    unsafe { collect_serialcomm_ports(&mut ports) };
    Ok(ports)
}

/// Enumerate present `Ports`-class devices through SetupAPI and turn each
/// one with a `PortName` dev-registry value into a [`SerialPortInfo`].
///
/// # Safety
///
/// Standard Windows API safety: all handles are opened and closed here and
/// buffers are plain PODs passed with their lengths.
unsafe fn collect_setupapi_ports(
    class_guid: GUID,
    ports: &mut Vec<SerialPortInfo>,
) -> io::Result<()> {
    let device_list = SetupDiGetClassDevsW(
        &class_guid,
        std::ptr::null(),
        std::ptr::null_mut(),
        DIGCF_PRESENT,
    );
    // HDEVINFO is an isize handle; failure is INVALID_HANDLE_VALUE (-1).
    if device_list == INVALID_HANDLE_VALUE as HDEVINFO {
        return Err(io::Error::last_os_error());
    }

    let mut index: u32 = 0;
    loop {
        let mut device_info = SP_DEVINFO_DATA {
            cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
            ClassGuid: GUID::from_u128(0),
            DevInst: 0,
            Reserved: 0,
        };
        if SetupDiEnumDeviceInfo(device_list, index, &mut device_info) == 0 {
            // ERROR_NO_MORE_ITEMS (or a real failure) ends the enumeration;
            // per-device errors must not abort the whole scan.
            break;
        }
        index += 1;

        // A devnode that reported a problem code has no usable port behind
        // it (serialport 4 skips those).
        let mut status: u32 = 0;
        let mut problem: u32 = 0;
        if CM_Get_DevNode_Status(&mut status, &mut problem, device_info.DevInst, 0) == CR_SUCCESS
            && !devnode_is_healthy(status)
        {
            continue;
        }

        let Some(port_name) = dev_reg_port_name(device_list, &device_info) else {
            continue;
        };
        // Parallel ports surface in the Ports class but are not serial.
        if !keep_port_name(&port_name) {
            continue;
        }

        let port_type = match usb_info_for_device(device_list, &device_info) {
            Some(info) => SerialPortType::UsbPort(info),
            None => SerialPortType::Unknown,
        };
        ports.push(SerialPortInfo {
            port_name,
            port_type,
        });
    }

    SetupDiDestroyDeviceInfoList(device_list);
    Ok(())
}

/// VID/PID/manufacturer/product/serial for one SetupAPI device, or `None`
/// when it is not a USB device (builtin UART, PCI multiport cards, ...).
///
/// # Safety
///
/// `device_list`/`device_info` must come from the enumeration above and stay
/// valid for the duration of the call.
unsafe fn usb_info_for_device(
    device_list: HDEVINFO,
    device_info: &SP_DEVINFO_DATA,
) -> Option<UsbPortInfo> {
    let instance_id = device_instance_id(device_list, device_info)?;
    let mut id = parse_usb_device_instance_id(&instance_id)?;

    // Composite (MI_) children do not carry the serial themselves; the
    // parent USB device does.
    if id.serial_number.is_none() {
        if let Some(parent) = parent_device_id(device_info.DevInst) {
            if let Some(parent_id) = parse_usb_device_instance_id(&parent) {
                id.serial_number = parent_id.serial_number;
            }
        }
    }

    // serialport 4: manufacturer comes from SPDRP_MFG with the
    // ";provider" tail trimmed, product from SPDRP_FRIENDLYNAME with the
    // device description as fallback.
    let manufacturer = device_registry_string(device_list, device_info, SPDRP_MFG)
        .map(|mfg| match mfg.rsplit(';').next() {
            Some(tail) => tail.trim().to_owned(),
            None => mfg,
        })
        .filter(|m| !m.is_empty());
    let product = match device_registry_string(device_list, device_info, SPDRP_FRIENDLYNAME) {
        Some(name) if !name.is_empty() => Some(name),
        _ => device_registry_string(device_list, device_info, SPDRP_DEVICEDESC)
            .filter(|d| !d.is_empty()),
    };
    Some(UsbPortInfo {
        vid: id.vid,
        pid: id.pid,
        serial_number: id.serial_number,
        manufacturer,
        product,
    })
}

/// The `PortName` value (e.g. `COM3`) from the device's driver registry key.
///
/// # Safety
///
/// Same lifetime rules as [`usb_info_for_device`].
unsafe fn dev_reg_port_name(
    device_list: HDEVINFO,
    device_info: &SP_DEVINFO_DATA,
) -> Option<String> {
    let key = SetupDiOpenDevRegKey(
        device_list,
        device_info,
        DICS_FLAG_GLOBAL,
        0,
        DIREG_DEV,
        KEY_READ,
    );
    if key.is_null() || key == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut buffer = [0u8; 128];
    let mut length = buffer.len() as u32;
    let mut value_type: u32 = 0;
    let name = if RegQueryValueExW(
        key,
        utf16("PortName").as_ptr(),
        std::ptr::null(),
        &mut value_type,
        buffer.as_mut_ptr(),
        &mut length,
    ) == ERROR_SUCCESS
        && value_type == REG_SZ
    {
        utf16_to_string(&buffer[..length as usize])
    } else {
        None
    };
    RegCloseKey(key);
    name.filter(|s| !s.is_empty())
}

/// A `REG_SZ` device property (`SPDRP_MFG`, `SPDRP_DEVICEDESC`, ...).
///
/// # Safety
///
/// Same lifetime rules as [`usb_info_for_device`].
unsafe fn device_registry_string(
    device_list: HDEVINFO,
    device_info: &SP_DEVINFO_DATA,
    property: u32,
) -> Option<String> {
    let mut buffer = [0u8; 512];
    let mut value_type: u32 = 0;
    if SetupDiGetDeviceRegistryPropertyW(
        device_list,
        device_info,
        property,
        &mut value_type,
        buffer.as_mut_ptr(),
        buffer.len() as u32,
        std::ptr::null_mut(),
    ) == 0
        || value_type != REG_SZ
    {
        return None;
    }
    utf16_to_string(&buffer).filter(|s| !s.is_empty())
}

/// The device instance ID (e.g. `USB\VID_1D50&PID_6018&MI_00\6&2E50D0C8&0`).
///
/// # Safety
///
/// Same lifetime rules as [`usb_info_for_device`].
unsafe fn device_instance_id(
    device_list: HDEVINFO,
    device_info: &SP_DEVINFO_DATA,
) -> Option<String> {
    let mut buffer = [0u16; MAX_DEVICE_ID_LEN as usize];
    if SetupDiGetDeviceInstanceIdW(
        device_list,
        device_info,
        buffer.as_mut_ptr(),
        buffer.len() as u32,
        std::ptr::null_mut(),
    ) == 0
    {
        return None;
    }
    utf16_ptr_to_string(&buffer)
}

/// Instance ID of the parent device in the enumerator tree.
///
/// # Safety
///
/// `devinst` must be a valid device instance number.
unsafe fn parent_device_id(devinst: u32) -> Option<String> {
    let mut parent: u32 = 0;
    if CM_Get_Parent(&mut parent, devinst, 0) != CR_SUCCESS {
        return None;
    }
    let mut buffer = [0u16; MAX_DEVICE_ID_LEN as usize];
    if CM_Get_Device_IDW(parent, buffer.as_mut_ptr(), buffer.len() as u32, 0) != CR_SUCCESS {
        return None;
    }
    utf16_ptr_to_string(&buffer)
}

/// Ports registered under `HARDWARE\DEVICEMAP\SERIALCOMM` that SetupAPI did
/// not already report (best effort: failure leaves the list untouched).
///
/// # Safety
///
/// Registry access with a local key handle only.
unsafe fn collect_serialcomm_ports(ports: &mut Vec<SerialPortInfo>) {
    let mut key: HKEY = std::ptr::null_mut();
    if RegOpenKeyExW(
        HKEY_LOCAL_MACHINE,
        utf16(r"HARDWARE\DEVICEMAP\SERIALCOMM").as_ptr(),
        0,
        KEY_READ,
        &mut key,
    ) != ERROR_SUCCESS
    {
        return;
    }

    let mut index: u32 = 0;
    loop {
        let mut name = [0u16; 256];
        let mut name_len = name.len() as u32;
        let mut data = [0u8; 256];
        let mut data_len = data.len() as u32;
        let mut value_type: u32 = 0;
        let status: WIN32_ERROR = RegEnumValueW(
            key,
            index,
            name.as_mut_ptr(),
            &mut name_len,
            std::ptr::null(),
            &mut value_type,
            data.as_mut_ptr(),
            &mut data_len,
        );
        if status != ERROR_SUCCESS {
            break; // ERROR_NO_MORE_ITEMS or a per-value failure
        }
        index += 1;

        if value_type != REG_SZ {
            continue;
        }
        let Some(com_name) = utf16_to_string(&data[..data_len as usize]).filter(|s| !s.is_empty())
        else {
            continue;
        };
        // SetupAPI entries keep their USB metadata; SERIALCOMM only adds the
        // plain names that are missing.
        if ports
            .iter()
            .any(|p| p.port_name.eq_ignore_ascii_case(&com_name))
        {
            continue;
        }
        ports.push(SerialPortInfo {
            port_name: com_name,
            port_type: SerialPortType::Unknown,
        });
    }

    RegCloseKey(key);
}

fn utf16(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Decode a `REG_SZ` byte buffer (little-endian UTF-16, NUL terminated).
fn utf16_to_string(bytes: &[u8]) -> Option<String> {
    let whole_pairs = bytes.len() - (bytes.len() % 2);
    let units: Vec<u16> = bytes[..whole_pairs]
        .chunks(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .take_while(|&unit| unit != 0)
        .collect();
    if units.is_empty() {
        None
    } else {
        Some(String::from_utf16_lossy(&units))
    }
}

/// Decode a NUL-terminated UTF-16 buffer written by the Windows API.
fn utf16_ptr_to_string(buffer: &[u16]) -> Option<String> {
    let len = buffer
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(buffer.len());
    if len == 0 {
        None
    } else {
        Some(String::from_utf16_lossy(&buffer[..len]))
    }
}

// `PCWSTR` is used through `utf16(...).as_ptr()` calls above; keep the
// import honest for the case where a signature names it directly.
const _: Option<PCWSTR> = None;
