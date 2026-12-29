//! Shared thin wrappers over the `serial2` backend.
//!
//! Both platform types ([`TTYPort`] and [`COMPort`]) delegate their trait
//! impls to these functions so the `serialport`-to-`serial2` mapping exists
//! exactly once.
//!
//! [`TTYPort`]: crate::TTYPort
//! [`COMPort`]: crate::COMPort

use std::{io, time::Duration};

use crate::types::{self, ClearBuffer, DataBits, FlowControl, Parity, StopBits};

pub(crate) fn name(port_name: &Option<String>) -> Option<String> {
    port_name.clone()
}

pub(crate) fn baud_rate(port: &serial2::SerialPort) -> io::Result<u32> {
    port.get_configuration()?.get_baud_rate()
}

pub(crate) fn data_bits(port: &serial2::SerialPort) -> io::Result<DataBits> {
    Ok(types::data_bits_from(
        port.get_configuration()?.get_char_size()?,
    ))
}

pub(crate) fn flow_control(port: &serial2::SerialPort) -> io::Result<FlowControl> {
    Ok(types::flow_control_from(
        port.get_configuration()?.get_flow_control()?,
    ))
}

pub(crate) fn parity(port: &serial2::SerialPort) -> io::Result<Parity> {
    Ok(types::parity_from(port.get_configuration()?.get_parity()?))
}

pub(crate) fn stop_bits(port: &serial2::SerialPort) -> io::Result<StopBits> {
    Ok(types::stop_bits_from(
        port.get_configuration()?.get_stop_bits()?,
    ))
}

pub(crate) fn timeout(port: &serial2::SerialPort) -> Duration {
    // The read and write timeouts are kept equal by `set_timeout`; the
    // backend reports the stored values without touching the hardware, so
    // the error path is theoretical. `Duration::ZERO` (poll-style immediate
    // timeout) is the honest fallback.
    port.get_read_timeout().unwrap_or_default()
}

pub(crate) fn set_baud_rate(port: &mut serial2::SerialPort, baud_rate: u32) -> io::Result<()> {
    let mut settings = port.get_configuration()?;
    settings.set_baud_rate(baud_rate)?;
    port.set_configuration(&settings)
}

pub(crate) fn set_data_bits(port: &mut serial2::SerialPort, data_bits: DataBits) -> io::Result<()> {
    let mut settings = port.get_configuration()?;
    settings.set_char_size(types::char_size(data_bits));
    port.set_configuration(&settings)
}

pub(crate) fn set_flow_control(
    port: &mut serial2::SerialPort,
    flow_control: FlowControl,
) -> io::Result<()> {
    let mut settings = port.get_configuration()?;
    settings.set_flow_control(types::flow_control(flow_control));
    port.set_configuration(&settings)
}

pub(crate) fn set_parity(port: &mut serial2::SerialPort, parity: Parity) -> io::Result<()> {
    let mut settings = port.get_configuration()?;
    settings.set_parity(types::parity(parity));
    port.set_configuration(&settings)
}

pub(crate) fn set_stop_bits(port: &mut serial2::SerialPort, stop_bits: StopBits) -> io::Result<()> {
    let mut settings = port.get_configuration()?;
    settings.set_stop_bits(types::stop_bits(stop_bits));
    port.set_configuration(&settings)
}

/// Sets both timeouts. The backend stores whole milliseconds on Unix
/// (sub-millisecond values truncate) and clamps its Windows read timeout to
/// at least 1 ms — `serialport` 4 reports a zero timeout as
/// `Duration::ZERO`, this crate reports the clamped value.
pub(crate) fn set_timeout(port: &mut serial2::SerialPort, timeout: Duration) -> io::Result<()> {
    port.set_read_timeout(timeout)?;
    port.set_write_timeout(timeout)
}

pub(crate) fn write_request_to_send(port: &serial2::SerialPort, level: bool) -> io::Result<()> {
    port.set_rts(level)
}

pub(crate) fn write_data_terminal_ready(port: &serial2::SerialPort, level: bool) -> io::Result<()> {
    port.set_dtr(level)
}

pub(crate) fn read_clear_to_send(port: &serial2::SerialPort) -> io::Result<bool> {
    port.read_cts()
}

pub(crate) fn read_data_set_ready(port: &serial2::SerialPort) -> io::Result<bool> {
    port.read_dsr()
}

pub(crate) fn read_ring_indicator(port: &serial2::SerialPort) -> io::Result<bool> {
    port.read_ri()
}

pub(crate) fn read_carrier_detect(port: &serial2::SerialPort) -> io::Result<bool> {
    port.read_cd()
}

pub(crate) fn clear(port: &serial2::SerialPort, buffer_to_clear: ClearBuffer) -> io::Result<()> {
    match buffer_to_clear {
        ClearBuffer::Input => port.discard_input_buffer(),
        ClearBuffer::Output => port.discard_output_buffer(),
        ClearBuffer::All => port.discard_buffers(),
    }
}

pub(crate) fn set_break(port: &serial2::SerialPort) -> io::Result<()> {
    port.set_break(true)
}

pub(crate) fn clear_break(port: &serial2::SerialPort) -> io::Result<()> {
    port.set_break(false)
}

/// Bytes available in the input buffer: `FIONREAD` on Unix.
///
/// `serial2` does not expose this; the file descriptor does.
#[cfg(unix)]
pub(crate) fn bytes_to_read(port: &serial2::SerialPort) -> io::Result<u32> {
    let fd = std::os::unix::io::AsRawFd::as_raw_fd(port);
    let mut count: libc::c_int = 0;
    // SAFETY: FIONREAD writes a c_int through the given pointer.
    // Apple's libc types the constant c_int-ish and ioctl c_ulong; Linux's
    // libc (GNU, musl, OpenHarmony) types both consistently.
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    let rc = unsafe { libc::ioctl(fd, libc::FIONREAD as libc::c_ulong, &mut count) };
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    let rc = unsafe { libc::ioctl(fd, libc::FIONREAD, &mut count) };
    if rc == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(count.max(0) as u32)
}

/// Bytes pending in the output buffer: `TIOCOUTQ` on Unix.
#[cfg(unix)]
pub(crate) fn bytes_to_write(port: &serial2::SerialPort) -> io::Result<u32> {
    let fd = std::os::unix::io::AsRawFd::as_raw_fd(port);
    let mut count: libc::c_int = 0;
    // SAFETY: TIOCOUTQ writes a c_int through the given pointer.
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    let rc = unsafe { libc::ioctl(fd, libc::TIOCOUTQ as libc::c_ulong, &mut count) };
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    let rc = unsafe { libc::ioctl(fd, libc::TIOCOUTQ, &mut count) };
    if rc == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(count.max(0) as u32)
}

/// Apply builder settings + timeouts to an already-open backend port
/// (used by the Windows open path, which builds the handle itself).
#[cfg(windows)]
pub(crate) fn apply_builder_settings(
    port: &mut serial2::SerialPort,
    builder: &crate::SerialPortBuilder,
) -> io::Result<()> {
    let mut settings = port.get_configuration()?;
    types::apply_settings(&mut settings, builder)?;
    port.set_configuration(&settings)?;
    set_timeout(port, builder.timeout)
}
