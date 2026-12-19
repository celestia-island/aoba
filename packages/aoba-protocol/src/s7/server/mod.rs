//! S7 PLC simulator — ported from `snap7-server` 0.1.7.
//!
//! An in-process S7comm server for tests: bind on `127.0.0.1:0`, connect
//! with the in-tree [`crate::s7::S7Client`], and read/write a [`DataStore`]
//! as if it were a PLC. Derived from `snap7-server` 0.1.7 by cool0looc
//! (<https://github.com/cool0looc/rs-snap7>), MIT; the licence text is in
//! `LICENSE-MIT-rs-snap7` beside this crate. The upstream server depended on
//! the published `snap7-client`, whose default features drag `aws-lc-rs` into
//! every test graph; here it compiles against the in-tree client, which has
//! no TLS path unless `s7-plus` is on.
//!
//! Compiled only with the `s7-server` feature so embedders never pay for it.

pub mod dispatch;
pub mod engine;
pub mod error;
pub mod handshake;
pub mod store;

pub use dispatch::dispatch_loop;
pub use engine::{S7Server, ServerConfig};
pub use error::{Error, Result};
pub use handshake::server_handshake;
pub use store::{area, CpuState, DataStore, EventInfo};
