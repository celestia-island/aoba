//! Tokio-native async serial stream ([`SerialStream`]) over `serial2-tokio`.
//!
//! This module exists to replace `tokio-serial` for aoba's
//! `async_serial` API (which today uses `tokio_serial::new(..).timeout(..)`,
//! `SerialStream::open(&builder)`, and re-exports the stream type as
//! `InnerStream`). The [`SerialStream`] here provides the same role:
//! [`tokio::io::AsyncRead`] + [`tokio::io::AsyncWrite`] over an open port,
//! plus `try_clone`/`inner`/`into_inner`.
//!
//! # Flush and shutdown semantics
//!
//! A serial-port flush (`tcdrain` on Unix) is a blocking call: it cannot
//! run on a reactor thread and `serial2-tokio` deliberately does not
//! expose it. [`AsyncWrite::poll_flush`] and [`AsyncWrite::poll_shutdown`]
//! therefore complete immediately with `Ok(())`, matching `tokio-serial`'s
//! observable contract ("shutdown never fails; flushing is best effort"),
//! while avoiding both the `ENOTSOCK` that raw `serial2-tokio` returns from
//! `poll_shutdown` and a blocking drain inside a poll function. Callers
//! that need ordered output do not have to change anything: bytes written
//! through [`AsyncWrite::poll_write`] reach the driver buffer in order,
//! and draining is only relevant for physical timing, which evernight's
//! stream lane already treats as best effort.
//!
//! # Timeouts
//!
//! [`SerialStream::open`] accepts the builder timeout for API symmetry
//! with the synchronous path, but the async backend performs
//! readiness-based I/O without kernel deadlines — the same as
//! `tokio-serial`'s async path. Bound latency with `tokio::time::timeout`.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// A serial port opened for async (tokio) I/O.
#[derive(Debug)]
pub struct SerialStream {
    inner: serial2_tokio::SerialPort,
}

impl SerialStream {
    /// Open a serial port for async I/O with raw 8N1 settings.
    ///
    /// `port` is the device path (e.g. `/dev/ttyUSB0` or `COM3`); see the
    /// module docs for the `timeout` parameter's meaning on the async path.
    ///
    /// # Errors
    ///
    /// Returns any error from opening or configuring the device.
    pub fn open(port: &str, baud_rate: u32, timeout: Duration) -> io::Result<Self> {
        let _ = timeout; // see the module docs: readiness-based I/O, no kernel deadline
        let stream = serial2_tokio::SerialPort::open(port, |mut settings: serial2::Settings| {
            settings.set_raw();
            settings.set_baud_rate(baud_rate)?;
            Ok(settings)
        })?;
        Ok(Self { inner: stream })
    }

    /// Open a connected pair of pseudo-terminals for async I/O (test
    /// helper, feature `async`).
    ///
    /// # Errors
    ///
    /// Returns an OS error if the pseudo-terminal pair could not be
    /// allocated or opened.
    #[cfg(unix)]
    pub fn pair() -> io::Result<(Self, Self)> {
        let (a, b) = serial2_tokio::SerialPort::pair()?;
        Ok((Self { inner: a }, Self { inner: b }))
    }

    /// Attempt to clone the stream. Both clones share the underlying port.
    ///
    /// # Errors
    ///
    /// Returns an error if the backend port could not be cloned.
    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            inner: self.inner.try_clone()?,
        })
    }

    /// Access the underlying `serial2_tokio::SerialPort`.
    #[must_use]
    pub fn inner(&self) -> &serial2_tokio::SerialPort {
        &self.inner
    }

    /// Decompose into the underlying `serial2_tokio::SerialPort`.
    #[must_use]
    pub fn into_inner(self) -> serial2_tokio::SerialPort {
        self.inner
    }

    /// Wrap an already-open `serial2_tokio::SerialPort`.
    #[must_use]
    pub fn from_inner(inner: serial2_tokio::SerialPort) -> Self {
        Self { inner }
    }
}

impl AsyncRead for SerialStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for SerialStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write(cx, buf)
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[std::io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        // See the module docs: no blocking tcdrain on a reactor thread.
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        // tokio-serial semantics: flush, then Ok — never the ENOTSOCK that
        // raw serial2-tokio reports here.
        self.poll_flush(cx)
    }
}

#[cfg(all(test, feature = "async", unix))]
mod tests {
    use super::*;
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
    async fn shutdown_is_ok_not_enotsock() {
        let (mut a, mut b) = SerialStream::pair().unwrap();
        a.write_all(b"q").await.unwrap();
        a.flush().await.unwrap();
        // This is the assertion that matters for evernight's
        // SerialTerminal::close: shutdown must complete, not surface the
        // backend ENOTSOCK.
        a.shutdown().await.unwrap();
        let mut buf = [0u8; 1];
        b.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"q");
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
}
