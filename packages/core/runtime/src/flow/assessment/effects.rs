use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::flow::{
    node::{Node, NodeEffect, NodePermission},
    variable::VariableType,
};

use NodeEffect::{
    ControlsSystem as CS, HumanApproval as HA, MasksPersonalData as MP, ModelCall as MC,
    NetworkEgress as NE, ReadsData as RD, SendsMessage as SM, UntrustedInput as UI,
    UsesCredentials as UC, WritesData as WD,
};

/// The catalog's own node definitions, looked up by node type. Effects are only ever read from
/// here: a placed node's copy came through the client and is not trusted.
pub trait EffectCatalog {
    fn catalog_node(&self, name: &str) -> Option<&Node>;
}

impl EffectCatalog for HashMap<String, Node> {
    fn catalog_node(&self, name: &str) -> Option<&Node> {
        self.get(name)
    }
}

impl EffectCatalog for BTreeMap<String, Node> {
    fn catalog_node(&self, name: &str) -> Option<&Node> {
        self.get(name)
    }
}

#[cfg(feature = "flow-metadata")]
impl EffectCatalog for crate::state::FlowNodeRegistryInner {
    fn catalog_node(&self, name: &str) -> Option<&Node> {
        self.registry.get(name).map(|(node, _)| node)
    }
}

/// Chains two catalogs: the first wins. Used for an app's WASM nodes over the built-in catalog.
pub struct LayeredCatalog<'a>(pub &'a dyn EffectCatalog, pub &'a dyn EffectCatalog);

