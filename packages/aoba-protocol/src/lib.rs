//! Aoba protocol core — Modbus RTU, serial transports, and S7.
//!
//! This crate is the protocol half of `aoba`: everything needed to speak
//! Modbus RTU (master and slave), open serial ports, enumerate tty devices,
//! and talk to Siemens S7 PLCs. The classic S7comm client ([`s7`]) is always
//! compiled; the optional `s7-plus` feature adds the S7CommPlus (S7-1500, TLS)
//! path and is the only thing that pulls a TLS stack into the dependency graph.
//!
//! It carries **no** terminal UI and no CLI argument parsing. The `aoba`
//! binary depends on this crate; embedders can depend on it directly.

pub mod api;
pub mod exec;
pub mod protocol;
pub mod s7;
pub mod utils;

pub use api::*;
pub use exec::{spawn_blocking_task, spawn_task};
