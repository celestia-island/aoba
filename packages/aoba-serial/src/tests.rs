//! Hardware-free tests running on Unix PTY pairs.
//!
//! These cover the behaviors the consumers rely on: PTY loopback I/O,
//! `TimedOut` semantics, `set_timeout` round-trips, `bytes_to_read`,
//! buffer clearing, builder opens on a PTY slave path, exclusivity, and
//! the enumeration entry point. No test is `#[ignore]`d; every test
//! asserts the condition it relies on.

use std::{
    io::{Read, Write},
    time::{Duration, Instant},
};

use crate::{available_ports, new, ClearBuffer, DataBits, SerialPort, TTYPort};

/// Resolve the slave path of a `TTYPort::pair()` master.
///
/// The tests below depend on a working pty allocator and must fail loudly
/// instead of silently skipping.
#[cfg(not(any(target_os = "macos", target_os = "ios")))]
fn slave_path_of(master: &TTYPort) -> String {
    use std::os::unix::io::AsRawFd;
    let mut buffer = vec![0u8; 128];
    let rc =
        unsafe { libc::ptsname_r(master.as_raw_fd(), buffer.as_mut_ptr().cast(), buffer.len()) };
    assert!(
        rc >= 0,
        "ptsname_r failed with {rc}: the /dev/pts environment this test relies on is missing",
    );
    let len = buffer.iter().position(|&b| b == 0).unwrap_or(buffer.len());
    let path = String::from_utf8_lossy(&buffer[..len]).into_owned();
    assert!(
        path.starts_with("/dev/pts/"),
        "expected a /dev/pts slave path, got {path:?} — /dev/pts is not available in this lane",
    );
    path
}

/// macOS libc only exposes the thread-unsafe `ptsname`; the crate's
/// process-wide lock (`tty::ptsname_path`) keeps its static buffer safe
/// under the parallel test threads.
#[cfg(any(target_os = "macos", target_os = "ios"))]
fn slave_path_of(master: &TTYPort) -> String {
    use std::os::unix::io::AsRawFd;
    let path = crate::tty::ptsname_path(master.as_raw_fd())
        .expect("ptsname failed: the pty environment this test relies on is missing");
    assert!(
        path.starts_with("/dev/ttys") || path.starts_with("/dev/pts/"),
        "expected a pty slave path, got {path:?} — no pty allocator available in this lane",
    );
    path
}

