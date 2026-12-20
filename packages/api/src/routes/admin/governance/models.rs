use super::{
    model::{DATA_CLASSES, ModelApproval, model_key},
    register::{self, Register, Registry, load_observations, load_usage, utc},
};
use crate::{
    audit::TxnAudit,
    audit_in,
    entity::{
        ai_act_model_observation, ai_act_model_registry, sea_orm_active_enums::AiGpaiPosture,
    },
    error::ApiError,
    middleware::jwt::AppUser,
    permission::global_permission::GlobalPermission,
    routes::admin::ai_act::{observation_registry_condition, posture_label},
    state::AppState,
};
use axum::{Extension, Json, extract::State};
use chrono::{DateTime, Utc};
use sea_orm::{ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use utoipa::ToSchema;

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GovModelProject {
    pub app_id: String,
    pub name: String,
    pub spend_30d_micros: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GovModel {
    pub key: String,
    pub provider: String,
    pub model_id: String,
    pub approval: ModelApproval,
    pub allowed_data: Option<Vec<String>>,
    pub posture: String,
    pub hosted: bool,
    pub open_licence: bool,
    pub systemic_risk: bool,
    pub note: Option<String>,
    pub in_registry: bool,
    pub projects: Vec<GovModelProject>,
    pub calls_30d: i64,
    pub spend_30d_micros: i64,
    pub last_seen_at: Option<String>,
    pub updated_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct GovModelList {
    pub items: Vec<GovModel>,
}

impl GovModel {
    fn blank(provider: &str, model_id: &str) -> Self {
        Self {
            key: format!("{provider}/{model_id}"),
            provider: provider.to_string(),
            model_id: model_id.to_string(),
            approval: ModelApproval::NeedsReview,
            allowed_data: None,
            posture: "UNKNOWN".to_string(),
            hosted: false,
            open_licence: false,
            systemic_risk: false,
            note: None,
            in_registry: false,
            projects: Vec::new(),
            calls_30d: 0,
            spend_30d_micros: 0,
            last_seen_at: None,
            updated_at: None,
        }
    }

    fn apply_registry(&mut self, row: &ai_act_model_registry::Model) {
        self.approval = ModelApproval::from_registry(row.approval.as_deref(), row.vetted);
        self.allowed_data = row.allowed_data.clone().map(|list| list.0);
        self.posture = posture_label(&row.posture).to_string();
        self.hosted = row.hosted;
        self.open_licence = row.open_licence;
        self.systemic_risk = row.systemic_risk;
        self.note = row.note.clone();
        self.in_registry = true;
        self.updated_at = Some(utc(row.updated_at).to_rfc3339());
    }
}

fn catalog_entry<'a>(
    models: &'a mut BTreeMap<(String, String), GovModel>,
    registry: &Registry,
    key: &(String, String),
) -> &'a mut GovModel {
    models.entry(key.clone()).or_insert_with(|| {
        let mut model = GovModel::blank(&key.0, &key.1);
        if let Some(row) = registry.find(&key.0, &key.1) {
            model.apply_registry(row);
        }
        model
    })
}

/// Registry rows, models seen on boards and models called in the last 30 days, merged.
pub async fn load_catalog(
    state: &AppState,
    register: &Register,
) -> Result<Vec<GovModel>, ApiError> {
    let now = Utc::now();
    let (registry, usage, observations) = flow_like_types::tokio::join!(
        Registry::load(&state.db),
        load_usage(&state.db, None, now),
        load_observations(&state.db, None),
    );
    let (registry, usage, observations) = (registry?, usage?, observations?);
    let names: HashMap<&str, &str> = register
        .projects
        .iter()
        .map(|p| (p.app_id.as_str(), p.name.as_str()))
        .collect();

    let mut models: BTreeMap<(String, String), GovModel> = BTreeMap::new();
    let mut spend: BTreeMap<(String, String), BTreeMap<String, i64>> = BTreeMap::new();
    let mut last_seen: HashMap<(String, String), DateTime<Utc>> = HashMap::new();
    for row in registry.rows() {
        let key = model_key(Some(&row.provider), &row.model_id);
        models
            .entry(key.clone())
            .or_insert_with(|| GovModel::blank(&key.0, &key.1))
            .apply_registry(row);
    }
    for observation in &observations {
        if observation.dynamic_selector {
            continue;
        }
        let key = registry.canonical(observation.provider.as_deref(), &observation.model_id);
        if key.1.is_empty() {
            continue;
        }
        let seen = utc(observation.last_seen_at);
        last_seen
            .entry(key.clone())
            .and_modify(|at| *at = (*at).max(seen))
            .or_insert(seen);
        catalog_entry(&mut models, &registry, &key);
        spend
            .entry(key)
            .or_default()
            .entry(observation.app_id.clone())
            .or_insert(0);
    }
    for row in &usage {
        let Some(app_id) = row.app_id.as_deref() else {
            continue;
        };
        let key = registry.canonical(row.provider.as_deref(), &row.model_id);
        if key.1.is_empty() {
            continue;
        }
        let model = catalog_entry(&mut models, &registry, &key);
        model.calls_30d += row.calls;
        model.spend_30d_micros += row.price;
        *spend
            .entry(key)
            .or_default()
            .entry(app_id.to_string())
            .or_insert(0) += row.price;
    }

    let mut items: Vec<GovModel> = models
        .into_iter()
        .map(|(key, mut model)| {
            model.last_seen_at = last_seen.get(&key).map(|at| at.to_rfc3339());
            let mut projects: Vec<GovModelProject> = spend
                .remove(&key)
                .unwrap_or_default()
                .into_iter()
                .map(|(app_id, spend_30d_micros)| GovModelProject {
                    name: names
                        .get(app_id.as_str())
                        .map_or_else(|| app_id.clone(), |n| n.to_string()),
                    app_id,
                    spend_30d_micros,
                })
                .collect();
            projects.sort_by(|a, b| {
                b.spend_30d_micros
                    .cmp(&a.spend_30d_micros)
                    .then(a.name.cmp(&b.name))
            });
            model.projects = projects;
            model
        })
        .collect();
    items.sort_by(|a, b| {
        b.spend_30d_micros
            .cmp(&a.spend_30d_micros)
            .then(b.projects.len().cmp(&a.projects.len()))
            .then(a.model_id.cmp(&b.model_id))
    });
    Ok(items)
}

#[utoipa::path(
    get,
    path = "/admin/governance/models",
    tag = "admin",
    description = "Every AI model projects use or the registry knows, with its approval, the data it may see, where it is used and what it cost in the last 30 days. Requires ReadPublishing permission.",
    responses(
        (status = 200, description = "Models", body = GovModelList),
        (status = 403, description = "Forbidden"),
    ),
    security(("bearer_auth" = []), ("api_key" = []))
)]
#[tracing::instrument(name = "GET /admin/governance/models", skip_all)]
pub async fn list_models(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
) -> Result<Json<GovModelList>, ApiError> {
    user.check_global_permission(&state, GlobalPermission::ReadPublishing)
        .await?;
    let register = register::load(&state).await?;
    Ok(Json(GovModelList {
        items: load_catalog(&state, &register).await?,
    }))
}

