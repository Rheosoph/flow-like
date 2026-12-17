//! Board governance on the API: facts extracted with the app's catalog on save, assessed on read
//! against the app's context (model registry, AI Act answers, accepted findings, platform policy,
//! recent runs).

use crate::{
    ensure_permission,
    entity::{
        ai_act_assessment, governance_finding_acceptance, sea_orm_active_enums::AiRiskCategory,
    },
    error::ApiError,
    middleware::jwt::AppUser,
    permission::role_permission::RolePermissions,
    routes::{
        admin::governance::{model::ModelApproval as RegistryApproval, register::Registry},
        app::{
            ai_act::questionnaire::{answer_yes, keys},
            wasm_catalog::app_wasm_nodes_cached,
        },
    },
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, State},
};
use chrono::{DateTime, Duration, Utc};
use flow_like::flow::{
    assessment::{
        Acceptance, AcceptanceKind, AssessmentContext, AssessmentPolicy, BoardAssessment,
        DataClass, EffectCatalog, EntryEffects, FACTS_VERSION, FlowFacts, LayeredCatalog,
        ModelApproval, ModelFacts, ModelRef, RunStats, assess, entry_effects, extract_flow_facts,
        model_key, rule_def,
    },
    board::Board,
    node::Node,
};
use futures::{StreamExt, stream};
use sea_orm::{
    ColumnTrait, ConnectionTrait, DatabaseConnection, DbBackend, EntityTrait, FromQueryResult,
    QueryFilter, QueryOrder, Statement,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};

pub const POLICY_ID: &str = "default";
pub const RUN_WINDOW_DAYS: i64 = 30;
const POLICY_CACHE_KEY: &str = "governance:assessment-policy";
const RUNS_CACHE_PREFIX: &str = "governance:board-runs:";
const REEXTRACT_CONCURRENCY: usize = 4;
const MAX_REASON_CHARS: usize = 2000;

struct CatalogIndex<'a>(HashMap<&'a str, &'a Node>);

impl<'a> CatalogIndex<'a> {
    fn new(nodes: &'a [Node]) -> Self {
        Self(
            nodes
                .iter()
                .map(|node| (node.name.as_str(), node))
                .collect(),
        )
    }
}

impl EffectCatalog for CatalogIndex<'_> {
    fn catalog_node(&self, name: &str) -> Option<&Node> {
        self.0.get(name).copied()
    }
}

/// The app's WASM node definitions; an unreadable package set leaves its nodes unknown.
pub async fn app_wasm_nodes(state: &AppState, app_id: &str) -> Vec<Node> {
    match app_wasm_nodes_cached(state, app_id).await {
        Ok(catalog) => catalog.nodes.clone(),
        Err(error) => {
            tracing::warn!(%app_id, ?error, "board facts: app WASM catalog unavailable");
            Vec::new()
        }
    }
}

/// [`extract_board_facts`] with the app's WASM nodes already loaded.
pub fn facts_with(state: &AppState, wasm_nodes: &[Node], board: &Board) -> FlowFacts {
    let wasm = CatalogIndex::new(wasm_nodes);
    extract_flow_facts(board, &LayeredCatalog(&wasm, state.registry.as_ref()))
}

/// What a run started at `entry` can do, resolved like [`facts_with`]. `None` when `entry` is not
/// a node of the board.
pub fn entry_effects_with(
    state: &AppState,
    wasm_nodes: &[Node],
    board: &Board,
    entry: &str,
) -> Option<EntryEffects> {
    let wasm = CatalogIndex::new(wasm_nodes);
    entry_effects(
        board,
        &LayeredCatalog(&wasm, state.registry.as_ref()),
        entry,
    )
}

/// What the board does with data, resolved against the built-in catalog and the app's WASM nodes.
pub async fn extract_board_facts(state: &AppState, app_id: &str, board: &Board) -> FlowFacts {
    let wasm_nodes = app_wasm_nodes(state, app_id).await;
    facts_with(state, &wasm_nodes, board)
}

/// Stored facts when they were extracted with the current [`FACTS_VERSION`] or later.
pub fn stored_facts(facts: Option<&serde_json::Value>, version: Option<i32>) -> Option<FlowFacts> {
    if version.is_none_or(|version| version < FACTS_VERSION as i32) {
        return None;
    }
    FlowFacts::deserialize(facts?).ok()
}

