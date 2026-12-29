//! Tokio-native async serial stream ([`SerialStream`]), implemented
//! in-crate on top of [`tokio::io::unix::AsyncFd`] (Unix) and
//! [`tokio::net::windows::named_pipe::NamedPipeClient`] (Windows).
//!
//! This module replaces `tokio-serial` for aoba's `async_serial` API
//! (which today uses `tokio_serial::new(..).timeout(..)` plus
//! `SerialStream::open(&builder)` and re-exports the stream type as
//! `InnerStream`). The open shape here is deliberately the same:
//! [`SerialStream::open`] takes a [`SerialPortBuilder`], so the consumer
//! diff is a `use`-path swap.
//!
//! # Flush and shutdown semantics
//!
//! Matching `tokio-serial` (whose Unix `poll_flush` runs the port's
//! `tcdrain` and whose `poll_shutdown` is flush-then-`Ok`),
//! [`AsyncWrite::poll_flush`] here performs the backend flush and returns
//! its error, and [`AsyncWrite::poll_shutdown`] flushes and then completes
//! with `Ok(())`. There is deliberately no `ENOTSOCK` path (which raw
//! serial2-tokio returns from `poll_shutdown` and which would propagate
//! through evernight's `SerialTerminal::close`).
//!
//! # Timeouts
//!
//! The async I/O path is readiness-based: on Unix the builder timeout is
//! not applied to the port (a read returns as soon as data is ready, so
//! there is no blocking wait to bound), and on Windows the port is opened
//! with infinite timeouts for the same reason. Bound end-to-end latency
//! with `tokio::time::timeout`.
//!
//! # Exclusivity
//!
//! [`SerialStream::open`] applies the builder's exclusivity exactly like
//! the synchronous open: on Unix the default `exclusive = true` takes
//! `TIOCEXCL` plus an exclusive `flock`, and the stream clears the flag on
//! drop; on Windows the handle is opened with `share_mode = 0`. A stream
//! opened on a port another holder has exclusively opened therefore
//! refuses the same way `TTYPort` does.

