//! Board governance: what a board does with data, judged against the context it runs in.
//!
//! Two stages. [`extract_flow_facts`] reads only the board and the catalog's declared
//! [`NodeEffect`](crate::flow::node::NodeEffect)s and is stored on save. [`assess`] applies the
//! rules to stored facts plus live context (model approvals, data classes, risk class, runs,
//! accepted findings, policy), so a context change never needs the board re-read.

pub mod effects;
pub mod entry;
pub mod facts;
pub mod model;
pub mod rules;
#[cfg(test)]
mod tests;

pub use effects::{
    EffectCatalog, EffectSource, LayeredCatalog, ResolvedEffects, catalog_effects,
    category_default, declared_effects, resolve_effects,
};
pub use entry::{EntryEffects, READ_ONLY_EFFECTS, entry_effects, layer_inside};
pub use facts::extract_flow_facts;
pub use model::*;
pub use rules::{RULES, RuleDef, assess, fingerprint, model_key, rule_def};