/// A board's stored facts as the summary row holds them.
pub struct StoredFacts {
    pub board_id: String,
    pub facts: Option<serde_json::Value>,
    pub facts_version: Option<i32>,
}

/// Facts for these boards. Missing or outdated facts are re-extracted from the board and written
/// back with its summary; a board that cannot be loaded is left out.
pub async fn current_facts(
    state: &AppState,
    app_id: &str,
    rows: Vec<StoredFacts>,
) -> HashMap<String, FlowFacts> {
    let mut current = HashMap::with_capacity(rows.len());
    let mut stale = Vec::new();
    for row in rows {
        match stored_facts(row.facts.as_ref(), row.facts_version) {
            Some(facts) => {
                current.insert(row.board_id, facts);
            }
            None => stale.push(row.board_id),
        }
    }
    if stale.is_empty() {
        return current;
    }
    let wasm_nodes = app_wasm_nodes(state, app_id).await;
    let wasm_nodes = &wasm_nodes;
    let refreshed: Vec<(String, FlowFacts)> = stream::iter(stale)
        .map(|board_id| async move {
            let cached = match state
                .master_board_shared(app_id, &board_id, state, None)
                .await
            {
                Ok(cached) => cached,
                Err(error) => {
                    tracing::warn!(%app_id, %board_id, ?error, "board facts: board unavailable");
                    return None;
                }
            };
            let facts = facts_with(state, wasm_nodes, &cached.board);
            if let Err(error) = super::summary_row::persist_board_summary_with(
                &state.db,
                app_id,
                &cached.board,
                &facts,
            )
            .await
            {
                tracing::warn!(%app_id, %board_id, ?error, "board facts: write-back failed");
            }
            Some((board_id, facts))
        })
        .buffer_unordered(REEXTRACT_CONCURRENCY)
        .filter_map(|refreshed| async move { refreshed })
        .collect()
        .await;
    current.extend(refreshed);
    current
}

fn static_models(facts: &FlowFacts) -> impl Iterator<Item = (&str, &str)> {
    facts
        .sinks
        .iter()
        .flat_map(|sink| sink.models.iter())
        .filter_map(|model| match model {
            ModelRef::Static { provider, model_id } => Some((provider.as_str(), model_id.as_str())),
            ModelRef::Dynamic => None,
        })
}

/// Model ids referenced by fixed model choices on these boards.
pub fn model_ids<'a>(facts: impl IntoIterator<Item = &'a FlowFacts>) -> HashSet<String> {
    facts
        .into_iter()
        .flat_map(static_models)
        .map(|(_, model_id)| model_id.trim().to_string())
        .filter(|model_id| !model_id.is_empty())
        .collect()
}

/// A registry row as the rules read it: the admin decision, the data it may see, where it runs.
pub fn registry_model_facts(row: &crate::entity::ai_act_model_registry::Model) -> ModelFacts {
    let approval = match RegistryApproval::from_registry(row.approval.as_deref(), row.vetted) {
        RegistryApproval::Approved => ModelApproval::Approved,
        RegistryApproval::Restricted => ModelApproval::Restricted,
        RegistryApproval::Blocked => ModelApproval::Blocked,
        RegistryApproval::NeedsReview => ModelApproval::NeedsReview,
    };
    let allowed_data = row.allowed_data.as_ref().map(|classes| {
        classes
            .0
            .iter()
            .filter_map(|class| DataClass::parse(class))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    });
    ModelFacts {
        approval,
        allowed_data,
        provider_hosted: row.hosted,
    }
}

/// `(personal data, high risk)` from the answers and risk class of the app's EU AI Act assessment.
pub fn risk_flags(answers: &serde_json::Value, risk: &AiRiskCategory) -> (bool, bool) {
    (
        answer_yes(answers, keys::PERSONAL_DATA) == Some(true),
        *risk == AiRiskCategory::High,
    )
}

pub fn acceptance_kind_str(kind: AcceptanceKind) -> &'static str {
    match kind {
        AcceptanceKind::AcceptedRisk => "accepted_risk",
        AcceptanceKind::FalsePositive => "false_positive",
    }
}

pub fn parse_acceptance_kind(kind: &str) -> Option<AcceptanceKind> {
    match kind {
        "accepted_risk" => Some(AcceptanceKind::AcceptedRisk),
        "false_positive" => Some(AcceptanceKind::FalsePositive),
        _ => None,
    }
}