#[derive(Clone, Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GovModelBody {
    pub provider: String,
    pub model_id: String,
    /// approved, restricted or blocked.
    pub approval: String,
    /// Data classes the model may receive: public, internal, personal, sensitive.
    #[serde(default)]
    pub allowed_data: Vec<String>,
    pub note: Option<String>,
}

fn validate(body: &GovModelBody) -> Result<(String, Vec<String>), ApiError> {
    let approval = match body.approval.as_str() {
        "approved" | "restricted" | "blocked" => body.approval.clone(),
        other => {
            return Err(ApiError::bad_request(format!(
                "Unknown approval {other}; use approved, restricted or blocked"
            )));
        }
    };
    if let Some(unknown) = body
        .allowed_data
        .iter()
        .find(|class| !DATA_CLASSES.contains(&class.as_str()))
    {
        return Err(ApiError::bad_request(format!(
            "Unknown data class {unknown}; use public, internal, personal or sensitive"
        )));
    }
    let allowed = if approval == "blocked" {
        Vec::new()
    } else {
        DATA_CLASSES
            .iter()
            .filter(|class| body.allowed_data.iter().any(|c| c == *class))
            .map(|class| class.to_string())
            .collect()
    };
    Ok((approval, allowed))
}

#[utoipa::path(
    put,
    path = "/admin/governance/models",
    tag = "admin",
    description = "Approve, restrict or block a model and choose which data it may see. Projects that break the decision get an issue; a blocked model stops publishing. Requires WritePublishing permission.",
    request_body = GovModelBody,
    responses(
        (status = 200, description = "The model with its new approval", body = GovModel),
        (status = 400, description = "Unknown approval or data class"),
        (status = 403, description = "Forbidden"),
    ),
    security(("bearer_auth" = []), ("api_key" = []))
)]
#[tracing::instrument(name = "PUT /admin/governance/models", skip_all)]
pub async fn save_model(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Json(body): Json<GovModelBody>,
) -> Result<Json<GovModel>, ApiError> {
    user.check_global_permission(&state, GlobalPermission::WritePublishing)
        .await?;
    let (provider, model_id) = model_key(Some(&body.provider), &body.model_id);
    if model_id.is_empty() {
        return Err(ApiError::bad_request("modelId is required"));
    }
    let (approval, allowed) = validate(&body)?;
    let note = body
        .note
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_string);
    let now = Utc::now().fixed_offset();
    let audit = TxnAudit::resolve(&state, &user).await;
    let new_id = flow_like_types::create_id();
    let stored = state
        .transaction(|txn| {
            let provider = provider.clone();
            let model_id = model_id.clone();
            let approval = approval.clone();
            let allowed = allowed.clone();
            let note = note.clone();
            let new_id = new_id.clone();
            let audit = audit.clone();
            Box::pin(async move {
                let existing = ai_act_model_registry::Entity::find()
                    .filter(ai_act_model_registry::Column::Provider.eq(&provider))
                    .filter(ai_act_model_registry::Column::ModelId.eq(&model_id))
                    .one(txn)
                    .await?;
                let stored = match existing {
                    Some(row) => {
                        let mut active: ai_act_model_registry::ActiveModel = row.into();
                        active.approval = Set(Some(approval.clone()));
                        active.allowed_data = Set(Some(allowed.clone().into()));
                        active.vetted = Set(true);
                        active.note = Set(note);
                        active.updated_at = Set(now);
                        active.update(txn).await?
                    }
                    None => {
                        ai_act_model_registry::ActiveModel {
                            id: Set(new_id),
                            provider: Set(provider.clone()),
                            model_id: Set(model_id.clone()),
                            posture: Set(AiGpaiPosture::Unknown),
                            hosted: Set(false),
                            open_licence: Set(false),
                            systemic_risk: Set(false),
                            vetted: Set(true),
                            note: Set(note),
                            approval: Set(Some(approval.clone())),
                            allowed_data: Set(Some(allowed.clone().into())),
                            created_at: Set(now),
                            updated_at: Set(now),
                        }
                        .insert(txn)
                        .await?
                    }
                };
                ai_act_model_observation::Entity::update_many()
                    .filter(observation_registry_condition(
                        &stored.provider,
                        &stored.model_id,
                    ))
                    .set(ai_act_model_observation::ActiveModel {
                        vetted: Set(true),
                        ..Default::default()
                    })
                    .exec(txn)
                    .await?;
                audit_in!(
                    txn,
                    audit,
                    "admin.model.approval",
                    "ai_act_model_registry",
                    stored.id,
                    json!({
                        "provider": provider,
                        "model": model_id,
                        "approval": approval,
                        "allowedData": allowed,
                    })
                )?;
                Ok::<_, ApiError>(stored)
            })
        })
        .await?;
    register::invalidate(&state).await;
    let register = register::load(&state).await?;
    let model = load_catalog(&state, &register)
        .await?
        .into_iter()
        .find(|m| m.provider == provider && m.model_id == model_id)
        .unwrap_or_else(|| {
            let mut model = GovModel::blank(&provider, &model_id);
            model.apply_registry(&stored);
            model
        });
    Ok(Json(model))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(approval: &str, data: &[&str]) -> GovModelBody {
        GovModelBody {
            provider: "openai".into(),
            model_id: "gpt-4o".into(),
            approval: approval.into(),
            allowed_data: data.iter().map(|d| d.to_string()).collect(),
            note: None,
        }
    }

    #[test]
    fn data_classes_are_kept_in_canonical_order() {
        let (_, allowed) = validate(&body("restricted", &["personal", "public"])).unwrap();
        assert_eq!(allowed, vec!["public", "personal"]);
    }

    #[test]
    fn a_blocked_model_may_see_nothing() {
        let (_, allowed) = validate(&body("blocked", &["public"])).unwrap();
        assert!(allowed.is_empty());
    }

    #[test]
    fn unknown_values_are_refused() {
        assert!(validate(&body("maybe", &[])).is_err());
        assert!(validate(&body("approved", &["secret"])).is_err());
    }
}
