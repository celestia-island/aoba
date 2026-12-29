//! Port enumeration ([`available_ports`]) and the pure parsers it relies on.
//!
//! - Unix (non-Apple): the absolute `/dev/...` name set from the `serial2`
//!   backend (backed by `/sys/class/tty`), enriched with USB metadata from
//!   sysfs when the tty has a USB device ancestor. No shell-out and no libudev, so it also works on OpenHarmony
//!   (where it may legitimately return an empty list).
//! - Apple: `/dev/tty.*`/`/dev/cu.*` names, type `Unknown`.
//! - Windows: see `enumerate_windows.rs`.

use std::io;

use crate::info::SerialPortInfo;

// Only the Linux-style Unix enumeration consumes sysfs; Apple lists
// /dev names and Windows enumerates through SetupAPI.
#[cfg(all(unix, not(any(target_os = "macos", target_os = "ios"))))]
use crate::info::UsbPortInfo;

/// Returns the serial ports currently available on the system.
///
/// # Errors
///
/// Returns an error only if the underlying system enumeration fails
/// (e.g. `/dev` cannot be read on Unix, or the SetupAPI call fails on
/// Windows). An empty list is not an error.
pub fn available_ports() -> io::Result<Vec<SerialPortInfo>> {
    #[cfg(unix)]
    {
        unix::available_ports()
    }

    #[cfg(windows)]
    {
        crate::enumerate_windows::available_ports()
    }

    #[cfg(not(any(unix, windows)))]
    {
        Ok(Vec::new())
    }
}

// ---------------------------------------------------------------------
// Unix

#[cfg(unix)]
mod unix {
    use std::io;

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    use super::DEV_PATH;

    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    use super::usb_info_from_sysfs_device;
    use crate::info::{SerialPortInfo, SerialPortType};

    pub(super) fn available_ports() -> io::Result<Vec<SerialPortInfo>> {
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        {
            apple_ports()
        }

        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        {
            dev_scan_ports()
        }
    }

    /// Apple platforms expose dial-out (`cu.`) and call-in (`tty.`) nodes;
    /// the hardware type is not derivable without IOKit, so entries stay
    /// `Unknown`.
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    fn apple_ports() -> io::Result<Vec<SerialPortInfo>> {
        let mut ports = Vec::new();
        for entry in std::fs::read_dir(DEV_PATH)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("tty.") || name.starts_with("cu.") {
                // serialport 4 and serial2 both report absolute /dev paths on
                // macOS; consumers pass them straight back into new(name, baud).
                ports.push(SerialPortInfo {
                    port_name: format!("{DEV_PATH}/{name}"),
                    port_type: SerialPortType::Unknown,
                });
            }
        }
        ports.sort_by(|a, b| a.port_name.cmp(&b.port_name));
        Ok(ports)
    }

    /// Linux / OpenHarmony / other Unix: take the name set from the
    /// `serial2` backend's own enumeration (it reads `/sys/class/tty`, so
    /// an image without sysfs yields an error, as serialport 4's sysfs walk
    /// does; the usual nodes are filtered to char devices) and enrich each
    /// tty with sysfs USB-ancestor metadata. The paths stay absolute —
    /// `serialport` 4 and `serial2` both return `/dev/...`, and consumers
    /// pass them straight back into `new(name, baud)`.
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    fn dev_scan_ports() -> io::Result<Vec<SerialPortInfo>> {
        let mut ports = Vec::new();
        for path in serial2::SerialPort::available_ports()? {
            let port_name = path.to_string_lossy().into_owned();
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| port_name.clone());
            let port_type = sysfs_device_dir_for_tty(&name)
                .and_then(|dir| usb_info_from_sysfs_device(&dir))
                .map_or(SerialPortType::Unknown, SerialPortType::UsbPort);
            ports.push(SerialPortInfo {
                port_name,
                port_type,
            });
        }
        ports.sort_by(|a, b| a.port_name.cmp(&b.port_name));
        Ok(ports)
    }

    /// Resolve the sysfs device directory of a tty, e.g.
    /// `/sys/class/tty/ttyUSB0/device` (a symlink into the device tree).
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    fn sysfs_device_dir_for_tty(name: &str) -> Option<std::path::PathBuf> {
        std::fs::canonicalize(format!("/sys/class/tty/{name}/device")).ok()
    }
}

