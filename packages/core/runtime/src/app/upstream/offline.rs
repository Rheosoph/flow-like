use super::{
    MergePlan, Snapshot, Store, UpstreamRequest, UpstreamReview, capture, read_base,
    remap_snapshot,
    snapshot::{append_to_manifest, check_id, root},
    verify_page, verify_widget, write_board,
};
use crate::{
    a2ui::{
        page_targets::retarget_page_workflow_actions,
        widget::{Page, Widget},
    },
    app::App,
    flow::board::Board,
    state::FlowLikeState,
    utils::compression::from_compressed,
};
use flow_like_types::{FromProto, Message, Result, ToProto, anyhow, proto, tokio::sync::Mutex};
use std::{collections::BTreeSet, sync::Arc, time::SystemTime};

static OFFLINE_WRITER: Mutex<()> = Mutex::const_new(());

async fn offline_manifest(store: Store, id: &str) -> Result<proto::App> {
    check_id(id)?;
    let app: proto::App = from_compressed(store, root(id).join("manifest.app")).await?;
    if app.id != id || app.visibility != proto::AppVisibility::Offline as i32 {
        return Err(anyhow!("This operation requires an offline project."));
    }
    Ok(app)
}

fn decode_download(bytes: &[u8]) -> Result<Snapshot> {
    let (size, data) = lz4_flex::block::uncompressed_size(bytes)?;
    if size > 256 * 1024 * 1024 {
        return Err(anyhow!(
            "The upstream project is too large to compare on this device."
        ));
    }
    Ok(Snapshot::decode(
        lz4_flex::block::decompress(data, size)?.as_slice(),
    )?)
}

/// The hub prepares a signed, remapped snapshot for a hosted source. A local
/// source is read from this profile's offline store and never leaves the device.
pub async fn merge_offline(
    state: Arc<FlowLikeState>,
    app_id: &str,
    request: UpstreamRequest,
    download: Option<Vec<u8>>,
) -> Result<UpstreamReview> {
    let _writer = OFFLINE_WRITER.lock().await;
    let store = FlowLikeState::project_meta_store(&state)
        .await?
        .as_generic();
    let manifest = offline_manifest(store.clone(), app_id).await?;
    let source = manifest
        .forked_from
        .as_deref()
        .ok_or_else(|| anyhow!("This project has no upstream."))?;
    let seeds = manifest.fork_id_seeds.as_ref().ok_or_else(|| {
        anyhow!("This fork predates ID tracking. Its items cannot be matched safely.")
    })?;
    let incoming = match download {
        Some(bytes) => decode_download(&bytes)?,
        None => {
            let from = offline_manifest(store.clone(), source).await?;
            let original = capture(store.clone(), &from, None).await?;
            remap_snapshot(original, app_id, &seeds.seeds, &from.events, &[])?
        }
    };
    let local = capture(store.clone(), &manifest, None).await?;
    let base = read_base(store.clone(), app_id).await?;
    let plan = MergePlan::prepare(local, base, incoming, &request)?;
    if request.selected.is_none() {
        return Ok(plan.review);
    }
    apply_offline(state, store, plan).await
}

async fn apply_offline(
    state: Arc<FlowLikeState>,
    store: Store,
    plan: MergePlan,
) -> Result<UpstreamReview> {
    let app_id = &plan.before.app_id;
    let mut affected: BTreeSet<_> = plan.writes.boards.keys().cloned().collect();
    affected.extend(
        plan.writes
            .pages
            .values()
            .filter_map(|p| p.board_id.clone()),
    );
    let cells: Vec<_> = affected
        .iter()
        .filter_map(|id| {
            state
                .board_registry
                .get(id)
                .map(|cell| cell.value().clone())
        })
        .collect();
    let mut locks = Vec::new();
    for cell in &cells {
        let guard = cell.write().await;
        let stored = plan.before.boards.get(&guard.id);
        if guard.board_dir != root(app_id)
            || stored.is_none_or(|b| b.updated_at != guard.to_proto().updated_at)
        {
            return Err(anyhow!(
                "A board has unsaved changes. Save it before merging."
            ));
        }
        locks.push(guard);
    }
    // Refresh every open board even when a later artifact failed to save.
    // A cached draft must never flush its pre-merge state over a stored change.
    let outcome = write_drafts(&state, store.clone(), &plan).await;
    for guard in &mut locks {
        let path = root(app_id).join(format!("{}.board", guard.id));
        let board = Board::from_proto(from_compressed(store.clone(), path).await?);
        guard.restore_persisted_snapshot(board)?;
    }
    outcome?;
    plan.finish(store).await
}

