//! Unix backend: [`TTYPort`], the `serialport`-4-shaped wrapper over
//! `serial2::SerialPort` with `pair()` and exclusivity support.

use std::{
    io,
    os::unix::io::{AsRawFd, RawFd},
    time::Duration,
};

use crate::{
    builder::SerialPortBuilder,
    native,
    types::{ClearBuffer, DataBits, FlowControl, Parity, StopBits},
    SerialPort,
};

/// A TTY-based serial port on Unix (Linux, OpenHarmony, macOS, ...).
///
/// Opened via [`SerialPortBuilder::open_native`] or [`TTYPort::open`];
/// pairs of virtual ports come from [`TTYPort::pair`].
#[derive(Debug)]
pub struct TTYPort {
    inner: serial2::SerialPort,
    port_name: Option<String>,
    exclusive: bool,
    /// Whether this handle is the one that acquired the exclusive flag:
    /// only that handle clears `TIOCEXCL` on drop. A `try_clone` duplicate
    /// reports the same exclusivity but never clears the flag under the
    /// surviving original.
    exclusive_owner: bool,
}

impl TTYPort {
    /// Opens a TTY device as a serial port.
    ///
    /// `path` should be the path to a TTY device, e.g. `/dev/ttyS0`.
    ///
    /// Exclusivity follows the builder ([`SerialPortBuilder::exclusive`],
    /// default `true`): an exclusive open takes `TIOCEXCL` plus an exclusive
    /// `flock`, a non-exclusive open a shared `flock` — as in `serialport` 4.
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
            exclusive_owner: false,
        };
        native::set_timeout(&mut port.inner, builder.timeout)?;
        port.set_exclusive(builder.exclusive)?;
        Ok(port)
    }

    /// Open the port exactly as [`TTYPort::open`] does — settings, timeout
    /// and the builder's exclusivity (default `true`: `TIOCEXCL` plus an
    /// exclusive `flock`) — but hand the backend port to the async stream.
    ///
    /// The caller takes over the drop duty: when the returned flag is
    /// `true`, the stream must clear `TIOCEXCL` before the descriptor is
    /// closed (Linux keeps the flag across `close(2)`), the way [`Drop`]
    /// does here. tokio-serial's path reached the same exclusivity through
    /// `serialport`'s `TTYPort::open`.
    #[cfg(feature = "async")]
    pub(crate) fn open_for_async(
        builder: &SerialPortBuilder,
    ) -> io::Result<(serial2::SerialPort, bool)> {
        let port = Self::open(builder)?;
        let exclusive = port.exclusive_owner;
        // Move the backend port (and the name, only to drop it) out without
        // running this type's `drop`: the stream owns the flag from here.
        let slot = std::mem::ManuallyDrop::new(port);
        // SAFETY: `slot` is never dropped, so each field is read exactly once.
        let (inner, port_name) =
            unsafe { (std::ptr::read(&slot.inner), std::ptr::read(&slot.port_name)) };
        drop(port_name);
        Ok((inner, exclusive))
    }

    /// Create a pair of pseudo serial terminals, for in-process loopback
    /// testing (same role and shape as `serialport` 4's `TTYPort::pair`).
    ///
    /// Like `serialport` 4, both ends come up with a 100 ms timeout, the
    /// slave end reports the master's `ptsname` path as its port name (the
    /// master end has none), and the slave end opens with the default
    /// exclusivity (true). The master end stays non-exclusive: on Linux
    /// every pty master hangs off the single shared `/dev/ptmx` inode, so
    /// an exclusive `flock` there would collide with every other pty in
    /// the process (and in parallel test runs).
    ///
    /// ## Errors
    ///
    /// Returns an OS error if the pseudo-terminal pair could not be
    /// allocated or opened.
    pub fn pair() -> io::Result<(Self, Self)> {
        let (a, b) = serial2::SerialPort::pair()?;
        let mut master = Self {
            inner: a,
            port_name: None,
            exclusive: false,
            exclusive_owner: false,
        };
        let slave_path = ptsname_path(master.inner.as_raw_fd());
        let mut slave = Self {
            inner: b,
            port_name: slave_path,
            exclusive: false,
            exclusive_owner: false,
        };
        const PAIR_TIMEOUT: Duration = Duration::from_millis(100);
        native::set_timeout(&mut master.inner, PAIR_TIMEOUT)?;
        native::set_timeout(&mut slave.inner, PAIR_TIMEOUT)?;
        slave.set_exclusive(true)?;
        Ok((master, slave))
    }

    /// Sets the exclusivity mode of the port.
    ///
    /// When `exclusive` is `true`, an exclusive (`LOCK_EX | LOCK_NB`)
    /// `flock` is taken first and `TIOCEXCL` is applied second (a failed
    /// `TIOCEXCL` rolls the flock back). When `false`, `TIOCNXCL` is applied
    /// and the flock **downgrades to shared** (`LOCK_SH | LOCK_NB`), like
    /// `serialport` 4 — a shared lock still lets a later exclusive open
    /// detect this holder and refuse it.
    ///
    /// ## Errors
    ///
    /// Returns an OS error if either the ioctl or the `flock` fails. A
    /// `flock` refusal against an existing holder surfaces as
    /// [`std::io::ErrorKind::WouldBlock`] (`serialport` 4 maps the same
    /// `EWOULDBLOCK` to its own `ErrorKind::NoDevice`; this crate keeps the
    /// OS kind).
    pub fn set_exclusive(&mut self, exclusive: bool) -> io::Result<()> {
        let fd = self.inner.as_raw_fd();
        if exclusive {
            // Take the flock first: it is the step that refuses a foreign
            // lock holder (exclusive or shared), and failing it must leave
            // the tty as it was. `TIOCEXCL` comes second and is rolled back
            // (the flock released) if the ioctl fails, so a partial failure
            // never leaves the device in exclusive mode with nobody holding
            // it.
            let rc = unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) };
            if rc == -1 {
                return Err(io::Error::last_os_error());
            }
            if let Err(err) = unsafe { tiocexcl(fd, true) } {
                unsafe { libc::flock(fd, libc::LOCK_UN) };
                return Err(err);
            }
        } else {
            // `serialport` 4 downgrades to a shared `flock` rather than
            // releasing it: a shared lock still lets a later exclusive open
            // detect this holder (it fails with
            // `ErrorKind::WouldBlock`/`EBUSY` instead of silently succeeding).
            // The ioctl runs first and its error is reported before touching
            // the flock (same order as `serialport`).
            unsafe { tiocexcl(fd, false) }?;
            let rc = unsafe { libc::flock(fd, libc::LOCK_SH | libc::LOCK_NB) };
            if rc == -1 {
                return Err(io::Error::last_os_error());
            }
        }
        self.exclusive = exclusive;
        self.exclusive_owner = exclusive;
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