/// Walk up from a sysfs device directory (possibly an interface directory
/// like `1-1:1.0`) until a directory carrying `idVendor` is found, and read
/// the USB device identity from it. Returns `None` when the tty has no USB
/// ancestor (builtin `ttyS*`, pty devices) or when the identity cannot be
/// parsed.
///
/// Only the Linux-style Unix enumeration consumes sysfs; Apple lists
/// `/dev/tty.*`/`/dev/cu.*` names and Windows enumerates through SetupAPI.
#[cfg(all(unix, not(any(target_os = "macos", target_os = "ios"))))]
pub(crate) fn usb_info_from_sysfs_device(device_dir: &std::path::Path) -> Option<UsbPortInfo> {
    let mut current = Some(device_dir);
    while let Some(dir) = current {
        if dir.join("idVendor").is_file() {
            return read_usb_device_dir(dir);
        }
        current = dir.parent();
    }
    None
}

/// Read the USB identity (`idVendor`, `idProduct`, and the optional
/// `serial`/`manufacturer`/`product` strings) from a sysfs USB device
/// directory.
#[cfg(all(unix, not(any(target_os = "macos", target_os = "ios"))))]
fn read_usb_device_dir(dir: &std::path::Path) -> Option<UsbPortInfo> {
    let vid = u16::from_str_radix(&read_trim(&dir.join("idVendor"))?, 16).ok()?;
    let pid = u16::from_str_radix(&read_trim(&dir.join("idProduct"))?, 16).ok()?;
    let serial_number = read_trim(&dir.join("serial"));
    let manufacturer = read_trim(&dir.join("manufacturer"));
    let product = read_trim(&dir.join("product"));
    Some(UsbPortInfo {
        vid,
        pid,
        serial_number,
        manufacturer,
        product,
    })
}

