//! Binary on-disk formats. Pure encoding and verification; no remote access.

pub mod bytes;
pub mod envelope;
pub mod fanout;
pub mod hdag;
pub mod layer;
pub mod object;
pub mod pvc;
pub mod pvk;
pub mod reader;
pub mod wire;
pub mod writer;

#[cfg(test)]
mod tests;
