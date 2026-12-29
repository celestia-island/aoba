//! Windows backend: [`COMPort`], opened directly with `CreateFileW`
//! (`share_mode = 0` + `FILE_FLAG_OVERLAPPED`, as `serial2` requires) and
//! handed to `serial2::SerialPort::from_raw_handle`.

use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, RawHandle},
    time::Duration,
};

use windows_sys::Win32::{
    Devices::Communication::{ClearCommError, COMSTAT},
    Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE},
    Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_OVERLAPPED, OPEN_EXISTING,
    },
};

use crate::{
    builder::SerialPortBuilder,
    native,
    types::{ClearBuffer, DataBits, FlowControl, Parity, StopBits},
    SerialPort,
};

/// A COM-port serial port on Windows.
///
/// The handle is opened with `share_mode = 0` (the `serialport` 4
/// behavior), so Windows-level exclusivity is decided at `open` time and
/// cannot be changed afterwards; [`COMPort::set_exclusive`] only records
/// the flag.
#[derive(Debug)]
pub struct COMPort {
    inner: serial2::SerialPort,
    port_name: Option<String>,
    exclusive: bool,
}

/// Open a serial port through `CreateFileW` with `share_mode = 0` and
/// `FILE_FLAG_OVERLAPPED`, hand the handle to the `serial2` backend, and
/// apply the builder settings. Shared by the synchronous [`COMPort`] and the
/// async [`SerialStream`] (which additionally needs the overlapped handle
/// for `NamedPipeClient::from_raw_handle`).
///
/// [`COMPort`]: crate::COMPort
/// [`SerialStream`]: crate::async_serial::SerialStream
pub(crate) fn open_serial2_with_share_none(
    builder: &SerialPortBuilder,
) -> io::Result<serial2::SerialPort> {
    let path = if builder.path.starts_with('\\') {
        builder.path.clone()
    } else {
        format!(r"\\.\{}", builder.path)
    };
    let mut wide: Vec<u16> = Vec::with_capacity(path.len() + 1);
    wide.extend(path.encode_utf16());
    wide.push(0);

    // SAFETY: `wide` is a NUL-terminated UTF-16 string and no template
    // handle is passed. `share_mode = 0` makes the open exclusive;
    // `FILE_FLAG_OVERLAPPED` is required by `serial2`'s raw-handle
    // constructor and by `NamedPipeClient::from_raw_handle`.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OVERLAPPED,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }

    // SAFETY: `handle` is a valid FILE_FLAG_OVERLAPPED handle owned by
    // us; `from_raw_handle` takes ownership (closing it on drop).
    let mut port = unsafe { serial2::SerialPort::from_raw_handle(handle as RawHandle) };

    native::apply_builder_settings(&mut port, builder)?;
    Ok(port)
}

impl COMPort {
    /// Opens a COM port device as a serial port.
    ///
    /// `path` is a DOS device name such as `COM3` (the `\\.\` prefix is
    /// added unless the caller already provided one).
    ///
    /// ## Errors
    ///
    /// * An OS error if the device could not be opened — this could
    ///   indicate that the device is already in use.
    /// * An error if the port settings could not be applied.
    pub fn open(builder: &SerialPortBuilder) -> io::Result<Self> {
        let inner = open_serial2_with_share_none(builder)?;
        Ok(Self {
            inner,
            port_name: Some(builder.path.clone()),
            exclusive: builder.exclusive,
        })
    }

    /// Records the exclusivity mode of the port.
    ///
    /// On Windows exclusivity is decided by the `CreateFileW` share mode,
    /// which this crate always sets to 0 (like `serialport` 4); the flag is
    /// therefore only recorded so the Unix-shaped API stays symmetric.
    ///
    /// ## Errors
    ///
    /// Never returns an error.
    pub fn set_exclusive(&mut self, exclusive: bool) -> io::Result<()> {
        self.exclusive = exclusive;
        Ok(())
    }

    /// Whether the port was opened with, or later recorded, the exclusive
    /// flag.
    #[must_use]
    pub fn exclusive(&self) -> bool {
        self.exclusive
    }

    /// Bytes pending in the driver buffers, read via `ClearCommError`.
    fn buffer_counts(&self) -> io::Result<(u32, u32)> {
        let mut errors: u32 = 0;
        let mut stat = COMSTAT {
            _bitfield: 0,
            cbInQue: 0,
            cbOutQue: 0,
        };
        // SAFETY: the handle is valid and both outputs are plain PODs.
        if unsafe { ClearCommError(self.inner.as_raw_handle(), &mut errors, &mut stat) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((stat.cbInQue, stat.cbOutQue))
    }
}

impl SerialPort for COMPort {
    fn name(&self) -> Option<String> {
        native::name(&self.port_name)
    }