/// Read a file and return its trimmed content, or `None` when the file is
/// absent or empty.
#[cfg(all(unix, not(any(target_os = "macos", target_os = "ios"))))]
fn read_trim(path: &std::path::Path) -> Option<String> {
    let raw = std::fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
const DEV_PATH: &str = "/dev";

/// CM_DEVNODE_STATUS_FLAGS bit set when the device is not working
/// (Microsoft docs: DN_HAS_PROBLEM = 0x400); defined locally so the pure
/// Windows filters are unit-testable on every platform.
#[cfg(any(windows, test))]
pub(crate) const DN_HAS_PROBLEM: u32 = 0x400;

/// Ports whose devnode reports a problem code are skipped (serialport-4
/// behavior: a device that failed to start has no usable port behind it).
#[cfg(any(windows, test))]
pub(crate) fn devnode_is_healthy(status: u32) -> bool {
    status & DN_HAS_PROBLEM == 0
}

/// Parallel-port names (LPT-prefixed) surface in the Ports class but are
/// not serial ports — drop them (serialport-4 behavior).
#[cfg(any(windows, test))]
pub(crate) fn keep_port_name(name: &str) -> bool {
    !name.to_ascii_uppercase().starts_with("LPT")
}

/// Manufacturer string as serialport 4 reports it: `SPDRP_MFG` carries a
/// `;provider` tail on some drivers — keep the last segment, trimmed, and
/// drop the value when nothing is left (pure, unit-tested everywhere).
#[cfg(any(windows, test))]
pub(crate) fn trim_manufacturer(mfg: Option<String>) -> Option<String> {
    mfg.map(|mfg| match mfg.rsplit(';').next() {
        Some(tail) => tail.trim().to_owned(),
        None => mfg,
    })
    .filter(|m| !m.is_empty())
}

/// Product string as serialport 4 reports it: the friendly name when the
/// driver provides one, otherwise the device description; empty values
/// fall through and an all-empty pair yields `None` (pure).
#[cfg(any(windows, test))]
pub(crate) fn pick_product(
    friendly_name: Option<String>,
    device_description: Option<String>,
) -> Option<String> {
    match friendly_name {
        Some(name) if !name.is_empty() => Some(name),
        _ => device_description.filter(|d| !d.is_empty()),
    }
}

// ---------------------------------------------------------------------
// Windows device-instance IDs (pure parsing, unit-tested everywhere)

/// VID/PID plus optional serial number parsed out of a Windows device
/// instance ID or hardware ID.
#[cfg(any(windows, test))]
pub(crate) struct UsbDeviceId {
    pub vid: u16,
    pub pid: u16,
    pub serial_number: Option<String>,
}

/// Parse a USB device instance ID / hardware ID string.
///
/// Recognized shapes (Windows driver-installer formats, case-insensitive):
///
/// - `USB\VID_F055&PID_9802\385435603432` — the instance segment is the
///   serial number.
/// - `USB\VID_1D50&PID_6018&MI_00\6&A694CA9&0&0000` — composite child:
///   VID/PID only; the caller resolves the serial from the parent device.
/// - `USB\VID_1D50&PID_6018\6&2E50D0C8&0&0000` — parent without serial:
///   the generated locator reports only its first segment ("6"), as
///   serialport 4 does.
/// - `FTDIBUS\VID_0403+PID_6001+A702TB52A\0000` — FTDI: serial embedded
///   in the enumerator-specific segment after `+`.
///
/// Returns `None` for anything without `VID_`/`PID_` tokens.
#[cfg(any(windows, test))]
pub(crate) fn parse_usb_device_instance_id(id: &str) -> Option<UsbDeviceId> {
    let segments: Vec<&str> = id.split('\\').collect();
    let middle = *segments.get(1)?;
    let upper = middle.to_ascii_uppercase();

    let vid = hex_token(&upper, "VID_")?;
    let pid = hex_token(&upper, "PID_")?;

    // Composite children carry their own generated instance string, not a
    // serial number; the caller walks to the parent for that.
    if upper.contains("MI_") {
        return Some(UsbDeviceId {
            vid,
            pid,
            serial_number: None,
        });
    }

    // FTDI-style enumerator IDs separate the fields with `+` and embed the
    // serial as the third field. A two-field `+` form carries a generated
    // locator instead of a real serial; serialport-4 reports only its first
    // `&`-segment (USB\VID_1D50&PID_6018+6&A694CA9&0&0000 -> Some("6")).
    if upper.contains('+') {
        let fields: Vec<&str> = middle.split('+').collect();
        let serial_number = match fields.len() {
            3.. => fields
                .get(2)
                .filter(|s| !s.is_empty())
                .map(|s| trunc_at_ampersand(s)),
            2 => fields
                .get(1)
                .filter(|s| !s.is_empty())
                .map(|s| trunc_at_ampersand(s)),
            _ => None,
        };
        return Some(UsbDeviceId {
            vid,
            pid,
            serial_number,
        });
    }

    // Plain USB: the instance segment behind the final backslash is the
    // serial when the device has one. A generated locator is truncated at its first
    // `&` (serialport-4 spec: USB\VID_1D50&PID_6018\6&2E50D0C8&0&0000
    // -> Some("6")).
    let serial_number = segments
        .get(2)
        .filter(|s| !s.is_empty())
        .map(|s| trunc_at_ampersand(s));
    Some(UsbDeviceId {
        vid,
        pid,
        serial_number,
    })
}

/// The serial segment runs to the next `&` at most (serialport-4 spec).
#[cfg(any(windows, test))]
fn trunc_at_ampersand(segment: &str) -> String {
    segment.split('&').next().unwrap_or(segment).to_owned()
}

/// Parse the 4 hex digits following `token` (found in the upper-cased
/// `upper`).
#[cfg(any(windows, test))]
fn hex_token(upper: &str, token: &str) -> Option<u16> {
    let start = upper.find(token)?.checked_add(token.len())?;
    let digits = upper.get(start..start.checked_add(4)?)?;
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u16::from_str_radix(digits, 16).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_usb_instance_ids() {
        let id = parse_usb_device_instance_id(r"USB\VID_F055&PID_9802\385435603432").unwrap();
        assert_eq!((id.vid, id.pid), (0xF055, 0x9802));
        assert_eq!(id.serial_number.as_deref(), Some("385435603432"));
    }

    #[test]
    fn parses_composite_child_without_serial() {
        let id =
            parse_usb_device_instance_id(r"USB\VID_1D50&PID_6018&MI_00\6&A694CA9&0&0000").unwrap();
        assert_eq!((id.vid, id.pid), (0x1D50, 0x6018));
        assert_eq!(id.serial_number, None);
    }

    #[test]
    fn parses_parent_instance_with_generated_locator() {
        // serialport-4 spec: a generated locator reports only up to the '&'
        let id = parse_usb_device_instance_id(r"USB\VID_1D50&PID_6018\6&2E50D0C8&0&0000").unwrap();
        assert_eq!((id.vid, id.pid), (0x1D50, 0x6018));
        assert_eq!(id.serial_number.as_deref(), Some("6"));
    }

    #[test]
    fn parses_plus_form_generated_locator() {
        let id = parse_usb_device_instance_id(r"USB\VID_1D50&PID_6018+6&A694CA9&0&0000").unwrap();
        assert_eq!((id.vid, id.pid), (0x1D50, 0x6018));
        assert_eq!(id.serial_number.as_deref(), Some("6"));
    }

    #[test]
    fn parses_unicode_serials_stopped_at_ampersand() {
        let id = parse_usb_device_instance_id(r"USB\VID_F055&PID_9802\3854356β03432&test").unwrap();
        assert_eq!(id.serial_number.as_deref(), Some("3854356β03432"));
        let id = parse_usb_device_instance_id(r"USB\VID_F055&PID_9802\3854356β03432").unwrap();
        assert_eq!(id.serial_number.as_deref(), Some("3854356β03432"));
        let id = parse_usb_device_instance_id(r"USB\VID_F055&PID_9802\3854356β").unwrap();
        assert_eq!(id.serial_number.as_deref(), Some("3854356β"));
    }

    #[test]
    fn parses_serial_with_underscore_and_dashes() {
        let id = parse_usb_device_instance_id(r"USB\VID_0483&PID_5740\TMCS_B000000000").unwrap();
        assert_eq!(id.serial_number.as_deref(), Some("TMCS_B000000000"));
        let id = parse_usb_device_instance_id(r"USB\VID_303A&PID_1001\SERIAL-123-456").unwrap();
        assert_eq!((id.vid, id.pid), (0x303A, 0x1001));
        assert_eq!(id.serial_number.as_deref(), Some("SERIAL-123-456"));
    }

    #[test]
    fn parses_parent_for_composite_serial() {
        // the caller resolves the serial of an MI_ child from this parent ID
        let id = parse_usb_device_instance_id(r"USB\VID_1D50&PID_6018\85A12F01").unwrap();
        assert_eq!(id.serial_number.as_deref(), Some("85A12F01"));
    }

    #[test]
    fn port_name_and_devnode_filters() {
        assert!(keep_port_name("COM3"));
        assert!(keep_port_name("com10"));
        assert!(!keep_port_name("LPT1"));
        assert!(!keep_port_name("lpt2"));
        assert!(devnode_is_healthy(0));
        assert!(devnode_is_healthy(0x2)); // DN_DRIVER_LOADED only
        assert!(!devnode_is_healthy(DN_HAS_PROBLEM));
        assert!(!devnode_is_healthy(0x400 | 0x2));
    }

    #[test]
    fn windows_metadata_fields_follow_serialport() {
        // SPDRP_MFG keeps the provider tail trimmed; an empty result is None
        assert_eq!(
            trim_manufacturer(Some("Silicon Labs;Microsoft".into())).as_deref(),
            Some("Microsoft")
        );
        assert_eq!(
            trim_manufacturer(Some("  FTDI  ".into())).as_deref(),
            Some("FTDI")
        );
        assert_eq!(trim_manufacturer(Some("   ".into())), None);
        assert_eq!(trim_manufacturer(None), None);
        // product: friendly name wins, description is the fallback
        assert_eq!(
            pick_product(Some("CP210x".into()), Some("USB Serial".into())).as_deref(),
            Some("CP210x")
        );
        assert_eq!(
            pick_product(Some(String::new()), Some("USB Serial".into())).as_deref(),
            Some("USB Serial")
        );
        assert_eq!(pick_product(None, Some(String::new())), None);
        assert_eq!(pick_product(None, None), None);
    }

    #[test]
    fn parses_ftdi_enumerator_id() {
        let id = parse_usb_device_instance_id(r"FTDIBUS\VID_0403+PID_6001+A702TB52A\0000").unwrap();
        assert_eq!((id.vid, id.pid), (0x0403, 0x6001));
        assert_eq!(id.serial_number.as_deref(), Some("A702TB52A"));
    }

    #[test]
    fn parses_lower_case_ids() {
        let id = parse_usb_device_instance_id(r"usb\vid_1a86&pid_7523\abc-123").unwrap();
        assert_eq!((id.vid, id.pid), (0x1A86, 0x7523));
        assert_eq!(id.serial_number.as_deref(), Some("abc-123"));
    }

    #[test]
    fn rejects_non_usb_ids() {
        assert!(parse_usb_device_instance_id(r"ACPI\PNP0501\0").is_none());
        assert!(parse_usb_device_instance_id(r"USB\VID_ABCD\1").is_none()); // no PID_
        assert!(parse_usb_device_instance_id("USB\\").is_none());
    }

    // Fixture-shaped test for the sysfs walker: build a device tree the way
    // /sys presents a USB tty (interface dir without idVendor, parent with
    // idVendor) and verify the walk-up finds the identity. Linux-style Unix
    // targets only: Apple and Windows do not consume sysfs here.
    #[cfg(all(test, unix, not(any(target_os = "macos", target_os = "ios"))))]
    #[test]
    fn sysfs_walker_reads_usb_ancestor() {
        use std::fs;

        let root = std::env::temp_dir().join(format!("aoba-serial-sysfs-{}", std::process::id()));
        let iface = root.join("devices/usb1/1-1/1-1:1.0");
        let device = root.join("devices/usb1/1-1");
        fs::create_dir_all(&iface).unwrap();
        fs::write(device.join("idVendor"), "1a86\n").unwrap();
        fs::write(device.join("idProduct"), "7523\n").unwrap();
        fs::write(device.join("serial"), "ABC123\n").unwrap();
        fs::write(device.join("manufacturer"), "QinHeng Electronics\n").unwrap();
        fs::write(device.join("product"), "USB Serial\n").unwrap();

        // interface directory (no idVendor) walks up to the USB device dir
        let info = usb_info_from_sysfs_device(&iface).unwrap();
        assert_eq!((info.vid, info.pid), (0x1A86, 0x7523));
        assert_eq!(info.serial_number.as_deref(), Some("ABC123"));
        assert_eq!(info.manufacturer.as_deref(), Some("QinHeng Electronics"));
        assert_eq!(info.product.as_deref(), Some("USB Serial"));

        // the device dir itself works too
        let info = usb_info_from_sysfs_device(&device).unwrap();
        assert_eq!((info.vid, info.pid), (0x1A86, 0x7523));

        // no USB ancestor -> None
        let plain = root.join("devices/platform/serial8250");
        fs::create_dir_all(&plain).unwrap();
        assert!(usb_info_from_sysfs_device(&plain).is_none());

        fs::remove_dir_all(&root).unwrap();
    }
}