impl std::os::unix::io::IntoRawFd for TTYPort {
    fn into_raw_fd(self) -> RawFd {
        // `serialport` 4 does the same: hand the descriptor out and skip
        // `Drop` (which would close it and clear TIOCEXCL).
        let fd = self.inner.as_raw_fd();
        std::mem::forget(self);
        fd
    }
}

/// Wrap a raw file descriptor as a `TTYPort`.
///
/// # Safety
///
/// `fd` must be an open tty file descriptor that the caller owns — the
/// port takes ownership and closes it on drop. The exclusivity state is
/// unknown and resets to non-exclusive; call [`TTYPort::set_exclusive`] to
/// set it.
impl std::os::unix::io::FromRawFd for TTYPort {
    unsafe fn from_raw_fd(fd: RawFd) -> Self {
        let mut port = Self {
            inner: unsafe { serial2::SerialPort::from_raw_fd(fd) },
            port_name: None,
            exclusive: false,
            exclusive_owner: false,
        };
        // serialport 4 gives a port built from a raw descriptor a 100 ms
        // timeout; the backend's own default would be 3 s. Best-effort:
        // this constructor cannot fail.
        let _ = native::set_timeout(&mut port.inner, Duration::from_millis(100));
        port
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
            exclusive_owner: false,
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

/// Apply or clear the tty's exclusive-use flag (`TIOCEXCL` / `TIOCNXCL`).
///
/// Apple's libc types the two constants as `c_int` while `ioctl` takes
/// `c_ulong`; Linux's libc (GNU, musl, OpenHarmony) types them as the
/// platform `Ioctl` alias that already matches its `ioctl` signature.
///
/// # Safety
///
/// `fd` must be an open file descriptor.
#[cfg(any(target_os = "macos", target_os = "ios"))]
unsafe fn tiocexcl(fd: std::os::unix::io::RawFd, exclusive: bool) -> io::Result<()> {
    let flag = if exclusive {
        libc::TIOCEXCL as libc::c_ulong
    } else {
        libc::TIOCNXCL as libc::c_ulong
    };
    if unsafe { libc::ioctl(fd, flag) } == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
unsafe fn tiocexcl(fd: std::os::unix::io::RawFd, exclusive: bool) -> io::Result<()> {
    let flag = if exclusive {
        libc::TIOCEXCL
    } else {
        libc::TIOCNXCL
    };
    if unsafe { libc::ioctl(fd, flag) } == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

impl Drop for TTYPort {
    fn drop(&mut self) {
        // Linux keeps the `TIOCEXCL` flag on the tty after the last
        // descriptor is closed (measured: a later open(2) fails with EBUSY),
        // so clear it best-effort before the descriptor goes; the flock is
        // released by close(2) itself.
        // Only the handle that acquired the flag clears it: a `try_clone`
        // duplicate shares the open file description, and clearing under the
        // surviving original would hand the port to the next opener.
        if self.exclusive_owner {
            let _ = unsafe { tiocexcl(self.inner.as_raw_fd(), false) };
        }
    }
}

/// Clear the tty's exclusive-use flag (`TIOCNXCL`), best-effort, for a
/// descriptor whose owner is about to close it (the async stream's drop).
///
/// # Safety
///
/// `fd` must be an open file descriptor.
#[cfg(all(unix, feature = "async"))]
pub(crate) unsafe fn clear_tiocexcl(fd: std::os::unix::io::RawFd) {
    let _ = tiocexcl(fd, false);
}

/// The slave path of a pty master descriptor: `ptsname_r` where libc has
/// it (Linux, OpenHarmony), otherwise the thread-unsafe `ptsname` behind a
/// process-wide lock — `pair()` is public and the test suite calls it from
/// many threads, so the static result buffer must not race.
#[cfg(unix)]
pub(crate) fn ptsname_path(fd: std::os::unix::io::RawFd) -> Option<String> {
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    {
        let mut buffer = vec![0u8; 128];
        let rc = unsafe { libc::ptsname_r(fd, buffer.as_mut_ptr().cast(), buffer.len()) };
        if rc < 0 {
            return None;
        }
        let len = buffer.iter().position(|&b| b == 0).unwrap_or(buffer.len());
        Some(String::from_utf8_lossy(&buffer[..len]).into_owned())
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        static PTSNAME_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = PTSNAME_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let ptr = unsafe { libc::ptsname(fd) };
        if ptr.is_null() {
            return None;
        }
        let path = unsafe { std::ffi::CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned();
        Some(path)
    }
}
