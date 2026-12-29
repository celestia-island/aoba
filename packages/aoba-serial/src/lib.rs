//! `serialport`-4-shaped serial port API backed by [`serial2`].
//!
//! This crate is the adapter layer that lets aoba (and evernight) drop the
//! `serialport` 4.x dependency chain. `serialport` 4.10.1 pins `nix 0.26`,
//! which does not compile for `aarch64-unknown-linux-ohos` (OpenHarmony),
//! and upstream declined the `nix` bump for MSRV reasons. The backend here,
//! [`serial2`] + [`serial2_tokio`], has no `nix` and compiles unmodified for
//! OpenHarmony.
//!
//! The public surface mirrors `serialport` 4 so consumers switch with a
//! mechanical `use`-path change:
//!
//! - [`new`] + [`SerialPortBuilder`] (`.timeout`/`.data_bits`/`.parity`/
//!   `.stop_bits`/`.flow_control`/`.open`, and `.open_native` on Unix),
//! - the [`SerialPort`] trait with the `serialport` 4 method names,
//! - [`DataBits`]/[`Parity`]/[`StopBits`]/[`FlowControl`]/[`ClearBuffer`],
//! - [`available_ports`] + [`SerialPortInfo`]/[`SerialPortType`]/[`UsbPortInfo`],
//! - [`TTYPort`] (Unix, incl. `pair` and `set_exclusive`) / [`COMPort`] (Windows),
//! - [`async_serial::SerialStream`] (feature `async`) for tokio I/O.
//!
//! Everything is a thin wrapper over the backend; errors are
//! [`std::io::Error`] and read timeouts surface as
//! [`std::io::ErrorKind::TimedOut`]. Every [`SerialPort`] trait method is
//! implemented over the backend — none is a stub returning `Unsupported`.
//!
//! # Deliberate differences from `serialport` 4
//!
//! - [`SerialPortBuilder::exclusive`] defaults to **false** (`serialport`
//!   defaults to true on Unix). Consumers that relied on the implicit
//!   exclusive default must call `.exclusive(true)` or `set_exclusive(true)`.
//! - With `exclusive == false` this crate takes **no** `flock` at all
//!   (`serialport` takes a shared flock; a shared flock would still block
//!   other processes' exclusive opens, which is not what "non-exclusive"
//!   should do given the flipped default).
//! - `SerialPortBuilder::dtr_on_open` is not provided; the backend cannot
//!   honor a DTR state at open time and no consumer uses it.
//! - Windows exclusive access is decided at `CreateFileW` time (`share_mode
//!   = 0`, like `serialport`); [`COMPort::set_exclusive`] only records the
//!   flag, and the builder's `exclusive` field exists on Windows too
//!   (`serialport` gates it to Unix).
//! - [`available_ports`] does not shell out and does not use `libudev`:
//!   Linux/OHOS scans `/dev/tty{USB,ACM,S}*` and enriches with sysfs USB
//!   metadata; macOS lists `/dev/tty.*`/`/dev/cu.*`; Windows uses SetupAPI
//!   plus the `HARDWARE\DEVICEMAP\SERIALCOMM` registry key.
//! - The async [`async_serial::SerialStream`] polls never return
//!   `ENOTSOCK` (unlike raw `serial2_tokio`): `poll_flush`/`poll_shutdown`
//!   mirror `tokio-serial`'s observable contract, see
//!   [`async_serial`] for the exact semantics.
//!
//! # Example
//!
//! ```no_run
//! let mut port = aoba_serial::new("/dev/ttyUSB0", 115200)
//!     .timeout(std::time::Duration::from_millis(500))
//!     .open()
//!     .expect("failed to open port");
//! use std::io::{Read, Write};
//! port.write_all(b"hello")?;
//! let mut buf = [0u8; 64];
//! let n = port.read(&mut buf)?;
//! # Ok::<(), std::io::Error>(())
//! ```

#![deny(missing_docs)]

#[cfg(feature = "async")]
pub mod async_serial;
mod builder;
mod enumerate;
#[cfg(windows)]
mod enumerate_windows;
mod info;
mod native;
mod port;
mod types;

#[cfg(windows)]
mod com;
#[cfg(unix)]
mod tty;

pub use builder::{new, SerialPortBuilder};
pub use enumerate::available_ports;
pub use info::{SerialPortInfo, SerialPortType, UsbPortInfo};
pub use port::SerialPort;
pub use types::{ClearBuffer, DataBits, FlowControl, Parity, StopBits};

#[cfg(windows)]
pub use com::COMPort;

#[cfg(unix)]
pub use tty::TTYPort;

#[cfg(all(test, unix))]
mod tests;
