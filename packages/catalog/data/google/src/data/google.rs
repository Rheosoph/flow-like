pub mod calendar;
pub mod docs;
pub mod drive_ops;
pub mod forms;
pub mod gmail;
pub mod list_files;
pub mod meet;
pub mod provider;
pub mod read_file;
pub mod sheets;
pub mod slides;
pub mod youtube;

use flow_like::flow::node::NodeEffect;

pub(crate) const READ_EFFECTS: &[NodeEffect] = &[
    NodeEffect::ReadsData,
    NodeEffect::UntrustedInput,
    NodeEffect::UsesCredentials,
];
pub(crate) const WRITE_EFFECTS: &[NodeEffect] =
    &[NodeEffect::WritesData, NodeEffect::UsesCredentials];
