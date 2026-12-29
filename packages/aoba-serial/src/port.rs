//! The `serialport`-4-shaped [`SerialPort`] trait.
//!
//! Every method is implemented over the `serial2` backend by [`TTYPort`]
//! and [`COMPort`] — none of them is an `Unsupported` stub. Errors are
//! [`std::io::Error`].
//!
//! [`TTYPort`]: crate::TTYPort
//! [`COMPort`]: crate::COMPort

use std::io;
use std::time::Duration;

use crate::types::{ClearBuffer, DataBits, FlowControl, Parity, StopBits};

/// A serial port device, with the `serialport` 4 method names.
///
/// Implementors are [`TTYPort`] (Unix) and [`COMPort`] (Windows). The trait
/// requires `Send` so `Box<dyn SerialPort + Send>` (the type both consumers
/// hold) can be built from it.
///
/// [`TTYPort`]: crate::TTYPort
/// [`COMPort`]: crate::COMPort
pub trait SerialPort: Send + io::Read + io::Write {
    /// Returns the name of this port if it exists.
    ///
    /// This is the device path the port was opened with; ports created with
    /// [`TTYPort::pair`] have no name.
    ///
    /// [`TTYPort::pair`]: crate::TTYPort::pair
    fn name(&self) -> Option<String>;

    /// Returns the current baud rate.
    ///
    /// This may return a value different from the last specified baud rate
    /// depending on the platform, as some will return the actual device baud
    /// rate rather than the last specified baud rate.
    fn baud_rate(&self) -> io::Result<u32>;

    /// Returns the character size.
    fn data_bits(&self) -> io::Result<DataBits>;

    /// Returns the flow control mode.
    fn flow_control(&self) -> io::Result<FlowControl>;

    /// Returns the parity-checking mode.
    fn parity(&self) -> io::Result<Parity>;

    /// Returns the number of stop bits.
    fn stop_bits(&self) -> io::Result<StopBits>;

    /// Returns the current timeout.
    ///
    /// This crate keeps the read and write timeouts equal (see
    /// [`SerialPort::set_timeout`]); the read timeout is reported here.
    fn timeout(&self) -> Duration;

    /// Sets the baud rate.
    ///
    /// ## Errors
    ///
    /// If the implementation does not support the requested baud rate, this
    /// function may return an `InvalidInput` error. Even if the baud rate is
    /// accepted by `set_baud_rate()`, it may not be supported by the
    /// underlying hardware.
    fn set_baud_rate(&mut self, baud_rate: u32) -> io::Result<()>;

    /// Sets the character size.
    fn set_data_bits(&mut self, data_bits: DataBits) -> io::Result<()>;

    /// Sets the flow control mode.
    fn set_flow_control(&mut self, flow_control: FlowControl) -> io::Result<()>;

    /// Sets the parity-checking mode.
    fn set_parity(&mut self, parity: Parity) -> io::Result<()>;

    /// Sets the number of stop bits.
    fn set_stop_bits(&mut self, stop_bits: StopBits) -> io::Result<()>;

    /// Sets the timeout for future I/O operations.
    ///
    /// Both the read and the write timeout are set to this value, so
    /// save/restore via [`SerialPort::timeout`] round-trips exactly. A read
    /// that times out returns [`std::io::ErrorKind::TimedOut`].
    fn set_timeout(&mut self, timeout: Duration) -> io::Result<()>;

    /// Sets the state of the RTS (Request To Send) control signal.
    ///
    /// Setting a value of `true` asserts the RTS control signal. `false`
    /// clears the signal.
    fn write_request_to_send(&mut self, level: bool) -> io::Result<()>;

    /// Writes to the Data Terminal Ready pin.
    ///
    /// Setting a value of `true` asserts the DTR control signal. `false`
    /// clears the signal.
    fn write_data_terminal_ready(&mut self, level: bool) -> io::Result<()>;

    /// Reads the state of the CTS (Clear To Send) control signal.
    fn read_clear_to_send(&mut self) -> io::Result<bool>;

    /// Reads the state of the Data Set Ready control signal.
    fn read_data_set_ready(&mut self) -> io::Result<bool>;

    /// Reads the state of the Ring Indicator control signal.
    fn read_ring_indicator(&mut self) -> io::Result<bool>;

    /// Reads the state of the Carrier Detect control signal.
    fn read_carrier_detect(&mut self) -> io::Result<bool>;

    /// Gets the number of bytes available to be read from the input buffer.
    fn bytes_to_read(&self) -> io::Result<u32>;

    /// Get the number of bytes written to the output buffer, awaiting
    /// transmission.
    fn bytes_to_write(&self) -> io::Result<u32>;

    /// Discards all bytes from the serial driver's input buffer and/or
    /// output buffer.
    fn clear(&self, buffer_to_clear: ClearBuffer) -> io::Result<()>;

    /// Attempts to clone the `SerialPort`. This allows you to write and read
    /// simultaneously from the same serial connection.
    ///
    /// Please note that if you want a real asynchronous serial port you
    /// should look at the `async` feature of this crate.
    ///
    /// Also, you must be very careful when changing the settings of a cloned
    /// `SerialPort`: since the settings are cached on a per object basis,
    /// trying to modify them from two different objects can cause some nasty
    /// behavior.
    ///
    /// # Errors
    ///
    /// This function returns an error if the serial port couldn't be cloned.
    fn try_clone(&self) -> io::Result<Box<dyn SerialPort>>;

    /// Start transmitting a break.
    fn set_break(&self) -> io::Result<()>;

    /// Stop transmitting a break.
    fn clear_break(&self) -> io::Result<()>;
}