/// The acceptance as the rules apply it; revoked or unreadable rows apply to nothing.
pub fn acceptance_of(row: &governance_finding_acceptance::Model) -> Option<Acceptance> {
    if row.revoked_at.is_some() {
        return None;
    }
    Some(Acceptance {
        fingerprint: row.fingerprint.clone(),
        kind: parse_acceptance_kind(&row.kind)?,
        expires_at: row.expires_at.map(|at| at.timestamp()),
    })
}

/// Acceptances that were not revoked, for one app or all of them.
pub async fn load_acceptances(
    db: &impl ConnectionTrait,
    app_id: Option<&str>,
) -> Result<Vec<governance_finding_acceptance::Model>, ApiError> {
    let mut query = governance_finding_acceptance::Entity::find()
        .filter(governance_finding_acceptance::Column::RevokedAt.is_null());
    if let Some(app_id) = app_id {
        query = query.filter(governance_finding_acceptance::Column::AppId.eq(app_id));
    }
    Ok(query
        .order_by_asc(governance_finding_acceptance::Column::CreatedAt)
        .all(db)
        .await?)
}

/// The platform policy and who last changed it.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct StoredPolicy {
    pub policy: AssessmentPolicy,
    pub updated_at: Option<DateTime<Utc>>,
    pub updated_by: Option<String>,
}

pub fn validate_policy(policy: &AssessmentPolicy) -> Result<(), ApiError> {
    if let Some(unknown) = policy.rules.keys().find(|id| rule_def(id).is_none()) {
        return Err(ApiError::bad_request(format!(
            "Unknown board check rule '{unknown}' in the assessment policy"
        )));
    }
    let rate = |value: f64| value.is_finite() && value > 0.0 && value <= 1.0;
    if !rate(policy.failure_rate_medium) || !rate(policy.failure_rate_high) {
        return Err(ApiError::bad_request(format!(
            "Failure-rate thresholds must be between 0 and 1, got medium {} and high {}",
            policy.failure_rate_medium, policy.failure_rate_high
        )));
    }
    if policy.failure_rate_medium > policy.failure_rate_high {
        return Err(ApiError::bad_request(format!(
            "The medium failure-rate threshold {} is above the high one {}",
            policy.failure_rate_medium, policy.failure_rate_high
        )));
    }
    if policy.min_runs == 0 {
        return Err(ApiError::bad_request(
            "The minimum number of runs must be at least 1",
        ));
    }
    if policy.interactive_p95_ms == 0 {
        return Err(ApiError::bad_request(
            "The interactive p95 threshold must be above 0 ms",
        ));
    }
    Ok(())
}

pub async fn read_policy(db: &impl ConnectionTrait) -> Result<StoredPolicy, ApiError> {
    let Some(row) = db
        .query_one_raw(Statement::from_sql_and_values(
            db.get_database_backend(),
            r#"SELECT "policy","updatedAt","updatedBy" FROM "GovernanceAssessmentPolicy" WHERE "id"=$1"#,
            [POLICY_ID.into()],
        ))
        .await?
    else {
        return Ok(StoredPolicy::default());
    };
    let policy: serde_json::Value = row.try_get("", "policy")?;
    let policy = AssessmentPolicy::deserialize(&policy).map_err(|error| {
        ApiError::internal(format!(
            "Stored assessment policy '{POLICY_ID}' is unreadable: {error}"
        ))
    })?;
    let updated_at: DateTime<chrono::FixedOffset> = row.try_get("", "updatedAt")?;
    Ok(StoredPolicy {
        policy,
        updated_at: Some(updated_at.with_timezone(&Utc)),
        updated_by: row.try_get("", "updatedBy")?,
    })
}

pub async fn write_policy(
    db: &impl ConnectionTrait,
    policy: &AssessmentPolicy,
    updated_by: &str,
) -> Result<StoredPolicy, ApiError> {
    validate_policy(policy)?;
    let now = Utc::now();
    db.execute_raw(Statement::from_sql_and_values(
        db.get_database_backend(),
        r#"INSERT INTO "GovernanceAssessmentPolicy" ("id","policy","updatedAt","updatedBy") VALUES ($1,$2,$3,$4)
           ON CONFLICT ("id") DO UPDATE SET "policy"=EXCLUDED."policy","updatedAt"=EXCLUDED."updatedAt","updatedBy"=EXCLUDED."updatedBy""#,
        [
            POLICY_ID.into(),
            sea_orm::Value::Json(Some(Box::new(serde_json::to_value(policy)?))),
            now.fixed_offset().into(),
            updated_by.into(),
        ],
    ))
    .await?;
    Ok(StoredPolicy {
        policy: policy.clone(),
        updated_at: Some(now),
        updated_by: Some(updated_by.to_string()),
    })
}

