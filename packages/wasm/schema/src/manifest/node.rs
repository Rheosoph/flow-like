/// `scores` is legacy: published packages may still carry it, nothing reads it.
pub type PackageNodeEntry = crate::package_node::PackageNodeMetadata<
    flow_like::flow::pin::Pin,
    crate::node_definition::WasmNodeScores,
    flow_like::flow::node::FnRefs,
    flow_like::flow::node::NodePermission,
>;
