pub mod confluence;
pub mod jira;
pub mod me;
pub mod provider;

use flow_like::flow::node::NodeEffect;

pub(crate) const READ_EFFECTS: &[NodeEffect] = &[
    NodeEffect::ReadsData,
    NodeEffect::UntrustedInput,
    NodeEffect::UsesCredentials,
];
pub(crate) const WRITE_EFFECTS: &[NodeEffect] =
    &[NodeEffect::WritesData, NodeEffect::UsesCredentials];
pub(crate) const PROVIDER_EFFECTS: &[NodeEffect] = &[NodeEffect::UsesCredentials];

// Re-export types for external use
pub use confluence::{
    ConfluenceContent, ConfluenceContentBody, ConfluencePage, ConfluenceSearchResult,
    ConfluenceSpace, ConfluenceUser,
};
pub use jira::{
    JiraComment, JiraIssue, JiraIssueType, JiraPriority, JiraProject, JiraSearchResult, JiraStatus,
    JiraTransition, JiraUser,
};
pub use me::AtlassianMe;
pub use provider::{ATLASSIAN_PROVIDER_ID, AtlassianProvider};