    fn baud_rate(&self) -> io::Result<u32> {
        native::baud_rate(&self.inner)
    }

    fn data_bits(&self) -> io::Result<DataBits> {
        native::data_bits(&self.inner)
    }

    fn flow_control(&self) -> io::Result<FlowControl> {
        native::flow_control(&self.inner)
    }

    fn parity(&self) -> io::Result<Parity> {
        native::parity(&self.inner)
    }

    fn stop_bits(&self) -> io::Result<StopBits> {
        native::stop_bits(&self.inner)
    }

    fn timeout(&self) -> Duration {
        native::timeout(&self.inner)
    }

    fn set_baud_rate(&mut self, baud_rate: u32) -> io::Result<()> {
        native::set_baud_rate(&mut self.inner, baud_rate)
    }

    fn set_data_bits(&mut self, data_bits: DataBits) -> io::Result<()> {
        native::set_data_bits(&mut self.inner, data_bits)
    }

    fn set_flow_control(&mut self, flow_control: FlowControl) -> io::Result<()> {
        native::set_flow_control(&mut self.inner, flow_control)
    }

    fn set_parity(&mut self, parity: Parity) -> io::Result<()> {
        native::set_parity(&mut self.inner, parity)
    }

    fn set_stop_bits(&mut self, stop_bits: StopBits) -> io::Result<()> {
        native::set_stop_bits(&mut self.inner, stop_bits)
    }

    fn set_timeout(&mut self, timeout: Duration) -> io::Result<()> {
        native::set_timeout(&mut self.inner, timeout)
    }

    fn write_request_to_send(&mut self, level: bool) -> io::Result<()> {
        native::write_request_to_send(&self.inner, level)
    }

    fn write_data_terminal_ready(&mut self, level: bool) -> io::Result<()> {
        native::write_data_terminal_ready(&self.inner, level)
    }

    fn read_clear_to_send(&mut self) -> io::Result<bool> {
        native::read_clear_to_send(&self.inner)
    }

    fn read_data_set_ready(&mut self) -> io::Result<bool> {
        native::read_data_set_ready(&self.inner)
    }

    fn read_ring_indicator(&mut self) -> io::Result<bool> {
        native::read_ring_indicator(&self.inner)
    }

    fn read_carrier_detect(&mut self) -> io::Result<bool> {
        native::read_carrier_detect(&self.inner)
    }

    fn bytes_to_read(&self) -> io::Result<u32> {
        Ok(self.buffer_counts()?.0)
    }

    fn bytes_to_write(&self) -> io::Result<u32> {
        Ok(self.buffer_counts()?.1)
    }

    fn clear(&self, buffer_to_clear: ClearBuffer) -> io::Result<()> {
        native::clear(&self.inner, buffer_to_clear)
    }

    fn try_clone(&self) -> io::Result<Box<dyn SerialPort>> {
        Ok(Box::new(Self {
            inner: self.inner.try_clone()?,
            port_name: self.port_name.clone(),
            exclusive: self.exclusive,
        }))
    }

    fn set_break(&self) -> io::Result<()> {
        native::set_break(&self.inner)
    }

    fn clear_break(&self) -> io::Result<()> {
        native::clear_break(&self.inner)
    }
}

impl io::Read for COMPort {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf)
    }
}

impl io::Write for COMPort {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl std::os::windows::io::AsRawHandle for COMPort {
    fn as_raw_handle(&self) -> RawHandle {
        self.inner.as_raw_handle()
    }
}

impl std::os::windows::io::IntoRawHandle for COMPort {
    fn into_raw_handle(self) -> RawHandle {
        self.inner.into_raw_handle()
    }
}

/// Wrap a raw handle as a `COMPort`.
///
/// # Safety
///
/// `handle` must be an open serial-port handle opened with
/// `FILE_FLAG_OVERLAPPED` that the caller owns — the port takes ownership
/// and closes it on drop. The exclusivity state is unknown and resets to
/// non-exclusive; call [`COMPort::set_exclusive`] to set it.
impl std::os::windows::io::FromRawHandle for COMPort {
    unsafe fn from_raw_handle(handle: RawHandle) -> Self {
        let mut port = Self {
            inner: unsafe { serial2::SerialPort::from_raw_handle(handle) },
            port_name: None,
            exclusive: false,
        };
        // serialport 4 gives a port built from a raw handle a 100 ms
        // timeout; the backend's own default would be 3 s. Best-effort:
        // this constructor cannot fail.
        let _ = crate::native::set_timeout(&mut port.inner, std::time::Duration::from_millis(100));
        port
    }
}
