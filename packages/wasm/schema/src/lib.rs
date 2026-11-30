//! Runtime-independent wire schemas for Flow-Like WASM packages and widgets.

#[cfg(feature = "nodes")]
extern crate flow_like_runtime as flow_like;

pub mod limits;
pub mod node_definition;
pub mod package_node;

#[cfg(feature = "manifest")]
pub mod manifest;
pub mod runtime;
pub mod widget;
pub mod widget_frame;
pub mod widget_policy;
pub mod widget_sources;

#[cfg(feature = "bundle")]
pub mod widget_bundle;

/// sha256 of raw bytes as lowercase hex
pub fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(data)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
