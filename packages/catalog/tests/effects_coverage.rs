//! Governance reads every board finding from node effects. A node with exec pins whose effects
//! nobody declared becomes an `unknown_effects` finding on every board that uses it, so the
//! native catalog must resolve every impure node: an explicit `set_effects` in `get_node()`, or a
//! category default in `flow::assessment::effects`.

use flow_like::flow::{
    assessment::{EffectSource, declared_effects},
    node::NodeEffect,
};
use flow_like_catalog::CatalogBuilder;

#[test]
fn every_impure_catalog_node_has_known_effects() {
    let mut unknown: Vec<String> = CatalogBuilder::new()
        .build()
        .into_iter()
        .map(|logic| logic.get_node())
        .filter(|node| declared_effects(node).source == EffectSource::Unknown)
        .map(|node| format!("{} ({})", node.name, node.category))
        .collect();
    unknown.sort();
    unknown.dedup();
    assert!(
        unknown.is_empty(),
        "{} node(s) have exec pins but neither `set_effects` nor a category default in \
         flow::assessment::effects::CATEGORY_DEFAULTS:\n{}",
        unknown.len(),
        unknown.join("\n")
    );
}

#[test]
fn human_approval_nodes_can_hold_the_flow() {
    let invalid: Vec<String> = CatalogBuilder::new()
        .build()
        .into_iter()
        .map(|logic| logic.get_node())
        .filter(|node| {
            declared_effects(node).has(NodeEffect::HumanApproval)
                && !flow_like::flow::assessment::effects::has_exec_pins(node)
        })
        .map(|node| node.name)
        .collect();
    assert!(
        invalid.is_empty(),
        "approval needs exec pins to gate anything: {invalid:?}"
    );
}
