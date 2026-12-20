pub mod calendar;
pub mod copilot;
pub mod copilot_studio;
pub mod excel;
pub mod graph;
pub mod onedrive;
pub mod onenote;
pub mod outlook;
pub mod planner;
pub mod provider;
pub mod sharepoint;
pub mod teams;
pub mod todo;
pub mod workiq;

use flow_like::flow::node::NodeEffect;

pub(crate) const READ_EFFECTS: &[NodeEffect] = &[
    NodeEffect::ReadsData,
    NodeEffect::UntrustedInput,
    NodeEffect::UsesCredentials,
];
pub(crate) const WRITE_EFFECTS: &[NodeEffect] =
    &[NodeEffect::WritesData, NodeEffect::UsesCredentials];
pub(crate) const MODEL_READ_EFFECTS: &[NodeEffect] = &[
    NodeEffect::ModelCall,
    NodeEffect::ReadsData,
    NodeEffect::UntrustedInput,
    NodeEffect::UsesCredentials,
];
pub(crate) const AGENT_EFFECTS: &[NodeEffect] = &[
    NodeEffect::ModelCall,
    NodeEffect::UntrustedInput,
    NodeEffect::UsesCredentials,
];
pub(crate) const SEND_EFFECTS: &[NodeEffect] =
    &[NodeEffect::SendsMessage, NodeEffect::UsesCredentials];
pub(crate) const EVENT_INVITE_EFFECTS: &[NodeEffect] = &[
    NodeEffect::WritesData,
    NodeEffect::SendsMessage,
    NodeEffect::UsesCredentials,
];

// Re-export types for external use
pub use calendar::{Calendar, CalendarEvent, MeetingTimeSuggestion};
pub use copilot::{
    ActionItem, CopilotInteraction, GraphSearchHit, GraphSearchResource, MeetingInsight,
    MeetingNote,
};
pub use copilot_studio::{CopilotStudioAgent, CopilotStudioProvider};
pub use excel::ExcelWorksheet;
pub use onedrive::{OneDriveItem, OneDriveParentReference};
pub use onenote::{OneNoteNotebook, OneNotePage, OneNoteSection};
pub use outlook::{OutlookCalendarEvent, OutlookContact, OutlookMailFolder, OutlookMessage};
pub use planner::{PlannerBucket, PlannerPlan, PlannerTask};
pub use provider::MicrosoftGraphProvider;
pub use sharepoint::{
    SharePointDrive, SharePointDriveItem, SharePointList, SharePointListItem, SharePointSite,
};
pub use teams::{Channel, ChatMessage, Team};
pub use todo::{TodoTask, TodoTaskList};
pub use workiq::WorkIqProvider;