#[cfg(unix)]
use std::task::ready;
use std::{
    io,
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use crate::builder::SerialPortBuilder;

/// A serial port opened for async (tokio) I/O.
///
/// Must be constructed inside a tokio runtime (the backend registers the
/// descriptor with the runtime's I/O driver).
#[derive(Debug)]
pub struct SerialStream {
    #[cfg(unix)]
    inner: tokio::io::unix::AsyncFd<serial2::SerialPort>,

    /// Unix: this stream set `TIOCEXCL` at open and clears it on drop
    /// (the builder's exclusivity, default `true`, like the synchronous
    /// open and like tokio-serial's path through `serialport`'s TTYPort).
    #[cfg(unix)]
    exclusive: bool,

    #[cfg(windows)]
    inner: tokio::net::windows::named_pipe::NamedPipeClient,
}

impl SerialStream {
    /// Open a serial port for async I/O with the builder's settings
    /// (`tokio-serial`'s `SerialStream::open(&builder)` shape, so the
    /// consumer diff is mechanical).
    ///
    /// # Errors
    ///
    /// Returns any error from opening, configuring, or registering the
    /// device with the tokio I/O driver.
    pub fn open(builder: &SerialPortBuilder) -> io::Result<Self> {
        #[cfg(unix)]
        {
            // Same open as the synchronous path: settings, timeout and the
            // builder's exclusivity (TIOCEXCL + flock, default true), so a
            // stream opened on a held port refuses like `TTYPort` does.
            let (port, exclusive) = crate::TTYPort::open_for_async(builder)?;
            Self::from_serial2(port, exclusive)
        }

        #[cfg(windows)]
        {
            // The handle comes from the same share_mode-0, overlapped open
            // the synchronous COMPort uses.
            let port = crate::com::open_serial2_with_share_none(builder)?;
            // Exclusivity was decided at `CreateFileW` (`share_mode = 0`);
            // there is no flag to clear on drop.
            Self::from_serial2(port, false)
        }

        #[cfg(not(any(unix, windows)))]
        {
            let _ = builder;
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "aoba-serial has no backend for this platform",
            ))
        }
    }

    /// Open a serial port for async I/O with raw 8N1 settings at the given
    /// baud rate.
    ///
    /// `port` is the device path (e.g. `/dev/ttyUSB0` or `COM3`); the
    /// `timeout` is applied to the backend port object for parity with the
    /// synchronous API, but the readiness-based I/O path never blocks on it
    /// (see the module docs).
    ///
    /// # Errors
    ///
    /// Returns any error from opening, configuring, or registering the
    /// device with the tokio I/O driver.
    pub fn open_with(port: &str, baud_rate: u32, timeout: Duration) -> io::Result<Self> {
        let builder = crate::new(port, baud_rate).timeout(timeout);
        Self::open(&builder)
    }

    /// Open a connected pair of pseudo-terminals as async streams (Unix;
    /// loopback fixture for tests and in-process plumbing).
    ///
    /// # Errors
    ///
    /// Returns an OS error if the pseudo-terminal pair could not be
    /// allocated, opened, or registered.
    #[cfg(unix)]
    pub fn pair() -> io::Result<(Self, Self)> {
        let (a, b) = serial2::SerialPort::pair()?;
        Ok((Self::from_serial2(a, false)?, Self::from_serial2(b, false)?))
    }

    /// Attempt to clone the stream. Both clones share the underlying port.
    ///
    /// # Errors
    ///
    /// Returns an error if the backend port could not be cloned or
    /// registered.
    pub fn try_clone(&self) -> io::Result<Self> {
        #[cfg(unix)]
        {
            // A dup of the descriptor shares the open file description; the
            // flag-clearing duty stays with the original stream.
            let port = self.inner.get_ref().try_clone()?;
            Self::from_serial2(port, false)
        }

        #[cfg(windows)]
        {
            self.with_raw(|raw| Self::from_serial2(raw.try_clone()?, false))
        }

        #[cfg(not(any(unix, windows)))]
        {
            Err(io::Error::new(io::ErrorKind::Unsupported, "no backend"))
        }
    }

    /// Register an owned backend port with the tokio I/O driver.
    ///
    /// On Windows the serial-port object is dropped without closing the
    /// handle (`mem::forget`), transferring ownership to the
    /// `NamedPipeClient` — serial2 opened the handle with
    /// `FILE_FLAG_OVERLAPPED`, which `NamedPipeClient::from_raw_handle`
    /// requires, and the pipe client closes it on drop.
    #[cfg(any(unix, windows))]
    #[cfg_attr(not(unix), allow(unused_variables))]
    fn from_serial2(port: serial2::SerialPort, exclusive: bool) -> io::Result<Self> {
        #[cfg(unix)]
        {
            use tokio::io::Interest;
            // `AsyncFd::new`/`with_interest` are deprecated (tokio #8587,
            // I/O-safety); the stream uses both directions, so register
            // READABLE | WRITABLE explicitly.
            //
            // SAFETY: `port` owns a valid open tty file descriptor, and this
            // constructor is only reachable from inside a tokio runtime (the
            // descriptor is registered with that runtime's I/O driver).
            let interest = Interest::READABLE | Interest::WRITABLE;
            Ok(Self {
                inner: unsafe { tokio::io::unix::AsyncFd::register_with_interest(port, interest)? },
                exclusive,
            })
        }

        #[cfg(windows)]
        {
            // No kernel-side deadlines on the async path; the user bounds
            // latency with `tokio::time::timeout` (same approach as
            // serial2-tokio's inner wrapper).
            let mut port = port;
            port.set_read_timeout(Duration::from_millis(u32::MAX.into()))?;
            port.set_write_timeout(Duration::from_millis(u32::MAX.into()))?;
            use std::mem::ManuallyDrop;
            use std::os::windows::io::AsRawHandle;
            // From here the serial2 object never closes the handle: on Ok the
            // pipe client owns it, on Err the pipe client's own drop (or
            // mio's) already closed it while unregistering. Without this, a
            // failed registration (`?`) would also drop `port` and close the
            // handle a second time.
            let port = ManuallyDrop::new(port);
            let handle = port.as_raw_handle();
            // SAFETY: `handle` is a valid overlapped-mode serial-port
            // handle; `from_raw_handle` takes ownership of closing it.
            let inner = unsafe {
                tokio::net::windows::named_pipe::NamedPipeClient::from_raw_handle(handle)?
            };
            Ok(Self { inner })
        }
    }

    /// Run `f` against the backend port, borrowing the handle without
    /// owning it (Windows only; the `NamedPipeClient` owns the handle).
    #[cfg(windows)]
    fn with_raw<R>(&self, f: impl FnOnce(&serial2::SerialPort) -> R) -> R {
        use std::mem::ManuallyDrop;
        use std::os::windows::io::{AsRawHandle, FromRawHandle};
        let port = ManuallyDrop::new(unsafe {
            serial2::SerialPort::from_raw_handle(self.inner.as_raw_handle())
        });
        f(&port)
    }

    /// The backend flush (`tcdrain` on Unix, `FlushFileBuffers` on
    /// Windows), performed synchronously like `tokio-serial`'s `poll_flush`
    /// does.
    fn backend_flush(&mut self) -> io::Result<()> {
        #[cfg(unix)]
        {
            self.inner.get_ref().flush()
        }

        #[cfg(windows)]
        {
            self.with_raw(|raw| raw.flush())
        }

        #[cfg(not(any(unix, windows)))]
        {
            Err(io::Error::new(io::ErrorKind::Unsupported, "no backend"))
        }
    }
}

