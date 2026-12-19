//! S7comm client — ported from `snap7-client` 0.1.7.
//!
//! # Provenance and licence
//!
//! The `s7` module is derived from [`snap7-client`] 0.1.7 by cool0looc
//! (<https://github.com/cool0looc/rs-snap7>), licensed under MIT. The original
//! MIT licence text is preserved in `LICENSE-MIT-snap7-client` alongside this
//! crate; upstream source is otherwise carried over unchanged.
//!
//! # Feature split
//!
//! Everything except [`tls`] works without a TLS dependency. Toggling the
//! `s7-plus` feature compiles [`plus_client`], [`plus_connection`], and [`tls`]
//! — the S7CommPlus (S7-1500) path — which is the only part of this module
//! that needs `tokio-rustls` / `rustls`.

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

/// S7 area constants (from `rust7`, kept for API compatibility with embedders).
pub const S7_AREA_PE: u8 = 0x81;
pub const S7_AREA_PA: u8 = 0x82;
pub const S7_AREA_MK: u8 = 0x83;
pub const S7_AREA_DB: u8 = 0x84;

/// Word-length specifiers.
pub const S7_WL_BIT: u8 = 0x01;
pub const S7_WL_BYTE: u8 = 0x02;
