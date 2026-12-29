//! Unix backend: [`TTYPort`], the `serialport`-4-shaped wrapper over
//! `serial2::SerialPort` with `pair()` and exclusivity support.

use std::io;
use std::os::unix::io::AsRawFd;
use std::os::unix::io::RawFd;
use std::time::Duration;

use crate::builder::SerialPortBuilder;
use crate::native;
use crate::types::{ClearBuffer, DataBits, FlowControl, Parity, StopBits};
use crate::SerialPort;

/// A TTY-based serial port on Unix (Linux, OpenHarmony, macOS, ...).
///
/// Opened via [`SerialPortBuilder::open_native`] or [`TTYPort::open`];
/// pairs of virtual ports come from [`TTYPort::pair`].
#[derive(Debug)]
pub struct TTYPort {
    inner: serial2::SerialPort,
    port_name: Option<String>,
    exclusive: bool,
}

impl TTYPort {
    /// Opens a TTY device as a serial port.
    ///
    /// `path` should be the path to a TTY device, e.g. `/dev/ttyS0`.
    ///
    /// Exclusivity is only taken when the builder asks for it (see
    /// [`SerialPortBuilder::exclusive`]); unlike `serialport` 4 this crate
    /// defaults to non-exclusive and takes no `flock` in that case.
    ///
    /// ## Errors
    ///
    /// * An OS error if the device could not be opened — this could
    ///   indicate that the device is already in use.
    /// * An error if the port settings could not be applied.
    pub fn open(builder: &SerialPortBuilder) -> io::Result<Self> {
        let inner = serial2::SerialPort::open(builder.path.as_str(), |settings| {
            let mut settings = settings;
            crate::types::apply_settings(&mut settings, builder)?;
            Ok(settings)
        })?;
        let mut port = Self {
            inner,
            port_name: Some(builder.path.clone()),
            exclusive: false,
        };
        native::set_timeout(&mut port.inner, builder.timeout)?;
        if builder.exclusive {
            port.set_exclusive(true)?;
        }
        Ok(port)
    }

    /// Create a pair of pseudo serial terminals, for in-process loopback
    /// testing (same role as `serialport` 4's `TTYPort::pair`).
    ///
    /// Both ends are set to raw mode by the backend. Neither end has a
    /// port name ([`SerialPort::name`] returns `None`), and exclusivity is
    /// irrelevant for PTYs.
    ///
    /// ## Errors
    ///
    /// Returns an OS error if the pseudo-terminal pair could not be
    /// allocated or opened.
    pub fn pair() -> io::Result<(Self, Self)> {
        let (a, b) = serial2::SerialPort::pair()?;
        Ok((
            Self {
                inner: a,
                port_name: None,
                exclusive: false,
            },
            Self {
                inner: b,
                port_name: None,
                exclusive: false,
            },
        ))
    }

    /// Sets the exclusivity mode of the port.
    ///
    /// When `exclusive` is `true`, `TIOCEXCL` is applied and an exclusive
    /// (`LOCK_EX | LOCK_NB`) `flock` is taken on the file descriptor; both
    /// fail with the OS error if the port is already held exclusively by
    /// another process. When `false`, `TIOCNXCL` is applied and the `flock`
    /// is released.
    ///
    /// ## Errors
    ///
    /// Returns an OS error if either the ioctl or the `flock` fails.
    pub fn set_exclusive(&mut self, exclusive: bool) -> io::Result<()> {
        let fd = self.inner.as_raw_fd();
        // Apple's libc types TIOCEXCL/TIOCNXCL as c_int while ioctl takes
        // c_ulong; Linux's libc (GNU, musl, OpenHarmony) types them as the
        // platform Ioctl alias matching its own ioctl signature.
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        let rc = unsafe {
            libc::ioctl(
                fd,
                if exclusive {
                    libc::TIOCEXCL as libc::c_ulong
                } else {
                    libc::TIOCNXCL as libc::c_ulong
                },
            )
        };
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        let rc = unsafe {
            libc::ioctl(
                fd,
                if exclusive {
                    libc::TIOCEXCL
                } else {
                    libc::TIOCNXCL
                },
            )
        };
        if rc == -1 {
            return Err(io::Error::last_os_error());
        }
        let rc = unsafe {
            libc::flock(
                fd,
                if exclusive {
                    libc::LOCK_EX | libc::LOCK_NB
                } else {
                    libc::LOCK_UN
                },
            )
        };
        if rc == -1 {
            return Err(io::Error::last_os_error());
        }
        self.exclusive = exclusive;
        Ok(())
    }

    /// Whether the port currently holds an exclusive lock.
    #[must_use]
    pub fn exclusive(&self) -> bool {
        self.exclusive
    }
}

impl AsRawFd for TTYPort {
    fn as_raw_fd(&self) -> RawFd {
        self.inner.as_raw_fd()
    }
}

impl SerialPort for TTYPort {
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
        native::bytes_to_read(&self.inner)
    }

    fn bytes_to_write(&self) -> io::Result<u32> {
        native::bytes_to_write(&self.inner)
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

impl io::Read for TTYPort {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf)
    }
}

impl io::Write for TTYPort {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}
