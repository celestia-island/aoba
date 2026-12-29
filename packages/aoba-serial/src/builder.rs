//! Builder for [`SerialPort`] objects, mirroring `serialport` 4.

use std::{io, time::Duration};

#[cfg(windows)]
use crate::com::COMPort;
#[cfg(unix)]
use crate::tty::TTYPort;
use crate::types::{DataBits, FlowControl, Parity, StopBits};

/// Construct a builder of [`crate::SerialPort`] objects.
///
/// `SerialPort` objects are built using the builder pattern through the
/// [`new`] function. The resultant [`SerialPortBuilder`] object can be
/// copied, reconfigured, and saved, making working with multiple serial
/// ports a little easier.
///
/// Defaults: 8 data bits, no parity, one stop bit, no flow control,
/// timeout `Duration::ZERO`, exclusivity on (see
/// [`SerialPortBuilder::exclusive`]; the same default as `serialport` 4).
///
/// To open a new serial port:
/// ```no_run
/// aoba_serial::new("/dev/ttyUSB0", 9600).open().expect("Failed to open port");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SerialPortBuilder {
    /// The port name, usually the device path.
    pub(crate) path: String,
    /// The baud rate in symbols-per-second.
    pub(crate) baud_rate: u32,
    /// Number of bits used to represent a character sent on the line.
    pub(crate) data_bits: DataBits,
    /// The type of signalling to use for controlling data transfer.
    pub(crate) flow_control: FlowControl,
    /// The type of parity to use for error checking.
    pub(crate) parity: Parity,
    /// Number of bits to use to signal the end of a character.
    pub(crate) stop_bits: StopBits,
    /// Amount of time to wait to receive data before timing out.
    pub(crate) timeout: Duration,
    /// Whether to enforce exclusive access to the port.
    pub(crate) exclusive: bool,
}

/// Construct a [`SerialPortBuilder`] for the given port name and baud rate.
#[must_use]
pub fn new(port_name: impl Into<String>, baud_rate: u32) -> SerialPortBuilder {
    SerialPortBuilder {
        path: port_name.into(),
        baud_rate,
        data_bits: DataBits::Eight,
        flow_control: FlowControl::None,
        parity: Parity::None,
        stop_bits: StopBits::One,
        timeout: Duration::from_millis(0),
        exclusive: true,
    }
}

impl SerialPortBuilder {
    /// Set the path to the serial port.
    #[must_use]
    pub fn path(mut self, path: impl Into<String>) -> Self {
        self.path = path.into();
        self
    }

    /// Set the baud rate in symbols-per-second.
    #[must_use]
    pub fn baud_rate(mut self, baud_rate: u32) -> Self {
        self.baud_rate = baud_rate;
        self
    }

    /// Set the number of bits used to represent a character.
    #[must_use]
    pub fn data_bits(mut self, data_bits: DataBits) -> Self {
        self.data_bits = data_bits;
        self
    }

    /// Set the type of signalling used to control data transfer.
    #[must_use]
    pub fn flow_control(mut self, flow_control: FlowControl) -> Self {
        self.flow_control = flow_control;
        self
    }

    /// Set the type of parity used for error checking.
    #[must_use]
    pub fn parity(mut self, parity: Parity) -> Self {
        self.parity = parity;
        self
    }

    /// Set the number of bits used to signal the end of a character.
    #[must_use]
    pub fn stop_bits(mut self, stop_bits: StopBits) -> Self {
        self.stop_bits = stop_bits;
        self
    }

    /// Set the timeout for subsequent reads and writes, applied at `open`.
    ///
    /// A read that times out returns [`std::io::ErrorKind::TimedOut`].
    #[must_use]
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Whether to enforce exclusive access to the port at `open` time.
    ///
    /// Defaults to **true** (like `serialport` 4). On Unix an exclusive
    /// open takes an exclusive `flock` and applies `TIOCEXCL` (the flock
    /// first, so a failed `TIOCEXCL` rolls it back); a non-exclusive open
    /// takes a shared `flock`, which is what lets a later exclusive open
    /// detect the holder (failing with [`std::io::ErrorKind::WouldBlock`]).
    /// See [`TTYPort::set_exclusive`]. On Windows exclusivity is decided by
    /// the `CreateFileW` share mode, which this crate always sets to 0
    /// (like `serialport`), so there the flag is only recorded.
    #[must_use]
    pub fn exclusive(mut self, exclusive: bool) -> Self {
        self.exclusive = exclusive;
        self
    }

    /// Open the port with the configured settings as a trait object.
    ///
    /// # Errors
    ///
    /// Returns any error from opening or configuring the device. On
    /// platforms with no backend (neither Unix nor Windows) this returns
    /// [`std::io::ErrorKind::Unsupported`].
    pub fn open(self) -> io::Result<Box<dyn crate::SerialPort>> {
        #[cfg(unix)]
        {
            Ok(Box::new(self.open_native()?))
        }
        #[cfg(windows)]
        {
            Ok(Box::new(COMPort::open(&self)?))
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = &self;
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "aoba-serial has no backend for this platform",
            ))
        }
    }

    /// Open the platform-specific native port type with the configured
    /// settings.
    ///
    /// On Unix this returns [`TTYPort`] (so the caller can apply
    /// [`TTYPort::set_exclusive`] afterwards); on Windows it returns
    /// `COMPort`.
    ///
    /// # Errors
    ///
    /// Returns any error from opening or configuring the device.
    #[cfg(unix)]
    pub fn open_native(self) -> io::Result<TTYPort> {
        TTYPort::open(&self)
    }

    /// Open the platform-specific native port type with the configured
    /// settings.
    ///
    /// # Errors
    ///
    /// Returns any error from opening or configuring the device.
    #[cfg(windows)]
    pub fn open_native(self) -> io::Result<COMPort> {
        COMPort::open(&self)
    }
}
