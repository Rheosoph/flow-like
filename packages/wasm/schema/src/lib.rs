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
pub mod widget_range;
pub mod widget_sources;

#[cfg(feature = "bundle")]
pub mod widget_bundle;

/// sha256 of raw bytes as lowercase hex
pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256Hasher::default();
    hasher.update(data);
    hasher.finish()
}

/// [`sha256_hex`] over bytes that arrive in pieces.
#[derive(Default)]
pub struct Sha256Hasher(sha2::Sha256);

impl Sha256Hasher {
    pub fn update(&mut self, data: &[u8]) {
        sha2::Digest::update(&mut self.0, data);
    }

    pub fn finish(self) -> String {
        sha2::Digest::finalize(self.0)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }
}

/// sha256 of everything `reader` yields as lowercase hex, read through a fixed buffer.
pub fn sha256_hex_reader(mut reader: impl std::io::Read) -> std::io::Result<String> {
    let mut hasher = Sha256Hasher::default();
    let mut buffer = vec![0; HASH_BUFFER_BYTES];
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            return Ok(hasher.finish());
        }
        hasher.update(&buffer[..count]);
    }
}

pub(crate) const HASH_BUFFER_BYTES: usize = 64 * 1024;
