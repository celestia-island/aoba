//! Shared runtime helpers used across the protocol surface.

pub mod task_manager;

pub use task_manager::{spawn_blocking_task, spawn_task};
