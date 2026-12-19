//! Aoba -- Multi-protocol debugging and simulation tool for Modbus RTU
//!
//! This crate is the CLI/TUI front end. The protocol core (Modbus RTU, serial
//! transports, S7) lives in the `aoba-protocol` crate; this package re-exports
//! it so existing `aoba::api::` / `aoba::protocol::` paths keep working downstream.
//!
//! ## Programmatic API
//!
//! Embedders that only need Modbus should depend on \`aoba-protocol\` directly:
//! it carries no terminal UI and no argument parsing.
//!
//! ```rust,no_run
//! use aoba::api::modbus::{ModbusBuilder, RegisterMode};
//!
//! #[tokio::main]
//! async fn main() -> anyhow::Result<()> {
//!     let master = ModbusBuilder::new_master(1)
//!         .with_port("/dev/ttyUSB0")
//!         .with_register(RegisterMode::Holding, 0, 10)
//!         .build_master()?;
//!
//!     while let Some(response) = master.recv_timeout(std::time::Duration::from_secs(2)) {
//!         println!("Received: {:?}", response.values);
//!     }
//!     Ok(())
//! }
//! ```

/// Every protocol-side module stays reachable through the crate root, so embedders
/// keep `aoba::api::…` / `aoba::exec::…` / `aoba::protocol::…` / `aoba::utils::…`
/// without naming `aoba-protocol` themselves.
///
/// ```
/// use aoba::{api, exec, protocol, utils};
/// ```
pub use aoba_protocol::{api, exec, protocol, utils};

#[doc(hidden)]
pub mod boot;
#[doc(hidden)]
pub mod cli;
#[doc(hidden)]
pub mod core;
#[doc(hidden)]
pub mod tui;

pub use api::*;

#[cfg(all(test, feature = "async-serial"))]
mod async_serial_feature_pin {
    // Pins the feature forwarding: the root `async-serial` feature must reach
    // `aoba-protocol/async-serial`, or the module is configured out and every
    // downstream `aoba::api::async_serial::AsyncSerialPort` import breaks.
    #[test]
    fn root_feature_reaches_the_protocol_module() {
        let _ = crate::api::async_serial::AsyncSerialPort::open;
    }
}
