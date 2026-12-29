//! `serialport`-4-shaped serial port API backed by [`serial2`].
//!
//! This crate is the adapter layer that lets aoba (and evernight) drop the
//! `serialport` 4.x dependency chain. `serialport` 4.10.1 pins `nix 0.26`,
//! which does not compile for `aarch64-unknown-linux-ohos` (OpenHarmony),
//! and upstream declined the `nix` bump for MSRV reasons. The backend here,
//! [`serial2`] (with the tokio stream built on it in this crate), has no
//! `nix` and compiles unmodified for OpenHarmony.
//!
//! The public surface mirrors `serialport` 4 so consumers switch with a
//! mechanical `use`-path change:
//!
//! - [`new`] + [`SerialPortBuilder`] (`.timeout`/`.data_bits`/`.parity`/
//!   `.stop_bits`/`.flow_control`/`.open`, and `.open_native` on Unix),
//! - the [`SerialPort`] trait with the `serialport` 4 method names,
//! - [`DataBits`]/[`Parity`]/[`StopBits`]/[`FlowControl`]/[`ClearBuffer`],
//! - [`available_ports`] + [`SerialPortInfo`]/[`SerialPortType`]/[`UsbPortInfo`],
//! - [`TTYPort`] (Unix, incl. `pair` and `set_exclusive`) / `COMPort` (Windows),
//! - [`async_serial::SerialStream`] (feature `async`) for tokio I/O.
//!
//! Everything is a thin wrapper over the backend; errors are
//! [`std::io::Error`] and read timeouts surface as
//! [`std::io::ErrorKind::TimedOut`]. Every [`SerialPort`] trait method is
//! implemented over the backend — none is a stub returning `Unsupported`.
//!
//! # Deliberate differences from `serialport` 4
//!
//! - Exclusivity matches `serialport` 4: the builder defaults to
//!   `exclusive = true`; an exclusive open takes `TIOCEXCL` plus an
//!   exclusive `flock`, a non-exclusive open takes a shared `flock`, and
//!   `set_exclusive(false)` downgrades to shared (so a later exclusive
//!   open detects the holder and fails with
//!   [`std::io::ErrorKind::WouldBlock`], where `serialport` maps the same
//!   `EWOULDBLOCK` to its own `ErrorKind::NoDevice` — this crate keeps the
//!   OS error kind). Dropping a port clears `TIOCEXCL` best-effort (Linux
//!   keeps the flag across `close(2)`).
//! - `TTYPort::pair` differs like this: the slave end reports its `ptsname`
//!   path as the port name and is actually locked exclusive, while the
//!   master end reports non-exclusive and is not locked (`serialport` 4
//!   records `exclusive: true` on both ends without taking any lock; on
//!   Linux an exclusive `flock` on a pty master collides with every other
//!   pty, as `/dev/ptmx` is one shared inode). `TTYPort::from_raw_fd` and
//!   `COMPort::from_raw_handle` reset exclusivity to non-exclusive.
//! - `SerialPortBuilder::dtr_on_open` is not provided; the backend cannot
//!   honor a DTR state at open time and no consumer uses it.
//! - Windows exclusive access is decided at `CreateFileW` time (`share_mode
//!   = 0`, like `serialport`); `COMPort::set_exclusive` only records the
//!   flag, and the builder's `exclusive` field exists on Windows too
//!   (`serialport` gates it to Unix).
//! - [`available_ports`] does not shell out and does not use `libudev`:
//!   Linux/OHOS takes its name set from the `serial2` backend (absolute
//!   `/dev/...` paths) and enriches with sysfs USB metadata; macOS lists
//!   `/dev/tty.*`/`/dev/cu.*`; Windows uses SetupAPI over the Ports and
//!   Modem classes (skipping problem devices and `LPT*`) plus the
//!   `HARDWARE\DEVICEMAP\SERIALCOMM` registry key.
//! - The async feature needs `AsyncFd::register_with_interest`: tokio
//!   >= 1.53.3 (or the 1.51.6 backport; absent from 1.51.0-1.51.5 and
//!   1.52.x-1.53.2). The declared `tokio = "^1"` lets an old lockfile
//!   resolve a version without it, and `rust-version = "1.85"` only bounds
//!   the compiler. Both aoba and evernight resolve tokio 1.54.
//! - The async [`async_serial::SerialStream`] is implemented in-crate
//!   (Unix `AsyncFd`, Windows `NamedPipeClient`). Flush and shutdown run
//!   the backend drain like `tokio-serial`, but a failed drain is
//!   reported where `tokio-serial` discards it; there is no `ENOTSOCK`
//!   path. Exclusivity follows the builder exactly as the synchronous open
//!   does (which `tokio-serial` reached through `serialport`'s TTYPort).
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
#[cfg(windows)]
mod com;
mod enumerate;
#[cfg(windows)]
mod enumerate_windows;
mod info;
mod native;
mod port;
#[cfg(all(test, unix))]
mod tests;
#[cfg(unix)]
mod tty;
mod types;

pub use builder::{new, SerialPortBuilder};
#[cfg(windows)]
pub use com::COMPort;
pub use enumerate::available_ports;
pub use info::{SerialPortInfo, SerialPortType, UsbPortInfo};
pub use port::SerialPort;
#[cfg(unix)]
pub use tty::TTYPort;
pub use types::{ClearBuffer, DataBits, FlowControl, Parity, StopBits};
