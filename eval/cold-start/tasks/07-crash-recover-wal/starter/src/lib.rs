//! A tiny write-ahead log and crash-recoverable store.

pub mod log;
pub mod wal;

#[cfg(test)]
mod model;
