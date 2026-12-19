//! S7comm client and test-server fixture — ported from `snap7-client` and
//! `snap7-server` 0.1.7.
//!
//! # Provenance and licence
//!
//! Both halves are derived from [rs-snap7](https://github.com/cool0looc/rs-snap7)
//! 0.1.7 by cool0looc, licensed under MIT. The original MIT licence text is
//! preserved in `LICENSE-MIT-rs-snap7` alongside this crate; upstream source is
//! otherwise carried over unchanged, except that the server compiles against
//! this in-tree client instead of the published `snap7-client`.
//!
//! # Feature split
//!
//! - The classic S7comm client (`S7Client` and everything it needs) is always
//!   compiled and has no TLS dependency.
//! - `s7-plus` compiles `plus_client`, `plus_connection`, `tls`, and
//!   `proto::s7commplus` — the S7CommPlus (S7-1500) path — and is the only part
//!   of this module that needs `tokio-rustls` / `rustls`.
//! - `s7-server` compiles the `server` module, an in-process PLC simulator for
//!   tests. It pulls nothing extra: it talks to the in-tree client.

pub mod client;
pub mod connection;
pub mod data_type;
pub mod error;
pub mod pool;
pub mod proto;
pub mod tag;
pub mod transport;
pub mod types;
pub mod udp;

#[cfg(feature = "s7-plus")]
pub mod plus_client;
#[cfg(feature = "s7-plus")]
pub mod plus_connection;
#[cfg(feature = "s7-server")]
pub mod server;
#[cfg(feature = "s7-plus")]
pub mod tls;

pub use client::{MultiReadItem, MultiWriteItem, S7Client};
pub use data_type::S7DataType;
pub use error::{Error, Result};
pub use pool::{PoolConfig, PooledClient, S7Pool};
pub use proto::s7::clock::PlcDateTime;
pub use proto::ProtoError;
pub use tag::{parse_tag, TagAddress};
pub use types::{
    block_type_name, encrypt_password, BlockAttributes, BlockCmpResult, BlockData, BlockInfo,
    BlockList, BlockListEntry, BlockType, ConnectParams, CpInfo, CpuInfo, ModuleEntry, OrderCode,
    PlcStatus, Protection, Protocol,
};
pub use udp::UdpTransport;

#[cfg(feature = "s7-plus")]
pub use plus_client::S7PlusClient;
#[cfg(feature = "s7-plus")]
pub use plus_connection::{plus_connect, PlusConnection};
#[cfg(feature = "s7-plus")]
pub use tls::{tls_connect, TlsStream};

#[cfg(feature = "s7-server")]
pub use server::{DataStore, S7Server};

/// S7 area constants (from `rust7`, kept for API compatibility with embedders).
pub const S7_AREA_PE: u8 = 0x81;
pub const S7_AREA_PA: u8 = 0x82;
pub const S7_AREA_MK: u8 = 0x83;
pub const S7_AREA_DB: u8 = 0x84;

/// Word-length specifiers.
pub const S7_WL_BIT: u8 = 0x01;
pub const S7_WL_BYTE: u8 = 0x02;