/// The platform policy, cached for the response-cache TTL.
pub async fn load_policy(state: &AppState) -> Result<StoredPolicy, ApiError> {
    if let Some(cached) = state.get_cache::<StoredPolicy>(POLICY_CACHE_KEY) {
        return Ok(cached);
    }
    let stored = read_policy(&state.db).await?;
    state.set_cache(POLICY_CACHE_KEY.to_string(), &stored);
    Ok(stored)
}

pub fn invalidate_policy(state: &AppState) {
    state.invalidate_cache(POLICY_CACHE_KEY);
}

#[derive(FromQueryResult)]
struct RunRow {
    app_id: String,
    board_id: String,
    runs: i64,
    failures: i64,
    p95: Option<f64>,
}

fn run_stats(row: &RunRow) -> RunStats {
    RunStats {
        runs: u64::try_from(row.runs).unwrap_or_default(),
        failures: u64::try_from(row.failures).unwrap_or_default(),
        p95_ms: row
            .p95
            .filter(|micros| micros.is_finite() && *micros >= 0.0)
            .map(|micros| (micros / 1000.0).round() as u64),
    }
}

/// Runs, failures (`ERROR`/`FATAL`) and p95 duration per `(app, board)` over the last
/// [`RUN_WINDOW_DAYS`]. Postgres and DSQL only; other engines report no runs.
pub async fn load_run_stats(
    db: &DatabaseConnection,
    app_id: Option<&str>,
    now: DateTime<Utc>,
) -> Result<HashMap<(String, String), RunStats>, ApiError> {
    if db.get_database_backend() != DbBackend::Postgres {
        return Ok(HashMap::new());
    }
    let since = (now - Duration::days(RUN_WINDOW_DAYS)).fixed_offset();
    let app_filter = if app_id.is_some() {
        r#""appId" = $2"#
    } else {
        r#""appId" IS NOT NULL"#
    };
    let sql = format!(
        r#"SELECT "appId" AS app_id, "boardId" AS board_id,
                  CAST(COUNT(*) AS BIGINT) AS runs,
                  CAST(SUM(CASE WHEN "status" IN ('ERROR','FATAL') THEN 1 ELSE 0 END) AS BIGINT) AS failures,
                  percentile_cont(0.95::float8) WITHIN GROUP (ORDER BY CAST("microseconds" AS DOUBLE PRECISION)) AS p95
           FROM "ExecutionUsageTracking"
           WHERE "createdAt" >= $1 AND {app_filter}
           GROUP BY "appId", "boardId""#
    );
    let mut values: Vec<sea_orm::Value> = vec![since.into()];
    if let Some(app_id) = app_id {
        values.push(app_id.into());
    }
    let rows = RunRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        sql,
        values,
    ))
    .all(db)
    .await?;
    Ok(rows
        .iter()
        .map(|row| ((row.app_id.clone(), row.board_id.clone()), run_stats(row)))
        .collect())
}

/// One app's run statistics per board, cached for the response-cache TTL.
async fn app_run_stats(
    state: &AppState,
    app_id: &str,
    now: DateTime<Utc>,
) -> HashMap<String, RunStats> {
    let key = format!("{RUNS_CACHE_PREFIX}{app_id}");
    if let Some(cached) = state.get_cache::<HashMap<String, RunStats>>(&key) {
        return cached;
    }
    let stats: HashMap<String, RunStats> = match load_run_stats(&state.db, Some(app_id), now).await
    {
        Ok(stats) => stats
            .into_iter()
            .map(|((_, board_id), stats)| (board_id, stats))
            .collect(),
        Err(error) => {
            tracing::warn!(%app_id, ?error, "board assessment: run statistics unavailable");
            return HashMap::new();
        }
    };
    state.set_cache(key, &stats);
    stats
}

/// What one app contributes to the context: its AI Act answers, accepted findings and runs.
#[derive(Clone, Debug, Default)]
pub struct AppContext {
    pub personal_data: bool,
    pub high_risk: bool,
    pub acceptances: Vec<Acceptance>,
    pub runs: HashMap<String, RunStats>,
}