impl EffectCatalog for LayeredCatalog<'_> {
    fn catalog_node(&self, name: &str) -> Option<&Node> {
        self.0
            .catalog_node(name)
            .or_else(|| self.1.catalog_node(name))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectSource {
    /// The node type declares its effects.
    Declared,
    /// The node type's category has a default.
    Category,
    /// Derived from the permissions a WASM node was granted.
    Wasm,
    /// No exec pins: the node computes values and nothing else.
    Pure,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedEffects {
    pub effects: BTreeSet<NodeEffect>,
    pub source: EffectSource,
}

impl ResolvedEffects {
    pub fn is_known(&self) -> bool {
        self.source != EffectSource::Unknown
    }

    pub fn has(&self, effect: NodeEffect) -> bool {
        self.effects.contains(&effect)
    }
}

const SAAS: &[NodeEffect] = &[RD, WD, UI, UC];
const MAIL_SAAS: &[NodeEffect] = &[SM, RD, UI, UC];
const CHANNEL: &[NodeEffect] = &[SM, UI, UC];
const SOCKET: &[NodeEffect] = &[NE, UI];
const NONE: &[NodeEffect] = &[];

/// Defaults for impure nodes that declare nothing, by category. The longest matching prefix wins;
/// a prefix matches whole segments only. Over-approximate here and let a node narrow its own
/// effects with `set_effects`.
const CATEGORY_DEFAULTS: &[(&str, &[NodeEffect])] = &[
    ("AI/Agents", &[MC]),
    ("AI/Agents/Builder", NONE),
    ("AI/Decisions", NONE),
    ("AI/Embedding", &[MC]),
    ("AI/Generative", &[MC]),
    ("AI/Generative/Audio/Options", NONE),
    ("AI/Generative/History", NONE),
    ("AI/Generative/Image/Options", NONE),
    ("AI/Generative/Preferences", NONE),
    ("AI/Generative/Provider", NONE),
    ("AI/Generative/Response", NONE),
    ("AI/Generative/Video/Options", NONE),
    ("AI/Generative/Video/Provider", NONE),
    ("AI/GitHub/Copilot", &[MC, UC]),
    ("AI/GitHub/Copilot/Client", &[UC]),
    ("AI/GitHub/Copilot/Session", &[UC]),
    ("AI/ML", NONE),
    ("AI/Memory", &[MC, RD, WD]),
    ("AI/Preprocessing", NONE),
    ("AI/Processing", &[MC]),
    ("Audio", NONE),
    ("Automation", &[CS]),
    ("Automation/Browser", &[CS, UI]),
    ("Automation/Computer", &[CS, UI]),
    ("Automation/Fingerprint", NONE),
    ("Automation/LLM", &[MC, UI]),
    ("Automation/RPA", &[CS]),
    ("Automation/Selector", NONE),
    ("Automation/Vision", &[UI]),
    ("Bit", NONE),
    ("Bots", &[MC]),
    ("Control", NONE),
    ("Data Studio", &[RD, WD]),
    ("Data Studio/Remote Actions", &[RD, WD, UC]),
    ("Data Studio/Remote Objects", &[RD, UC]),
    ("Data/Atlassian", SAAS),
    ("Data/Cache", NONE),
    ("Data/DataFusion", &[RD]),
    ("Data/DataFusion/Databases", &[RD, UC]),
    ("Data/DataFusion/Lakes", &[RD]),
    ("Data/DataFusion/Tools", &[RD]),
    ("Data/Database", &[RD]),
    ("Data/Database/Delete", &[WD]),
    ("Data/Database/Graph", &[RD, WD]),
    ("Data/Database/Graph/Meta", &[RD]),
    ("Data/Database/Graph/Query", &[RD]),
    ("Data/Database/Insert", &[WD]),
    ("Data/Database/Optimization", &[WD]),
    ("Data/Database/Schema", &[WD]),
    ("Data/Database/Update", &[WD]),
    ("Data/Databricks", SAAS),
    ("Data/Excel", &[RD, WD]),
    ("Data/Files", &[RD, WD]),
    ("Data/Files/External", &[UC]),
    ("Data/Files/Path", NONE),
    ("Data/GitHub", SAAS),
    ("Data/GitHub/Repository", &[RD, WD]),
    ("Data/Google", SAAS),
    ("Data/Google/Gmail", MAIL_SAAS),
    ("Data/LinkedIn", &[SM, RD, UC]),
    ("Data/Microsoft", SAAS),
    ("Data/Microsoft/Copilot", &[MC, RD, UI, UC]),
    ("Data/Microsoft/Outlook", MAIL_SAAS),
    ("Data/Microsoft/Teams", MAIL_SAAS),
    ("Data/Notion", SAAS),
    ("Data/Providers", &[UC]),
    ("Data/QR", &[WD]),
    ("Data/TDMS", &[RD]),
    ("Diagnostics", NONE),
    ("Discord", CHANNEL),
    ("Document", &[RD, WD]),
    ("Email", &[SM]),
    ("Email/Access", NONE),
    ("Email/IMAP", &[RD, WD, UI, UC]),
    ("Email/SMTP", &[SM, UC]),
    ("Events", &[UI]),
    ("Events/Chat/Interaction", &[HA, UI]),
    ("Events/Generic", NONE),
    ("Events/HTTP", NONE),
    ("Events/Remote", &[NE, UI, UC]),
    ("Events/Widget", &[UI]),
    ("Image", NONE),
    ("Image/Content", &[RD, WD]),
    ("Logging", NONE),
    ("Math", NONE),
    ("Notifications", &[SM]),
    ("Payments", &[WD, UC]),
    ("Processing", NONE),
    ("Processing/Privacy", &[MP]),
    ("Realtime", &[SM]),
    ("Streaming", NONE),
    ("Structs", NONE),
    ("Subtitles", NONE),
    ("Telegram", CHANNEL),
    ("Test", NONE),
    ("Tests", NONE),
    ("UI", NONE),
    ("UI/Data", &[UI]),
    ("UI/Elements/Files", &[UI]),
    ("Utils", NONE),
    ("Variable", NONE),
    ("Video", NONE),
    ("Web", SOCKET),
    ("Web/API/Response", NONE),
    ("Web/Auth", &[UC]),
    ("Web/Camera", &[UI]),
    ("Web/Geo", SOCKET),
    ("Web/Geo/Location", &[RD]),
    ("Web/MCP", &[UI]),
    ("Web/REST", &[UI]),
    ("Web/Services", NONE),
    ("Web/TLS", &[UC]),
    ("test", NONE),
];

fn segment_prefix(category: &str, prefix: &str) -> bool {
    category == prefix
        || category
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// The default effects of an impure node in `category`, `None` when no prefix matches.
pub fn category_default(category: &str) -> Option<&'static [NodeEffect]> {
    CATEGORY_DEFAULTS
        .iter()
        .filter(|(prefix, _)| segment_prefix(category, prefix))
        .max_by_key(|(prefix, _)| prefix.len())
        .map(|(_, effects)| *effects)
}

pub fn wasm_effects(permissions: &[NodePermission]) -> BTreeSet<NodeEffect> {
    let mut effects = BTreeSet::new();
    for permission in permissions {
        match permission {
            NodePermission::NetworkHttp
            | NodePermission::NetworkWebsocket
            | NodePermission::NetworkTcp
            | NodePermission::NetworkUdp => {
                effects.insert(NE);
                effects.insert(UI);
            }
            NodePermission::StorageRead | NodePermission::DatabaseRead => {
                effects.insert(RD);
            }
            NodePermission::StorageWrite | NodePermission::DatabaseWrite => {
                effects.insert(WD);
            }
            NodePermission::Models => {
                effects.insert(MC);
            }
            NodePermission::OAuth => {
                effects.insert(UC);
            }
            NodePermission::NetworkDns
            | NodePermission::Variables
            | NodePermission::Cache
            | NodePermission::Streaming
            | NodePermission::A2ui
            | NodePermission::Functions => {}
        }
    }
    effects
}

pub fn has_exec_pins(node: &Node) -> bool {
    node.pins
        .values()
        .any(|pin| pin.data_type == VariableType::Execution)
}

/// Effects of a catalog node definition on its own.
pub fn declared_effects(definition: &Node) -> ResolvedEffects {
    if let Some(effects) = &definition.effects {
        return ResolvedEffects {
            effects: effects.iter().copied().collect(),
            source: EffectSource::Declared,
        };
    }
    if !has_exec_pins(definition) {
        return ResolvedEffects {
            effects: BTreeSet::new(),
            source: EffectSource::Pure,
        };
    }
    match category_default(&definition.category) {
        Some(effects) => ResolvedEffects {
            effects: effects.iter().copied().collect(),
            source: EffectSource::Category,
        },
        None => ResolvedEffects {
            effects: BTreeSet::new(),
            source: EffectSource::Unknown,
        },
    }
}

/// Effects a catalog entry carries for the editor: declared, its category's default or, for a
/// WASM node, its permissions. `None` for pure nodes and nodes whose effects are unknown.
pub fn catalog_effects(definition: &Node) -> Option<Vec<NodeEffect>> {
    let resolved = match &definition.wasm {
        Some(wasm) => ResolvedEffects {
            effects: wasm_effects(&wasm.permissions),
            source: EffectSource::Wasm,
        },
        None => declared_effects(definition),
    };
    match resolved.source {
        EffectSource::Declared | EffectSource::Category | EffectSource::Wasm => {
            Some(resolved.effects.into_iter().collect())
        }
        EffectSource::Pure | EffectSource::Unknown => None,
    }
}

/// Effects of a node placed on a board. WASM nodes are derived from their granted permissions,
/// which the server stamps on placement. A node type the catalog does not know is unknown unless
/// it has no exec pins.
pub fn resolve_effects(node: &Node, catalog: &dyn EffectCatalog) -> ResolvedEffects {
    if node.name == "reroute" {
        return ResolvedEffects {
            effects: BTreeSet::new(),
            source: EffectSource::Pure,
        };
    }
    if let Some(wasm) = &node.wasm {
        return ResolvedEffects {
            effects: wasm_effects(&wasm.permissions),
            source: EffectSource::Wasm,
        };
    }
    if let Some(definition) = catalog.catalog_node(&node.name) {
        return declared_effects(definition);
    }
    ResolvedEffects {
        effects: BTreeSet::new(),
        source: if has_exec_pins(node) {
            EffectSource::Unknown
        } else {
            EffectSource::Pure
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn longest_whole_segment_prefix_wins() {
        assert_eq!(category_default("Data/Database/Insert"), Some(&[WD][..]));
        assert_eq!(
            category_default("Data/Database/Graph/Write"),
            Some(&[RD, WD][..])
        );
        assert_eq!(category_default("Data/Google/Gmail"), Some(MAIL_SAAS));
        assert_eq!(category_default("Data/Googled"), None);
        assert_eq!(
            category_default("Events/Chat/Interaction"),
            Some(&[HA, UI][..])
        );
        assert_eq!(category_default("Somewhere/New"), None);
    }

    #[test]
    fn categories_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for (prefix, _) in CATEGORY_DEFAULTS {
            assert!(seen.insert(*prefix), "duplicate category default {prefix}");
        }
    }

    #[test]
    fn wasm_network_is_egress_and_untrusted() {
        let effects = wasm_effects(&[NodePermission::NetworkHttp, NodePermission::Models]);
        assert!(effects.contains(&NE) && effects.contains(&UI) && effects.contains(&MC));
        assert!(wasm_effects(&[NodePermission::Variables]).is_empty());
    }
}
