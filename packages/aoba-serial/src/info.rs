//! Port-enumeration types with the exact `serialport` 4 field names.
//!
//! aoba's Windows code parses the `Debug` representation of
//! [`SerialPortType`] (see `tty_windows.rs`), so [`UsbPortInfo`]
//! reproduces `serialport` 4's custom `Debug` output byte for byte:
//! `vid`/`pid` print as `0x`-prefixed lower-case hex, the other fields
//! print as their field names.

use std::fmt;

/// The physical type of a `SerialPort`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SerialPortType {
    /// The serial port is connected via USB.
    UsbPort(UsbPortInfo),
    /// The serial port is connected via PCI (permanent port).
    PciPort,
    /// The serial port is connected via Bluetooth.
    BluetoothPort,
    /// It can't be determined how the serial port is connected.
    Unknown,
}

/// Contains all possible USB information about a `SerialPort`.
///
/// Field names are identical to `serialport` 4 (without its
/// `usbportinfo-location`/`usbportinfo-interface` feature fields, which
/// neither consumer uses).
#[derive(Clone, PartialEq, Eq)]
pub struct UsbPortInfo {
    /// Vendor ID.
    pub vid: u16,
    /// Product ID.
    pub pid: u16,
    /// Serial number (arbitrary string).
    pub serial_number: Option<String>,
    /// Manufacturer (arbitrary string).
    pub manufacturer: Option<String>,
    /// Product name (arbitrary string).
    pub product: Option<String>,
}

/// Formats `vid`/`pid` as `0x0412`, matching `serialport` 4's `Debug` output.
struct HexU16(u16);

impl fmt::Debug for HexU16 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "0x{:04x}", self.0)
    }
}

impl fmt::Debug for UsbPortInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut d = f.debug_struct("UsbPortInfo");
        d.field("vid", &HexU16(self.vid))
            .field("pid", &HexU16(self.pid))
            .field("serial_number", &self.serial_number)
            .field("manufacturer", &self.manufacturer)
            .field("product", &self.product);
        d.finish()
    }
}

/// A device-independent implementation of serial port information.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SerialPortInfo {
    /// The short name of the serial port.
    pub port_name: String,
    /// The hardware device type that exposes this port.
    pub port_type: SerialPortType,
}

#[cfg(test)]
mod tests {
    use super::*;

    // aoba's tty_windows.rs parses this exact Debug shape ("vid: 0x.." via
    // `parse_hex_after` and the "serial_number"/"manufacturer"/"product" key
    // names); keep it byte-compatible with serialport 4.
    #[test]
    fn usb_port_info_debug_matches_serialport_shape() {
        let info = UsbPortInfo {
            vid: 0x1a86,
            pid: 0x7523,
            serial_number: Some("ABC123".to_string()),
            manufacturer: Some("ACME".to_string()),
            product: Some("USB-Serial".to_string()),
        };
        let dbg = format!("{:?}", SerialPortType::UsbPort(info));
        assert_eq!(
            dbg,
            "UsbPort(UsbPortInfo { vid: 0x1a86, pid: 0x7523, serial_number: Some(\"ABC123\"), manufacturer: Some(\"ACME\"), product: Some(\"USB-Serial\") })"
        );
        let none = UsbPortInfo {
            vid: 0x0403,
            pid: 0x6001,
            serial_number: None,
            manufacturer: None,
            product: None,
        };
        let dbg = format!("{none:?}");
        assert_eq!(
            dbg,
            "UsbPortInfo { vid: 0x0403, pid: 0x6001, serial_number: None, manufacturer: None, product: None }"
        );
    }
}