impl AppContext {
    pub fn new(
        assessment: Option<&ai_act_assessment::Model>,
        acceptances: &[governance_finding_acceptance::Model],
        runs: HashMap<String, RunStats>,
    ) -> Self {
        let (personal_data, high_risk) = assessment.map_or((false, false), |assessment| {
            risk_flags(&assessment.answers, &assessment.risk_category)
        });
        Self {
            personal_data,
            high_risk,
            acceptances: acceptances.iter().filter_map(acceptance_of).collect(),
            runs,
        }
    }
}

/// Assesses boards of one app after another against one registry and policy.
pub struct Assessor<'r> {
    registry: &'r Registry,
    ctx: AssessmentContext,
    runs: HashMap<String, RunStats>,
}

impl<'r> Assessor<'r> {
    pub fn new(registry: &'r Registry, policy: AssessmentPolicy, now: DateTime<Utc>) -> Self {
        Self {
            registry,
            ctx: AssessmentContext {
                registry_available: true,
                policy,
                now: now.timestamp(),
                ..AssessmentContext::default()
            },
            runs: HashMap::new(),
        }
    }

    pub fn set_app(&mut self, app: AppContext) {
        self.ctx.personal_data = app.personal_data;
        self.ctx.high_risk = app.high_risk;
        self.ctx.acceptances = app.acceptances;
        self.runs = app.runs;
    }

    pub fn assess(&mut self, facts: &FlowFacts) -> BoardAssessment {
        for (provider, model_id) in static_models(facts) {
            let key = model_key(provider, model_id);
            if self.ctx.models.contains_key(&key) {
                continue;
            }
            if let Some(row) = self.registry.find(provider, model_id) {
                self.ctx.models.insert(key, registry_model_facts(row));
            }
        }
        self.ctx.runs = self.runs.get(&facts.board_id).copied();
        assess(facts, &self.ctx)
    }
}

/// Everything needed to assess the boards of one app.
pub struct AppInputs {
    registry: Registry,
    policy: AssessmentPolicy,
    app: AppContext,
    now: DateTime<Utc>,
}

impl AppInputs {
    pub async fn load<'a>(
        state: &AppState,
        app_id: &str,
        facts: impl IntoIterator<Item = &'a FlowFacts>,
    ) -> Result<Self, ApiError> {
        let now = Utc::now();
        let db = &state.db;
        let (registry, assessment, acceptances, policy, runs) = flow_like_types::tokio::join!(
            Registry::load_models(db, model_ids(facts)),
            ai_act_assessment::Entity::find()
                .filter(ai_act_assessment::Column::AppId.eq(app_id))
                .order_by_desc(ai_act_assessment::Column::Version)
                .one(db),
            load_acceptances(db, Some(app_id)),
            load_policy(state),
            app_run_stats(state, app_id, now),
        );
        Ok(Self {
            registry: registry?,
            policy: policy?.policy,
            app: AppContext::new(assessment?.as_ref(), &acceptances?, runs),
            now,
        })
    }

    pub fn assessor(&self) -> Assessor<'_> {
        let mut assessor = Assessor::new(&self.registry, self.policy.clone(), self.now);
        assessor.set_app(self.app.clone());
        assessor
    }
}

/// Assess these boards of one app, keyed by board id, against the app's current context.
pub async fn assess_boards(
    state: &AppState,
    app_id: &str,
    facts: &HashMap<String, FlowFacts>,
) -> Result<HashMap<String, BoardAssessment>, ApiError> {
    if facts.is_empty() {
        return Ok(HashMap::new());
    }
    let inputs = AppInputs::load(state, app_id, facts.values()).await?;
    let mut assessor = inputs.assessor();
    Ok(facts
        .iter()
        .map(|(board_id, facts)| (board_id.clone(), assessor.assess(facts)))
        .collect())
}

/// Validated acceptance reason: trimmed, not empty, bounded.
pub fn acceptance_reason(reason: &str) -> Result<String, ApiError> {
    let reason = reason.trim();
    if reason.is_empty() {
        return Err(ApiError::bad_request(
            "Give a reason for accepting this finding",
        ));
    }
    if reason.chars().count() > MAX_REASON_CHARS {
        return Err(ApiError::bad_request(format!(
            "The reason is longer than {MAX_REASON_CHARS} characters"
        )));
    }
    Ok(reason.to_string())
}