/// Wait (bounded) until `predicate` holds; PTY data crosses asynchronously.
fn wait_until(deadline: Duration, mut predicate: impl FnMut() -> bool) -> bool {
    let started = Instant::now();
    loop {
        if predicate() {
            return true;
        }
        if started.elapsed() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn pty_loopback_write_read() {
    let (master, mut slave) = TTYPort::pair().unwrap();
    let mut master: Box<dyn SerialPort> = Box::new(master);
    master.write_all(b"hello").unwrap();
    let mut buf = [0u8; 5];
    slave.read_exact(&mut buf).unwrap();
    assert_eq!(&buf, b"hello");

    // reverse direction
    slave.write_all(b"ack").unwrap();
    assert!(wait_until(Duration::from_secs(1), || {
        master.bytes_to_read().unwrap() >= 3
    }));
    let mut buf2 = [0u8; 3];
    master.read_exact(&mut buf2).unwrap();
    assert_eq!(&buf2, b"ack");
}

#[test]
fn read_timeout_surfaces_timed_out() {
    let (master, slave) = TTYPort::pair().unwrap();
    let mut master: Box<dyn SerialPort> = Box::new(master);
    let mut slave: Box<dyn SerialPort> = Box::new(slave);

    master.set_timeout(Duration::from_millis(60)).unwrap();
    let started = Instant::now();
    let err = master.read(&mut [0u8; 8]).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
    assert!(
        started.elapsed() >= Duration::from_millis(50),
        "read returned before the requested timeout elapsed",
    );

    // timeout() reads the value back (evernight's drain loop depends on
    // the save/restore round-trip).
    assert_eq!(master.timeout(), Duration::from_millis(60));
    master.set_timeout(Duration::from_millis(500)).unwrap();
    assert_eq!(master.timeout(), Duration::from_millis(500));

    // with data pending the read completes without touching the timeout
    slave.write_all(b"x").unwrap();
    let mut one = [0u8; 1];
    master.read_exact(&mut one).unwrap();
    assert_eq!(&one, b"x");
}

#[test]
fn bytes_to_read_and_clear() {
    let (master, slave) = TTYPort::pair().unwrap();
    let mut master: Box<dyn SerialPort> = Box::new(master);
    let slave: Box<dyn SerialPort> = Box::new(slave);

    master.write_all(b"abcd").unwrap();
    assert!(wait_until(Duration::from_secs(1), || {
        slave.bytes_to_read().unwrap() == 4
    }));

    slave.clear(ClearBuffer::Input).unwrap();
    assert!(wait_until(Duration::from_secs(1), || {
        slave.bytes_to_read().unwrap() == 0
    }));

    // output-buffer accounting on the writing side (TIOCOUTQ on a PTY
    // drains promptly; just assert the call works).
    let _pending = master.bytes_to_write().unwrap();

    // clear(All) covers both directions
    master.clear(ClearBuffer::All).unwrap();
    slave.clear(ClearBuffer::All).unwrap();
}

#[test]
fn builder_open_on_pty_slave_path() {
    let (master, _slave) = TTYPort::pair().unwrap();
    let slave_path = slave_path_of(&master);
    // the pair's slave end holds TIOCEXCL on this tty; release it (the Drop
    // clears the flag) so the builder open below can take exclusivity
    drop(_slave);

    // the serialport-4 shape: new(path, baud).timeout(...).open()
    let mut port: Box<dyn SerialPort> = new(&slave_path, 9600)
        .timeout(Duration::from_millis(100))
        .open()
        .unwrap();
    assert_eq!(port.name().as_deref(), Some(slave_path.as_str()));

    // settings applied by the builder are readable back
    assert_eq!(port.data_bits().unwrap(), DataBits::Eight);

    // loopback through the builder-opened slave
    let mut master: Box<dyn SerialPort> = Box::new(master);
    master.write_all(b"loop").unwrap();
    let mut buf = [0u8; 4];
    port.read_exact(&mut buf).unwrap();
    assert_eq!(&buf, b"loop");
}

#[test]
fn exclusive_open_conflicts() {
    let (master, _slave) = TTYPort::pair().unwrap();
    let slave_path = slave_path_of(&master);
    // The pair marks its own ends exclusive, and a tty refuses open(2) with
    // EBUSY while its TIOCEXCL flag is set, so release the slave end first.
    // The MASTER end must stay open: closing it destroys the slave node
    // (dropping the slave also clears its flag via `Drop`).
    drop(_slave);

    // the builder default is exclusive (serialport-4 parity)
    let mut first = new(&slave_path, 9600)
        .timeout(Duration::from_millis(100))
        .open_native()
        .expect("first exclusive open");

    // while the exclusive holder lives, the tty refuses open(2) with EBUSY
    // for ANY further open, exclusive or not (the TIOCEXCL flag blocks the
    // open(2) itself, before flock could even run)
    let second = new(&slave_path, 9600)
        .timeout(Duration::from_millis(100))
        .exclusive(true)
        .open();
    let err = second.expect_err("second exclusive open must conflict");
    // the refusal comes from open(2) itself (TIOCEXCL), not from flock
    assert_eq!(
        err.raw_os_error(),
        Some(libc::EBUSY),
        "TIOCEXCL must make open(2) fail with EBUSY: {err}"
    );
    let plain = new(&slave_path, 9600).open();
    assert!(
        plain.is_err(),
        "plain open must be blocked while TIOCEXCL is set"
    );

    // set_exclusive(false) applies TIOCNXCL and DOWNGRADES the flock to
    // shared (serialport-4 parity); after that, non-exclusive opens
    // coexist happily
    first.set_exclusive(false).expect("release exclusivity");
    let _a = new(&slave_path, 9600).exclusive(false).open().unwrap();
    let _b = new(&slave_path, 9600).exclusive(false).open().unwrap();

    // ...and the shared holder is exactly what a later exclusive open
    // refuses (the flock half; TIOCEXCL is clear, so open(2) succeeds and
    // the failure surfaces as ErrorKind::WouldBlock)
    let refused = new(&slave_path, 9600).open_native();
    let err = refused.expect_err("exclusive open must refuse a shared holder");
    assert_eq!(
        err.kind(),
        std::io::ErrorKind::WouldBlock,
        "unexpected kind: {err}"
    );
}

#[test]
fn set_exclusive_toggles() {
    let (master, _slave) = TTYPort::pair().unwrap();
    let slave_path = slave_path_of(&master);
    // the pair's own slave end holds TIOCEXCL + LOCK_EX on this tty; release
    // it (its Drop clears the flag) before opening anything else
    drop(_slave);
    let mut port = crate::builder::new(&slave_path, 9600)
        .exclusive(false)
        .open_native()
        .unwrap();

    assert!(!port.exclusive());
    port.set_exclusive(true).unwrap();
    assert!(port.exclusive());
    // the non-exclusive set downgrades the flock to shared, not releases it
    port.set_exclusive(false).unwrap();
    assert!(!port.exclusive());

    // re-acquire works after the downgrade
    port.set_exclusive(true).unwrap();
    assert!(port.exclusive());
}

/// The `flock` half of exclusivity is what refuses a foreign *shared* lock
/// holder (the shape of a `serialport`-4 non-exclusive open): `TIOCEXCL`
/// alone succeeds here because nobody holds exclusive mode, so only
/// `flock(LOCK_EX | LOCK_NB)` can produce the refusal.
#[test]
fn exclusive_open_refuses_a_foreign_shared_lock() {
    let (master, _slave) = TTYPort::pair().unwrap();
    let slave_path = slave_path_of(&master);
    drop(_slave);

    let cpath = std::ffi::CString::new(slave_path.as_str()).unwrap();
    let foreign = unsafe { libc::open(cpath.as_ptr(), libc::O_RDWR | libc::O_NOCTTY) };
    assert!(
        foreign >= 0,
        "foreign open: {}",
        std::io::Error::last_os_error()
    );
    let rc = unsafe { libc::flock(foreign, libc::LOCK_SH) };
    assert_eq!(
        rc,
        0,
        "foreign shared flock: {}",
        std::io::Error::last_os_error()
    );

    let err = new(&slave_path, 9600)
        .timeout(Duration::from_millis(100))
        .exclusive(true)
        .open_native()
        .expect_err("exclusive open must refuse while a foreign shared lock is held");
    assert_eq!(err.kind(), std::io::ErrorKind::WouldBlock, "{err}");

    unsafe { libc::close(foreign) };
    // with the foreign holder gone the same open succeeds
    new(&slave_path, 9600)
        .timeout(Duration::from_millis(100))
        .exclusive(true)
        .open_native()
        .expect("exclusive open after the foreign lock is released");
}

/// Dropping an exclusive port without `set_exclusive(false)` must not leave
/// the tty in exclusive mode: Linux keeps the `TIOCEXCL` flag across
/// close(2), so `Drop` clears it.
#[test]
fn dropping_an_exclusive_port_clears_exclusive_mode() {
    let (master, _slave) = TTYPort::pair().unwrap();
    let slave_path = slave_path_of(&master);
    drop(_slave);
    {
        let port = new(&slave_path, 9600)
            .timeout(Duration::from_millis(100))
            .exclusive(true)
            .open_native()
            .unwrap();
        assert!(port.exclusive());
    }
    new(&slave_path, 9600)
        .timeout(Duration::from_millis(100))
        .open_native()
        .expect("plain open after the exclusive holder was dropped");
}

/// Dropping a `try_clone` duplicate must not clear the exclusive flag the
/// original still holds: the next open stays refused until the original goes.
#[test]
fn dropping_a_clone_keeps_the_original_exclusive() {
    let (master, _slave) = TTYPort::pair().unwrap();
    let slave_path = slave_path_of(&master);
    drop(_slave);
    let original = new(&slave_path, 9600)
        .timeout(Duration::from_millis(100))
        .open_native()
        .expect("exclusive original");
    let clone = original.try_clone().expect("clone");
    assert!(clone.name().is_some());
    drop(clone);
    let err = new(&slave_path, 9600).open().expect_err("still exclusive");
    assert_eq!(
        err.raw_os_error(),
        Some(libc::EBUSY),
        "TIOCEXCL must survive a dropped clone: {err}"
    );
    drop(original);
    new(&slave_path, 9600)
        .open_native()
        .expect("openable after the original is dropped");
}

/// `FromRawFd` gives the port serialport 4's 100 ms timeout, not the
/// backend's 3 s default.
#[test]
fn from_raw_fd_applies_the_serialport_timeout() {
    use std::os::unix::io::{FromRawFd, IntoRawFd};
    let (master, _slave) = TTYPort::pair().unwrap();
    let _master = master;
    let fd = _slave.into_raw_fd();
    let port = unsafe { TTYPort::from_raw_fd(fd) };
    assert_eq!(port.timeout(), Duration::from_millis(100));
}

#[test]
fn settings_round_trip_on_pty() {
    let (master, _slave) = TTYPort::pair().unwrap();
    let slave_path = slave_path_of(&master);
    // the pair's slave end holds TIOCEXCL on this tty; release it first
    drop(_slave);
    let mut port = new(&slave_path, 9600).open_native().unwrap();

    // A PTY is the wrong fixture for the full settings matrix: its driver
    // rejects CS7/PARENB outright (tcsetattr returns EINVAL) and ignores
    // termios2 BOTHER baud writes, so data-bits/parity/baud setters are only
    // exercised against real hardware. Stop bits and flow control DO
    // round-trip on a PTY, and the 8N1 default set by the builder/open path
    // is asserted in builder_open_on_pty_slave_path.
    port.set_stop_bits(crate::StopBits::Two).unwrap();
    assert_eq!(port.stop_bits().unwrap(), crate::StopBits::Two);
    port.set_flow_control(crate::FlowControl::Hardware).unwrap();
    assert_eq!(port.flow_control().unwrap(), crate::FlowControl::Hardware);
    port.set_flow_control(crate::FlowControl::None).unwrap();
    assert_eq!(port.flow_control().unwrap(), crate::FlowControl::None);

    // The control-line and break methods are compiled and delegate to the
    // backend (see the trait impl), but PTYs answer their TIOCM*/TIOCSBRK
    // ioctls with ENOTTY, so they are exercised against real hardware only.

    // try_clone shares the device and stays usable
    let mut clone = port.try_clone().unwrap();
    clone.set_timeout(Duration::from_millis(10)).unwrap();
    let _ = clone.bytes_to_read().unwrap();
}

#[test]
fn available_ports_returns_absolute_paths() {
    // May legitimately be empty (minimal images/OHOS); must not error.
    let ports = available_ports().unwrap();
    for p in &ports {
        assert!(!p.port_name.is_empty());
        // serialport 4 and serial2 both return absolute device paths, and
        // consumers pass them straight back into new(name, baud)
        assert!(
            p.port_name.starts_with('/'),
            "port name must be an absolute device path: {}",
            p.port_name,
        );
        #[cfg(target_os = "linux")]
        assert!(
            p.port_name.starts_with("/dev/"),
            "linux port names must live under /dev: {}",
            p.port_name,
        );
    }
}
