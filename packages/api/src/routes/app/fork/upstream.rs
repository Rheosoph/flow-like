use crate::{
    audit_branch, ensure_fresh_permission,
    entity::{app, event, page, role, widget},
    error::ApiError,
    middleware::jwt::AppUser,
    permission::{
        fork_permission::{ForkTargetKind, check_can_fork},
        role_permission::RolePermissions,
    },
    routes::app::{
        board::sink_rebind::{rebind_latest_sinks, try_rebind_latest_sinks},
        page::upsert_page::{PageUpsert, save_page},
        widget::upsert_widget::{WidgetUpsert, save_widget},
    },
    state::AppState,
    utils::fork::{
        ForkPolicy,
        preview::ensure_fork_within_limits,
        transfer::{SignedFile, TransferSigner, download_staging_prefix},
        upload::{upload_id_map, validate_fork_id_seeds},
    },
};
use axum::{
    Extension, Json,
    extract::{Path, State},
};
use flow_like::{
    a2ui::widget::{Page, Widget},
    app::upstream::{self, MergePlan, Snapshot, Store, UpstreamRequest, UpstreamReview},
    utils::compression::{compress_to_file, from_compressed},
};
use flow_like_storage::{Path as StorePath, object_store::ObjectStoreExt};
use flow_like_types::{FromProto, create_id, proto};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect};
use serde::Deserialize;
use std::{collections::BTreeMap, time::SystemTime};
use utoipa::ToSchema;

#[derive(Deserialize, ToSchema)]
pub struct SnapshotRequest {
    pub app_id: String,
    pub fork_id_seeds: Vec<String>,
}

async fn manifest(store: Store, id: &str) -> Result<proto::App, ApiError> {
    let doc: proto::App =
        from_compressed(store, StorePath::from("apps").join(id).join("manifest.app")).await?;
    if doc.id != id {
        return Err(ApiError::conflict(
            "The project ID does not match the stored manifest.",
        ));
    }
    Ok(doc)
}

/// The hub owns page and widget membership in the database. A stale board
/// index must not bring a locally deleted page back into a comparison.
async fn drafts(
    state: &AppState,
    store: Store,
    mut app: proto::App,
    policy: &ForkPolicy,
) -> Result<Snapshot, ApiError> {
    let mut pages: BTreeMap<String, Vec<String>> = BTreeMap::new();
    if policy.flows {
        let rows = page::Entity::find()
            .filter(page::Column::AppId.eq(&app.id))
            .select_only()
            .column(page::Column::BoardId)
            .column(page::Column::Id)
            .into_tuple::<(Option<String>, String)>()
            .all(&state.db)
            .await?;
        for (board_id, id) in rows {
            if let Some(board_id) = board_id {
                pages.entry(board_id).or_default().push(id);
            }
        }
    } else {
        app.boards.clear();
    }
    app.widget_ids = if policy.widgets {
        widget::Entity::find()
            .filter(widget::Column::AppId.eq(&app.id))
            .select_only()
            .column(widget::Column::Id)
            .into_tuple::<String>()
            .all(&state.db)
            .await?
    } else {
        Vec::new()
    };
    Ok(upstream::capture(store, &app, Some(&pages)).await?)
}

