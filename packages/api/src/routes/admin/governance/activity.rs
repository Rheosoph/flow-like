use super::register::{display_name, load_names, load_users};
use crate::{
    audit::PLATFORM_CHAIN, entity::audit_record, error::ApiError, middleware::jwt::AppUser,
    permission::global_permission::GlobalPermission, state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Query, State},
};
use chrono::DateTime;
use sea_orm::{ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use utoipa::{IntoParams, ToSchema};

const PAGE_SIZE: u64 = 50;
const DECISION: &str = "admin.governance.decision";
const PUBLICATION_REVIEW: &str = "admin.publication.review";
const MODEL_ACTIONS: [&str; 2] = ["admin.model.approval", "admin.model.upsert"];
const OTHER_ACTIONS: [&str; 2] = [
    "admin.package.review",
    super::interface_approval::AUDIT_ACTION,
];
/// A publication review written by the same decision lands within this many milliseconds.
const SAME_DECISION_MS: i64 = 60_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ActivityCategory {
    Decisions,
    Models,
    Assessments,
    Publishing,
    Other,
}

impl ActivityCategory {
    fn of(action: &str, resource_type: &str) -> Self {
        match action {
            DECISION if resource_type == "assessment" => ActivityCategory::Assessments,
            DECISION => ActivityCategory::Decisions,
            PUBLICATION_REVIEW => ActivityCategory::Publishing,
            action if MODEL_ACTIONS.contains(&action) => ActivityCategory::Models,
            _ => ActivityCategory::Other,
        }
    }

    fn condition(self) -> Condition {
        let action = audit_record::Column::Action;
        let resource_type = audit_record::Column::ResourceType;
        match self {
            ActivityCategory::Assessments => Condition::all()
                .add(action.eq(DECISION))
                .add(resource_type.eq("assessment")),
            ActivityCategory::Decisions => Condition::all()
                .add(action.eq(DECISION))
                .add(resource_type.ne("assessment")),
            ActivityCategory::Publishing => Condition::all().add(action.eq(PUBLICATION_REVIEW)),
            ActivityCategory::Models => Condition::all().add(action.is_in(MODEL_ACTIONS)),
            ActivityCategory::Other => Condition::all().add(action.is_in(OTHER_ACTIONS)),
        }
    }

    fn any() -> Condition {
        let mut actions = vec![DECISION, PUBLICATION_REVIEW];
        actions.extend(MODEL_ACTIONS);
        actions.extend(OTHER_ACTIONS);
        Condition::all().add(audit_record::Column::Action.is_in(actions))
    }
}

#[derive(Clone, Debug, Deserialize, IntoParams)]
pub struct ActivityQuery {
    /// decisions, models, assessments, publishing or other; everything when omitted.
    pub category: Option<ActivityCategory>,
    /// The previous page's `nextCursor`.
    pub cursor: Option<String>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ActivityEntry {
    pub id: String,
    pub at: String,
    pub action: String,
    pub category: ActivityCategory,
    pub actor_name: Option<String>,
    pub resource_type: String,
    pub resource_id: String,
    pub app_id: Option<String>,
    pub app_name: Option<String>,
    #[schema(value_type = Option<Object>)]
    pub details: Option<Value>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ActivityList {
    /// Newest first.
    pub items: Vec<ActivityEntry>,
    pub next_cursor: Option<String>,
}

fn parse_cursor(cursor: &str) -> Result<(i64, String), ApiError> {
    cursor
        .split_once(':')
        .and_then(|(ms, id)| Some((ms.parse::<i64>().ok()?, id.to_string())))
        .filter(|(_, id)| !id.is_empty())
        .ok_or_else(|| ApiError::bad_request(format!("Invalid activity cursor {cursor}")))
}

/// The user id inside an audit actor id (`method:sub:method_id`).
fn actor_user_id(actor_id: &str) -> Option<&str> {
    let (_, rest) = actor_id.split_once(':')?;
    let (sub, _) = rest.rsplit_once(':')?;
    (!sub.is_empty() && !sub.contains(':')).then_some(sub)
}

fn detail_str(details: Option<&Value>, key: &str) -> Option<String> {
    details?
        .get(key)?
        .as_str()
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}

/// A governance decision on a publication request also writes the request's own review
/// record; the feed shows the decision once.
fn drop_doubles(records: Vec<audit_record::Model>) -> Vec<audit_record::Model> {
    let decisions: Vec<(String, i64)> = records
        .iter()
        .filter(|r| r.action == DECISION)
        .map(|r| (r.resource_id.clone(), r.timestamp.timestamp_millis()))
        .collect();
    records
        .into_iter()
        .filter(|r| {
            r.action != PUBLICATION_REVIEW
                || !decisions.iter().any(|(id, at)| {
                    *id == r.resource_id
                        && (at - r.timestamp.timestamp_millis()).abs() <= SAME_DECISION_MS
                })
        })
        .collect()
}

#[utoipa::path(
    get,
    path = "/admin/governance/activity",
    tag = "admin",
    description = "Governance decisions, publication reviews and model approvals from the audit log, newest first. Requires ReadPublishing permission.",
    params(ActivityQuery),
    responses(
        (status = 200, description = "One page of governance activity", body = ActivityList),
        (status = 400, description = "Invalid cursor"),
        (status = 403, description = "Forbidden"),
    ),
    security(("bearer_auth" = []), ("api_key" = []))
)]
#[tracing::instrument(name = "GET /admin/governance/activity", skip_all)]
pub async fn list_activity(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Query(query): Query<ActivityQuery>,
) -> Result<Json<ActivityList>, ApiError> {
    user.check_global_permission(&state, GlobalPermission::ReadPublishing)
        .await?;
    let mut select = audit_record::Entity::find()
        .filter(audit_record::Column::ChainId.eq(PLATFORM_CHAIN))
        .filter(
            query
                .category
                .map_or_else(ActivityCategory::any, ActivityCategory::condition),
        );
    if let Some(cursor) = query.cursor.as_deref().filter(|c| !c.is_empty()) {
        let (before_ms, before_id) = parse_cursor(cursor)?;
        let before = DateTime::from_timestamp_millis(before_ms)
            .ok_or_else(|| {
                ApiError::bad_request(format!("Activity cursor {cursor} is out of range"))
            })?
            .fixed_offset();
        select = select.filter(
            Condition::any()
                .add(audit_record::Column::Timestamp.lt(before))
                .add(
                    Condition::all()
                        .add(audit_record::Column::Timestamp.eq(before))
                        .add(audit_record::Column::Id.lt(before_id)),
                ),
        );
    }
    let mut records = select
        .order_by_desc(audit_record::Column::Timestamp)
        .order_by_desc(audit_record::Column::Id)
        .limit(PAGE_SIZE + 1)
        .all(&state.db)
        .await?;
    let next_cursor = if records.len() as u64 > PAGE_SIZE {
        records.truncate(PAGE_SIZE as usize);
        records
            .last()
            .map(|r| format!("{}:{}", r.timestamp.timestamp_millis(), r.id))
    } else {
        None
    };
    let records = drop_doubles(records);

    let app_ids: Vec<String> = records
        .iter()
        .filter_map(|r| detail_str(r.details.as_ref(), "app_id"))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let actor_ids: Vec<String> = records
        .iter()
        .filter_map(|r| actor_user_id(&r.actor_id).map(str::to_string))
        .collect();
    let (names, users) = flow_like_types::tokio::join!(
        load_names(&state.db, Some(&app_ids)),
        load_users(&state.db, actor_ids),
    );
    let (names, users) = (names?, users?);
    let actor_names: HashMap<&str, String> = users
        .iter()
        .filter_map(|(id, u)| Some((id.as_str(), display_name(u)?)))
        .collect();

    let items = records
        .into_iter()
        .map(|record| {
            let app_id = detail_str(record.details.as_ref(), "app_id");
            ActivityEntry {
                id: record.id,
                at: record.timestamp.to_rfc3339(),
                category: ActivityCategory::of(&record.action, &record.resource_type),
                actor_name: actor_user_id(&record.actor_id)
                    .and_then(|id| actor_names.get(id).cloned()),
                app_name: app_id
                    .as_ref()
                    .and_then(|id| names.get(id).map(|(name, _)| name.clone())),
                app_id,
                action: record.action,
                resource_type: record.resource_type,
                resource_id: record.resource_id,
                details: record.details,
            }
        })
        .collect();
    Ok(Json(ActivityList { items, next_cursor }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actor_ids_yield_the_user() {
        assert_eq!(actor_user_id("openid:user_1:"), Some("user_1"));
        assert_eq!(actor_user_id("pat:user_1:pat_9"), Some("user_1"));
        assert_eq!(actor_user_id("api_key:app:abc:key"), None);
        assert_eq!(actor_user_id("garbage"), None);
    }

    #[test]
    fn cursors_round_trip() {
        assert_eq!(parse_cursor("1700:abc").unwrap(), (1700, "abc".to_string()));
        assert!(parse_cursor("abc").is_err());
        assert!(parse_cursor("12:").is_err());
    }

    #[test]
    fn decisions_split_by_resource() {
        assert_eq!(
            ActivityCategory::of(DECISION, "assessment"),
            ActivityCategory::Assessments
        );
        assert_eq!(
            ActivityCategory::of(DECISION, "publication"),
            ActivityCategory::Decisions
        );
        assert_eq!(
            ActivityCategory::of("admin.model.approval", "ai_act_model_registry"),
            ActivityCategory::Models
        );
    }
}