#[cfg(unix)]
impl AsyncRead for SerialStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        loop {
            let mut guard = ready!(this.inner.poll_read_ready(cx))?;
            let unfilled = buf.initialize_unfilled();
            // The raw read keeps async semantics exact: a not-yet-readable
            // fd yields `EAGAIN`/`WouldBlock` (re-poll) instead of the
            // backend's poll-and-time-out behavior.
            let result = guard.try_io(|inner| {
                use std::os::unix::io::AsRawFd;
                let fd = inner.get_ref().as_raw_fd();
                // SAFETY: `fd` is registered with this runtime's driver and
                // `unfilled` is a valid caller-owned buffer.
                unsafe {
                    let n = libc::read(fd, unfilled.as_mut_ptr().cast(), unfilled.len());
                    if n < 0 {
                        Err(io::Error::last_os_error())
                    } else {
                        Ok(n as usize)
                    }
                }
            });
            match result {
                Ok(Ok(n)) => {
                    // SAFETY: the read filled exactly `n` bytes of the
                    // (possibly uninit) buffer.
                    unsafe { buf.assume_init(n) };
                    buf.advance(n);
                    return Poll::Ready(Ok(()));
                }
                Ok(Err(err)) if err.kind() == io::ErrorKind::Interrupted => continue,
                Ok(Err(err)) => return Poll::Ready(Err(err)),
                Err(_would_block) => continue,
            }
        }
    }
}

#[cfg(unix)]
impl AsyncWrite for SerialStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        loop {
            let mut guard = ready!(this.inner.poll_write_ready(cx))?;
            let result = guard.try_io(|inner| {
                use std::os::unix::io::AsRawFd;
                let fd = inner.get_ref().as_raw_fd();
                // SAFETY: `fd` is registered with this runtime's driver and
                // `buf` is a valid caller-owned slice.
                unsafe {
                    let n = libc::write(fd, buf.as_ptr().cast(), buf.len());
                    if n < 0 {
                        Err(io::Error::last_os_error())
                    } else {
                        Ok(n as usize)
                    }
                }
            });
            match result {
                // EINTR: retry, like mio-serial's `uninterruptibly!`
                Ok(Err(err)) if err.kind() == io::ErrorKind::Interrupted => continue,
                Ok(n) => return Poll::Ready(n),
                Err(_would_block) => continue,
            }
        }
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        // tokio-serial semantics: flush (tcdrain) and report its error.
        Poll::Ready(self.get_mut().backend_flush())
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        // tokio-serial semantics: flush and propagate its error — never the
        // ENOTSOCK that raw serial2-tokio reports here.
        Poll::Ready(self.get_mut().backend_flush())
    }
}

#[cfg(windows)]
impl AsyncRead for SerialStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_read(cx, buf)
    }
}