async fn incoming(
    state: &AppState,
    user: &AppUser,
    store: Store,
    source: &str,
    target: ForkTargetKind,
    destination: &SnapshotRequest,
) -> Result<Snapshot, ApiError> {
    validate_fork_id_seeds(&destination.fork_id_seeds)?;
    let row = check_can_fork(user, source, state, target).await?;
    let policy = ForkPolicy::from_app_row(&row);
    if !policy.flows && !policy.widgets {
        return Err(ApiError::forbidden(
            "The original project does not share boards, pages or widgets.",
        ));
    }
    ensure_fork_within_limits(state, source, &policy).await?;
    let app = manifest(store.clone(), source).await?;
    let index = proto::App {
        boards: app.boards.clone(),
        page_ids: app.page_ids.clone(),
        widget_ids: app.widget_ids.clone(),
        ..Default::default()
    };
    let events = if policy.flows {
        event::Entity::find()
            .filter(event::Column::AppId.eq(source))
            .select_only()
            .column(event::Column::Id)
            .into_tuple::<String>()
            .all(&state.db)
            .await?
    } else {
        Vec::new()
    };
    let roles = if policy.roles && target == ForkTargetKind::Online {
        role::Entity::find()
            .filter(role::Column::AppId.eq(source))
            .select_only()
            .column(role::Column::Id)
            .into_tuple::<String>()
            .all(&state.db)
            .await?
    } else {
        Vec::new()
    };
    let original = drafts(state, store, app, &policy).await?;
    upstream::remap_with_index(
        original,
        &destination.app_id,
        &destination.fork_id_seeds,
        &events,
        &roles,
        &index,
    )
    .map_err(|_| {
        ApiError::conflict("The original contains references that cannot be translated safely.")
    })
}

/// Only the hub's sanitized working copies travel. The offline project's
/// edits and comparison point stay on the device.
#[utoipa::path(post, path="/apps/{app_id}/fork/upstream/snapshot", tag="forking",
    params(("app_id"=String,Path,description="Original project ID")),
    request_body=SnapshotRequest,
    responses((status=200,description="Signed download for the offline fork",body=SignedFile),
        (status=403,description="Forking is unavailable")))]
pub async fn download_snapshot(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(source): Path<String>,
    Json(destination): Json<SnapshotRequest>,
) -> Result<Json<SignedFile>, ApiError> {
    let store = state
        .master_credentials()
        .await?
        .to_store(true)
        .await?
        .as_generic();
    let snapshot = incoming(
        &state,
        &user,
        store,
        &source,
        ForkTargetKind::Offline,
        &destination,
    )
    .await?;
    let signer = TransferSigner::content(&state).await?;
    let session = create_id();
    let key = download_staging_prefix(&source, &session).join("upstream.pb");
    compress_to_file(signer.store(), key.clone(), &snapshot).await?;
    let size = signer.store().head(&key).await?.size;
    let signed = signer
        .download("upstream.pb".into(), &key, Some(size))
        .await?;
    crate::audit::storage_access::authorize_downloads(
        &state,
        &user,
        &source,
        "fork_metadata",
        &destination.app_id,
        Some(&session),
        1,
        signer.expires_at(),
    )
    .await?;
    Ok(Json(signed))
}

/// An empty request is a preview. The server recomputes the plan under a
/// per-fork lease on apply and accepts only keys from that exact review.
#[utoipa::path(post,path="/apps/{app_id}/fork/upstream",tag="forking",
    params(("app_id"=String,Path,description="Fork ID")),request_body=UpstreamRequest,
    responses((status=200,description="Review of upstream changes",body=UpstreamReview),
        (status=403,description="Cannot edit this fork or copy its source"),
        (status=409,description="Stale review or missing lineage")))]