async fn write_drafts(state: &Arc<FlowLikeState>, store: Store, plan: &MergePlan) -> Result<()> {
    let app_id = &plan.before.app_id;
    for (id, board) in &plan.writes.boards {
        write_board(store.clone(), app_id, plan.before.boards.get(id), board).await?;
    }
    for (id, bytes) in &plan.writes.widgets {
        verify_widget(store.clone(), app_id, id, plan.before.widgets.get(id)).await?;
        let mut widget: Widget = serde_json::from_slice(bytes)?;
        widget.updated_at = SystemTime::now();
        // Widget creation updates the manifest. Avoid App::save flushing stale
        // open boards by persisting only this widget and its index entry.
        crate::utils::compression::compress_to_file_json(
            store.clone(),
            root(app_id).join(format!("{id}.widget")),
            &widget,
        )
        .await?;
        if let Some(mut cached) = state.widget_registry.get_mut(id) {
            *cached = widget.clone();
        }
        if !plan.before.widgets.contains_key(id) {
            append_to_manifest(store.clone(), app_id, id, true).await?;
            let app = App::load(app_id.clone(), state.clone()).await?;
            app.push_widget_meta(
                id,
                None,
                crate::bit::Metadata {
                    name: widget.name,
                    description: widget.description.unwrap_or_default(),
                    tags: widget.tags,
                    ..Default::default()
                },
            )
            .await?;
        }
    }
    for (id, page) in &plan.writes.pages {
        let owner = page
            .board_id
            .as_deref()
            .ok_or_else(|| anyhow!("Missing page owner."))?;
        verify_page(store.clone(), app_id, owner, id, plan.before.pages.get(id)).await?;
        let mut page = Page::from(page.clone());
        retarget_page_workflow_actions(&mut page, app_id);
        page.updated_at = SystemTime::now();
        let path = root(app_id).join(format!("{owner}.board"));
        let mut board = Board::from_proto(from_compressed(store.clone(), path).await?);
        board.board_dir = root(app_id);
        board.app_state = Some(state.clone());
        board.save_page(&page, None).await?;
        board.save(None).await?;
        if let Some(mut cached) = state.page_registry.get_mut(id) {
            *cached = page;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::compression::compress_to_file;
    use crate::{
        app::upstream::record_initial_base, state::FlowLikeConfig, utils::http::HTTPClient,
    };
    use flow_like_storage::{files::store::FlowLikeStore, object_store::memory::InMemory};
    use flow_like_types::tokio;

    #[tokio::test]
    async fn downloaded_changes_attach_page_and_widget_to_a_new_board() -> Result<()> {
        let store: Store = Arc::new(InMemory::new());
        let state = Arc::new(FlowLikeState::new(
            FlowLikeConfig::with_default_store(FlowLikeStore::Other(store.clone())),
            HTTPClient::new_without_refetch(),
        ));
        let app = proto::App {
            id: "local".into(),
            forked_from: Some("remote".into()),
            fork_id_seeds: Some(proto::ForkIdSeeds {
                seeds: vec!["seed".into()],
            }),
            visibility: proto::AppVisibility::Offline as i32,
            ..Default::default()
        };
        compress_to_file(store.clone(), root(&app.id).join("manifest.app"), &app).await?;
        record_initial_base(store.clone(), &app.id).await?;
        let mut snapshot = capture(store.clone(), &app, None).await?;
        let mut board = Board::new(Some("main".into()), root(&app.id), state.clone()).to_proto();
        let page = Page::new("home", "Home", "/").with_board_id("main");
        board.page_ids.push(page.id.clone());
        snapshot.boards.insert(board.id.clone(), board);
        snapshot.pages.insert(page.id.clone(), page.into());
        let widget = Widget::new("logo", "Logo", "root").with_component(
            crate::a2ui::SurfaceComponent::new("root", serde_json::json!({"type": "divider"})),
        );
        snapshot
            .widgets
            .insert(widget.id.clone(), serde_json::to_vec(&widget)?);
        let download = || Some(lz4_flex::compress_prepend_size(&snapshot.encode_to_vec()));
        let preview = merge_offline(
            state.clone(),
            &app.id,
            UpstreamRequest::default(),
            download(),
        )
        .await?;
        assert_eq!(preview.items.len(), 3);
        let apply = UpstreamRequest {
            revision: Some(preview.revision),
            selected: Some(preview.items.into_iter().map(|item| item.key).collect()),
        };
        let result = merge_offline(state.clone(), &app.id, apply, download()).await?;
        assert_eq!(result.applied, Some(3));
        let saved = offline_manifest(store.clone(), &app.id).await?;
        let actual = capture(store, &saved, None).await?;
        assert_eq!(actual.boards["main"].page_ids, ["home"]);
        assert_eq!(actual.pages["home"].name, "Home");
        assert!(actual.widgets.contains_key("logo"));
        let next = merge_offline(state, &app.id, UpstreamRequest::default(), download()).await?;
        assert!(next.items.is_empty(), "{:?}", next.items);
        Ok(())
    }

    #[tokio::test]
    async fn duplicate_review_edit_and_pull_twice() -> Result<()> {
        let store: Store = Arc::new(InMemory::new());
        let state = Arc::new(FlowLikeState::new(
            FlowLikeConfig::with_default_store(FlowLikeStore::Other(store.clone())),
            HTTPClient::new_without_refetch(),
        ));
        let source = proto::App {
            id: "original".into(),
            boards: vec!["main".into()],
            visibility: proto::AppVisibility::Offline as i32,
            ..Default::default()
        };
        let mut board = Board::new(Some("main".into()), root(&source.id), state.clone()).to_proto();
        board.name = "Invoices".into();
        let path = root(&source.id).join("main.board");
        compress_to_file(
            store.clone(),
            root(&source.id).join("manifest.app"),
            &source,
        )
        .await?;
        compress_to_file(store.clone(), path.clone(), &board).await?;
        let report = App::duplicate_local(state.clone(), &source.id, None).await?;
        let fork = &report.app_id;
        let id = &report.board_ids["main"];
        let draft = root(fork).join(format!("{id}.board"));
        let mut local: proto::Board = from_compressed(store.clone(), draft.clone()).await?;
        local.name = "Local invoices".into();
        compress_to_file(store.clone(), draft.clone(), &local).await?;
        assert!(record_initial_base(store.clone(), fork).await.is_err());
        assert_eq!(
            read_base(store.clone(), fork).await?.unwrap().boards[id].name,
            "Invoices"
        );

        board.description = "Pay within 30 days".into();
        compress_to_file(store.clone(), path.clone(), &board).await?;
        let preview = merge_offline(state.clone(), fork, UpstreamRequest::default(), None).await?;
        assert!(preview.has_base);
        assert_eq!(preview.items.len(), 1);
        assert_eq!(preview.items[0].status, "update");
        let apply = UpstreamRequest {
            revision: Some(preview.revision),
            selected: Some(vec![format!("board:{id}")]),
        };
        let result = merge_offline(state.clone(), fork, apply.clone(), None).await?;
        assert_eq!(result.applied, Some(1));
        assert!(
            merge_offline(state.clone(), fork, apply, None)
                .await
                .is_err()
        );
        let updated: proto::Board = from_compressed(store.clone(), draft.clone()).await?;
        assert_eq!(updated.name, "Local invoices");
        assert_eq!(updated.description, board.description);
        assert!(
            merge_offline(state.clone(), fork, UpstreamRequest::default(), None)
                .await?
                .items
                .is_empty()
        );

        board.name = "New title".into();
        compress_to_file(store.clone(), path, &board).await?;
        let second = merge_offline(state, fork, UpstreamRequest::default(), None).await?;
        assert_eq!(second.items[0].status, "conflict");
        assert_eq!(
            updated,
            from_compressed::<proto::Board>(store, draft).await?
        );
        Ok(())
    }
}