#[cfg(windows)]
impl AsyncWrite for SerialStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        // tokio-serial semantics: flush and report its error.
        Poll::Ready(self.get_mut().backend_flush())
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        // tokio-serial semantics: flush and propagate its error.
        Poll::Ready(self.get_mut().backend_flush())
    }
}

#[cfg(all(test, feature = "async", unix))]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn pty_loopback_write_then_read() {
        let (mut a, mut b) = SerialStream::pair().unwrap();
        a.write_all(b"ping").await.unwrap();
        let mut buf = [0u8; 4];
        b.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"ping");
    }

    #[tokio::test]
    async fn flush_reports_backend_result() {
        let (mut a, mut b) = SerialStream::pair().unwrap();
        a.write_all(b"q").await.unwrap();
        // tokio-serial semantics: flush runs the backend drain (tcdrain on
        // Unix) and returns its result — Ok on a healthy port.
        a.flush().await.unwrap();
        let mut buf = [0u8; 1];
        b.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"q");
    }

    #[tokio::test]
    async fn shutdown_is_ok_not_enotsock() {
        let (mut a, mut b) = SerialStream::pair().unwrap();
        a.write_all(b"q").await.unwrap();
        // This is the assertion that matters for evernight's
        // SerialTerminal::close: shutdown flushes and completes, never
        // surfacing the backend ENOTSOCK.
        a.shutdown().await.unwrap();
        let mut buf = [0u8; 1];
        b.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"q");
    }

    /// The builder's exclusivity (default `true`) applies to the async open
    /// exactly as to the synchronous one: while the stream lives, a second
    /// open of the port is refused by open(2) (`TIOCEXCL` → `EBUSY`), and
    /// dropping the stream clears the flag so the port is openable again.
    #[cfg(unix)]
    #[tokio::test]
    async fn exclusive_stream_refuses_other_opens_and_clears_on_drop() {
        let (master, _slave) = crate::TTYPort::pair().expect("pty pair");
        let slave_path = {
            let mut slave = _slave;
            slave
                .set_exclusive(false)
                .expect("release the pair's slave lock");
            crate::SerialPort::name(&slave).expect("slave path")
        };
        let _master = master;
        let stream = SerialStream::open(&crate::new(&slave_path, 9600))
            .expect("first (exclusive) async open");
        let refused = SerialStream::open(&crate::new(&slave_path, 9600))
            .expect_err("second async open must conflict");
        assert_eq!(
            refused.raw_os_error(),
            Some(libc::EBUSY),
            "TIOCEXCL must make open(2) fail with EBUSY: {refused}"
        );
        drop(stream);
        SerialStream::open(&crate::new(&slave_path, 9600))
            .expect("port openable again after the exclusive stream is dropped");
    }

    #[tokio::test]
    async fn try_clone_shares_the_port() {
        let (a, mut b) = SerialStream::pair().unwrap();
        let mut clone = a.try_clone().unwrap();
        clone.write_all(b"clone").await.unwrap();
        let mut buf = [0u8; 5];
        b.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"clone");
    }

    #[tokio::test]
    async fn silent_peer_read_bounded_by_tokio_timeout() {
        // The async path is readiness-based and does not time out on its
        // own (same as tokio-serial); bound latency with tokio::time::timeout.
        let (a, _b) = SerialStream::pair().unwrap();
        let mut a = a;
        let mut buf = [0u8; 1];
        let result = tokio::time::timeout(Duration::from_millis(50), a.read(&mut buf)).await;
        assert!(result.is_err(), "a silent peer must not yield data");
    }
}

#[cfg(unix)]
impl Drop for SerialStream {
    fn drop(&mut self) {
        // Linux keeps the `TIOCEXCL` flag on the tty after the last
        // descriptor is closed; the synchronous port clears it in its own
        // `drop`, and so does the stream. The `flock` is released by
        // close(2) itself.
        if self.exclusive {
            use std::os::unix::io::AsRawFd;
            // SAFETY: the descriptor is open until `inner` is dropped after
            // this method returns.
            unsafe { crate::tty::clear_tiocexcl(self.inner.get_ref().as_raw_fd()) };
        }
    }
}