#[utoipa::path(
    get,
    path = "/apps/{app_id}/board/{board_id}/assessment",
    tag = "boards",
    description = "Check what this flow does with data against the project's context: approved models, data classes, the EU AI Act risk class, recent runs and accepted findings. Returns a grade per dimension and the open findings.",
    params(
        ("app_id" = String, Path, description = "Application ID"),
        ("board_id" = String, Path, description = "Board ID")
    ),
    responses(
        (status = 200, description = "The board's current assessment", body = BoardAssessment),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "No permission to read this project's flows"),
        (status = 404, description = "Board not found")
    )
)]
#[tracing::instrument(
    name = "GET /apps/{app_id}/board/{board_id}/assessment",
    skip(state, user)
)]
pub async fn get_board_assessment(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path((app_id, board_id)): Path<(String, String)>,
) -> Result<Json<BoardAssessment>, ApiError> {
    ensure_permission!(user, &app_id, &state, RolePermissions::ReadBoards);
    let cached = state
        .master_board_shared(&app_id, &board_id, &state, None)
        .await?;
    let facts = extract_board_facts(&state, &app_id, &cached.board).await;
    let inputs = AppInputs::load(&state, &app_id, [&facts]).await?;
    Ok(Json(inputs.assessor().assess(&facts)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{ai_act_model_registry, json_types::StringList};
    use flow_like::flow::assessment::{RuleOverride, Severity};

    fn registry_row(
        approval: Option<&str>,
        vetted: bool,
        allowed: Option<&[&str]>,
    ) -> ai_act_model_registry::Model {
        let now = Utc::now().fixed_offset();
        ai_act_model_registry::Model {
            id: "row".into(),
            provider: "openai".into(),
            model_id: "gpt-4o".into(),
            posture: crate::entity::sea_orm_active_enums::AiGpaiPosture::Unknown,
            hosted: true,
            open_licence: false,
            systemic_risk: false,
            vetted,
            note: None,
            approval: approval.map(str::to_string),
            allowed_data: allowed
                .map(|classes| StringList(classes.iter().map(|class| class.to_string()).collect())),
            created_at: now,
            updated_at: now,
        }
    }

    #[test]
    fn registry_rows_map_to_model_facts() {
        let facts = registry_model_facts(&registry_row(
            Some("restricted"),
            false,
            Some(&["internal", "public", "bogus", "public"]),
        ));
        assert_eq!(facts.approval, ModelApproval::Restricted);
        assert_eq!(
            facts.allowed_data,
            Some(vec![DataClass::Public, DataClass::Internal])
        );
        assert!(facts.provider_hosted);

        let legacy = registry_model_facts(&registry_row(None, true, None));
        assert_eq!(legacy.approval, ModelApproval::Approved);
        assert_eq!(legacy.allowed_data, None);

        let undecided = registry_model_facts(&registry_row(None, false, Some(&[])));
        assert_eq!(undecided.approval, ModelApproval::NeedsReview);
        assert_eq!(undecided.allowed_data, Some(vec![]));

        let blocked = registry_model_facts(&registry_row(Some("blocked"), true, None));
        assert_eq!(blocked.approval, ModelApproval::Blocked);
    }

    #[test]
    fn ai_act_answers_set_personal_data_and_high_risk() {
        let unassessed = AppContext::new(None, &[], HashMap::new());
        assert!(!unassessed.personal_data && !unassessed.high_risk);
        let personal = serde_json::json!({ keys::PERSONAL_DATA: "yes" });
        assert_eq!(
            risk_flags(&personal, &AiRiskCategory::Limited),
            (true, false)
        );
        let declined = serde_json::json!({ keys::PERSONAL_DATA: false });
        assert_eq!(risk_flags(&declined, &AiRiskCategory::High), (false, true));
        assert_eq!(
            risk_flags(&serde_json::json!({}), &AiRiskCategory::Prohibited),
            (false, false)
        );
    }

    #[test]
    fn revoked_or_unknown_acceptances_apply_to_nothing() {
        let now = Utc::now().fixed_offset();
        let row = governance_finding_acceptance::Model {
            id: "a".into(),
            app_id: "app".into(),
            board_id: "board".into(),
            fingerprint: "fp".into(),
            rule: "dynamic_model".into(),
            kind: "false_positive".into(),
            reason: "checked".into(),
            accepted_by: "user".into(),
            created_at: now,
            expires_at: Some(now),
            revoked_at: None,
        };
        let applied = acceptance_of(&row).expect("open acceptance applies");
        assert_eq!(applied.kind, AcceptanceKind::FalsePositive);
        assert_eq!(applied.expires_at, Some(now.timestamp()));
        assert!(
            acceptance_of(&governance_finding_acceptance::Model {
                revoked_at: Some(now),
                ..row.clone()
            })
            .is_none()
        );
        assert!(
            acceptance_of(&governance_finding_acceptance::Model {
                kind: "ignored".into(),
                ..row
            })
            .is_none()
        );
        for kind in [AcceptanceKind::AcceptedRisk, AcceptanceKind::FalsePositive] {
            assert_eq!(parse_acceptance_kind(acceptance_kind_str(kind)), Some(kind));
        }
    }

    #[test]
    fn policy_validation_rejects_unknown_rules_and_bad_thresholds() {
        assert!(validate_policy(&AssessmentPolicy::default()).is_ok());
        let mut policy = AssessmentPolicy::default();
        policy.rules.insert(
            "dynamic_model".into(),
            RuleOverride {
                enabled: false,
                severity: Some(Severity::High),
            },
        );
        assert!(validate_policy(&policy).is_ok());
        policy
            .rules
            .insert("low_score".into(), RuleOverride::default());
        assert!(validate_policy(&policy).is_err());

        for (medium, high) in [(0.3, 0.2), (0.0, 0.2), (0.05, 1.5)] {
            let policy = AssessmentPolicy {
                failure_rate_medium: medium,
                failure_rate_high: high,
                ..AssessmentPolicy::default()
            };
            assert!(validate_policy(&policy).is_err(), "{medium}/{high}");
        }
        let policy = AssessmentPolicy {
            min_runs: 0,
            ..AssessmentPolicy::default()
        };
        assert!(validate_policy(&policy).is_err());
    }

    #[test]
    fn acceptance_reasons_are_required_and_bounded() {
        assert!(acceptance_reason("  ").is_err());
        assert_eq!(acceptance_reason(" ok ").unwrap(), "ok");
        assert!(acceptance_reason(&"x".repeat(MAX_REASON_CHARS + 1)).is_err());
    }

    #[test]
    fn outdated_or_missing_facts_are_not_used() {
        let facts = FlowFacts {
            version: FACTS_VERSION,
            board_id: "b".into(),
            ..FlowFacts::default()
        };
        let json = serde_json::to_value(&facts).unwrap();
        assert_eq!(
            stored_facts(Some(&json), Some(FACTS_VERSION as i32)),
            Some(facts)
        );
        assert_eq!(stored_facts(Some(&json), None), None);
        assert_eq!(
            stored_facts(Some(&json), Some(FACTS_VERSION as i32 - 1)),
            None
        );
        assert_eq!(stored_facts(None, Some(FACTS_VERSION as i32)), None);
    }

    #[tokio::test]
    async fn policy_round_trips_through_the_table() {
        use sea_orm::{ConnectOptions, Database};
        let db = Database::connect(
            ConnectOptions::new("sqlite::memory:")
                .max_connections(1)
                .clone(),
        )
        .await
        .unwrap();
        db.execute_unprepared(
            r#"CREATE TABLE "GovernanceAssessmentPolicy" ("id" TEXT PRIMARY KEY, "policy" JSONB NOT NULL, "updatedAt" TIMESTAMPTZ NOT NULL, "updatedBy" TEXT)"#,
        )
        .await
        .unwrap();
        let empty = read_policy(&db).await.unwrap();
        assert_eq!(empty.policy, AssessmentPolicy::default());
        assert!(empty.updated_by.is_none());

        let mut policy = AssessmentPolicy {
            min_runs: 5,
            ..AssessmentPolicy::default()
        };
        policy.rules.insert(
            "model_call_in_loop".into(),
            RuleOverride {
                enabled: true,
                severity: Some(Severity::Low),
            },
        );
        write_policy(&db, &policy, "admin-1").await.unwrap();
        policy.min_runs = 7;
        write_policy(&db, &policy, "admin-2").await.unwrap();
        let stored = read_policy(&db).await.unwrap();
        assert_eq!(stored.policy, policy);
        assert_eq!(stored.updated_by.as_deref(), Some("admin-2"));

        policy.rules.insert("nope".into(), RuleOverride::default());
        assert!(write_policy(&db, &policy, "admin-3").await.is_err());
        assert_eq!(
            read_policy(&db).await.unwrap().updated_by.as_deref(),
            Some("admin-2")
        );
    }
}