pub async fn merge_upstream(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(app_id): Path<String>,
    Json(request): Json<UpstreamRequest>,
) -> Result<Json<UpstreamReview>, ApiError> {
    ensure_fresh_permission!(user, &app_id, &state, RolePermissions::Owner);
    let guard = if request.selected.is_some() {
        Some(
            state
                .board_mutation_guard("\0flow-like.upstream/v1", &app_id)
                .await?,
        )
    } else {
        None
    };
    let row = app::Entity::find_by_id(&app_id)
        .one(&state.db)
        .await?
        .ok_or(ApiError::NOT_FOUND)?;
    if row.bot_id.is_some() {
        return Err(crate::routes::bots::workspace::locked(&app_id));
    }
    if upload_id_map(&state, &app_id).await?.is_some() {
        return Err(ApiError::conflict("Finish uploading this project first."));
    }
    let source = row
        .forked_from
        .ok_or_else(|| ApiError::conflict("This project has no upstream."))?;
    let store = state
        .master_credentials()
        .await?
        .to_store(true)
        .await?
        .as_generic();
    let doc = manifest(store.clone(), &app_id).await?;
    if doc.forked_from.as_ref() != Some(&source) || source == app_id {
        return Err(ApiError::conflict("The fork source could not be verified."));
    }
    let destination = SnapshotRequest {
        app_id: app_id.clone(),
        fork_id_seeds: doc
            .fork_id_seeds
            .as_ref()
            .ok_or_else(|| {
                ApiError::conflict(
                    "This fork predates ID tracking. Its items cannot be matched safely.",
                )
            })?
            .seeds
            .clone(),
    };
    let changes = incoming(
        &state,
        &user,
        store.clone(),
        &source,
        ForkTargetKind::Online,
        &destination,
    )
    .await?;
    let mut before = drafts(&state, store.clone(), doc, &ForkPolicy::default()).await?;
    before.related_ids = event::Entity::find()
        .filter(event::Column::AppId.eq(&app_id))
        .select_only()
        .column(event::Column::Id)
        .into_tuple::<String>()
        .all(&state.db)
        .await?;
    before.related_ids.extend(
        role::Entity::find()
            .filter(role::Column::AppId.eq(&app_id))
            .select_only()
            .column(role::Column::Id)
            .into_tuple::<String>()
            .all(&state.db)
            .await?,
    );
    before.related_ids.sort_unstable();
    let base = upstream::read_base(store.clone(), &app_id).await?;
    let plan = MergePlan::prepare(before, base, changes, &request)
        .map_err(|e| ApiError::conflict(e.to_string()))?;
    let Some(guard) = guard else {
        return Ok(Json(plan.review));
    };
    guard.ensure_held()?;
    for (board_id, board) in &plan.writes.boards {
        let mutation_guard = state.board_mutation_guard(&app_id, board_id).await?;
        try_rebind_latest_sinks(&state, &app_id, &board_id, &user).await?;
        mutation_guard.ensure_held()?;
        let saved = upstream::write_board(
            store.clone(),
            &app_id,
            plan.before.boards.get(board_id),
            board,
        )
        .await
        .map_err(|_| {
            ApiError::conflict("Could not save this board. Check for changes before retrying.")
        })?;
        state.invalidate_board_cache(&app_id, board_id);
        let _ = state.master_state(&state).await?.remove_board(board_id);
        rebind_latest_sinks(&state, &app_id, &board_id, &user).await;
        let draft = flow_like::flow::board::Board::from_proto(saved);
        if let Err(error) =
            crate::routes::app::board::summary_row::persist_board_summary(&state, &app_id, &draft)
                .await
        {
            tracing::warn!(%app_id,%board_id,%error,"Could not refresh the merged board summary");
        }
        mutation_guard.release().await;
        audit_branch!(state, user, app_id, "board.update", "Board", board_id);
    }
    for (id, bytes) in &plan.writes.widgets {
        let mut widget: Widget = serde_json::from_slice(bytes)?;
        widget.updated_at = SystemTime::now();
        let _ = save_widget(
            state.clone(),
            user.clone(),
            app_id.clone(),
            id.clone(),
            WidgetUpsert { widget },
            Some(&plan.before),
        )
        .await?;
    }
    for (id, doc) in &plan.writes.pages {
        let mut page = Page::from(doc.clone());
        page.updated_at = SystemTime::now();
        let _ = save_page(
            state.clone(),
            user.clone(),
            app_id.clone(),
            id.clone(),
            PageUpsert { page },
            Some(&plan.before),
        )
        .await?;
    }
    guard.ensure_held()?;
    let review = plan.finish(store).await?;
    guard.release().await;
    audit_branch!(
        state,
        user,
        app_id,
        "app.upstream.merge",
        "App",
        app_id,
        serde_json::json!({"source": source, "selected":request.selected})
    );
    Ok(Json(review))
}
