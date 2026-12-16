use super::{Snapshot, Store};
use crate::{
    a2ui::widget::Page,
    app::remap::{self, ForkIdMap, derive_lineage_id},
    flow::board::Board,
    utils::compression::{
        compress_to_file, compress_to_file_create, compress_to_file_update, from_compressed,
        from_compressed_json, from_compressed_with_meta,
    },
};
use flow_like_storage::{
    Path,
    object_store::{Error as StoreError, UpdateVersion},
};
use flow_like_types::{Result, anyhow, proto};
use futures::{StreamExt, TryStreamExt, stream};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

pub(super) fn root(id: &str) -> Path {
    Path::from("apps").join(id)
}

fn base_path(id: &str) -> Path {
    root(id).join("fork-base").join("snapshot.pb")
}

pub(super) fn check_id(id: &str) -> Result<()> {
    if id.is_empty() || matches!(id, "." | "..") || id.contains(['/', '\\', '\0']) {
        return Err(anyhow!("Invalid project artifact ID."));
    }
    Ok(())
}

pub(super) fn missing(error: &flow_like_types::Error) -> bool {
    matches!(
        error.downcast_ref::<StoreError>(),
        Some(StoreError::NotFound { .. })
    )
}

pub async fn read_base(store: Store, app_id: &str) -> Result<Option<Snapshot>> {
    match from_compressed(store, base_path(app_id)).await {
        Ok(base) => Ok(Some(base)),
        Err(error) if missing(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

pub(super) async fn save_base(store: Store, base: &Snapshot, initial: bool) -> Result<()> {
    let path = base_path(&base.app_id);
    if initial {
        compress_to_file_create(store, path, base).await?;
    } else {
        compress_to_file(store, path, base).await?;
    }
    Ok(())
}

/// Read the drafts that actually arrived in the new fork. Never reconstruct
/// a base from a later view of the source.
pub async fn record_initial_base(store: Store, app_id: &str) -> Result<()> {
    let manifest: proto::App =
        from_compressed(store.clone(), root(app_id).join("manifest.app")).await?;
    if manifest.id != app_id {
        return Err(anyhow!("Invalid project manifest."));
    }
    save_base(store.clone(), &initial_base(store, &manifest).await?, true).await
}

/// A worker may rematerialize a hidden fork after a crash. Its comparison
/// point must follow the exact drafts written on the successful attempt.
pub async fn record_staged_base(store: Store, manifest: &proto::App) -> Result<()> {
    save_base(store.clone(), &initial_base(store, manifest).await?, false).await
}

async fn initial_base(store: Store, manifest: &proto::App) -> Result<Snapshot> {
    if manifest.forked_from.is_none() || manifest.fork_id_seeds.is_none() {
        return Err(anyhow!("Missing fork lineage."));
    }
    let mut base = capture(store, manifest, None).await?;
    sanitize(&mut base);
    Ok(base)
}

pub async fn read_page(
    store: Store,
    app_id: &str,
    board_id: &str,
    id: &str,
) -> Result<proto::Page> {
    let path = root(app_id)
        .join(format!("_{board_id}"))
        .join(format!("{id}.page"));
    match from_compressed(store.clone(), path).await {
        Err(err) if missing(&err) => {
            let page: Page =
                from_compressed_json(store, root(app_id).join(format!("{id}.page"))).await?;
            Ok(page.into())
        }
        other => other,
    }
}

pub async fn read_widget(store: Store, app_id: &str, id: &str) -> Result<Vec<u8>> {
    let doc: Value = from_compressed_json(store, root(app_id).join(format!("{id}.widget"))).await?;
    if doc["id"].as_str() != Some(id) {
        return Err(anyhow!("Widget ID does not match the project."));
    }
    Ok(serde_json::to_vec(&doc)?)
}

/// A hub passes its authoritative page rows. Local manifests use the page
/// index on each board. A failed read must never look like a deletion.
pub async fn capture(
    store: Store,
    manifest: &proto::App,
    pages: Option<&BTreeMap<String, Vec<String>>>,
) -> Result<Snapshot> {
    check_id(&manifest.id)?;
    let mut result = Snapshot {
        app_id: manifest.id.clone(),
        related_ids: manifest.events.clone(),
        source_app_id: manifest.forked_from.clone().unwrap_or_default(),
        seeds: manifest
            .fork_id_seeds
            .as_ref()
            .map(|s| s.seeds.clone())
            .unwrap_or_default(),
        ..Default::default()
    };
    // Limit concurrent object reads across the whole project, including
    // projects with most of their pages on a single board.
    const READS: usize = 8;
    let app_id = &manifest.id;
    result.boards = stream::iter(manifest.boards.clone())
        .map(|id| {
            let store = store.clone();
            async move {
                check_id(&id)?;
                let board: proto::Board =
                    from_compressed(store, root(app_id).join(format!("{id}.board"))).await?;
                if board.id != id {
                    return Err(anyhow!("Board ID does not match the project."));
                }
                Board::validate_proto_types(&board)?;
                Ok((id, board))
            }
        })
        .buffer_unordered(READS)
        .try_collect()
        .await?;
    let mut owners = BTreeMap::new();
    for (id, board) in &result.boards {
        let ids = match pages {
            Some(rows) => rows.get(id).map(Vec::as_slice).unwrap_or_default(),
            None => &board.page_ids,
        };
        for page_id in ids {
            if owners
                .insert(page_id.clone(), id.clone())
                .is_some_and(|previous| previous != *id)
            {
                return Err(anyhow!("Multiple boards claim the same page."));
            }
        }
    }
    result.pages = stream::iter(owners)
        .map(|(id, board_id)| {
            let store = store.clone();
            async move {
                check_id(&id)?;
                let mut page = read_page(store, app_id, &board_id, &id).await?;
                if page.id != id
                    || page
                        .board_id
                        .as_ref()
                        .is_some_and(|owner| owner != &board_id)
                {
                    return Err(anyhow!("Page does not belong to its listed board."));
                }
                page.board_id = Some(board_id);
                Ok((id, page))
            }
        })
        .buffer_unordered(READS)
        .try_collect()
        .await?;
    result.widgets = stream::iter(manifest.widget_ids.clone())
        .map(|id| {
            let store = store.clone();
            async move {
                check_id(&id)?;
                let widget = read_widget(store, app_id, &id).await?;
                Ok::<_, flow_like_types::Error>((id, widget))
            }
        })
        .buffer_unordered(READS)
        .try_collect()
        .await?;
    Ok(result)
}

pub(super) fn sanitize(snapshot: &mut Snapshot) {
    for board in snapshot.boards.values_mut() {
        board.internal_refs.clear();
        board.hash = None;
        for layer in board.layers.values_mut() {
            layer.hash = None;
            layer.error = None;
        }
        for node in board
            .nodes
            .values_mut()
            .chain(board.layers.values_mut().flat_map(|l| l.nodes.values_mut()))
        {
            node.hash = None;
            node.error = None;
        }
        board
            .refs
            .retain(|k, _| !crate::flow::board::is_internal_board_ref(k));
        remap::strip_board_secrets(board);
        for var in board.variables.values_mut().chain(
            board
                .layers
                .values_mut()
                .flat_map(|l| l.variables.values_mut()),
        ) {
            var.hash = None;
            if var.runtime_configured {
                var.default_value.clear();
            }
        }
    }
}

/// Register every ID before rewriting any references, including references
/// across boards. Duplicating or uploading a fork extends the seed chain.
pub fn remap_snapshot(
    source: Snapshot,
    destination: &str,
    seeds: &[String],
    events: &[String],
    roles: &[String],
) -> Result<Snapshot> {
    remap_with_index(
        source,
        destination,
        seeds,
        events,
        roles,
        &proto::App::default(),
    )
}

/// Even when an owner excludes a category, translate references to items
/// in that category without reading their content.
pub fn remap_with_index(
    source: Snapshot,
    destination: &str,
    seeds: &[String],
    events: &[String],
    roles: &[String],
    index: &proto::App,
) -> Result<Snapshot> {
    check_id(destination)?;
    if source.app_id == destination {
        return Err(anyhow!("A fork cannot update itself from itself."));
    }
    let mut maps = ForkIdMap {
        source_app_id: source.app_id.clone(),
        app_id: destination.into(),
        ..Default::default()
    };
    for board in source.boards.values() {
        remap::register_board_ids(board, &mut maps);
    }
    let translated = |ids: Vec<&String>| -> HashMap<String, String> {
        ids.into_iter()
            .map(|id| (id.clone(), derive_lineage_id(seeds, id)))
            .collect()
    };
    maps.nodes = translated(maps.nodes.keys().collect());
    maps.layers = translated(maps.layers.keys().collect());
    maps.pins = translated(maps.pins.keys().collect());
    maps.boards = translated(source.boards.keys().chain(&index.boards).collect());
    maps.pages = translated(source.pages.keys().chain(&index.page_ids).collect());
    maps.widgets = translated(source.widgets.keys().chain(&index.widget_ids).collect());
    maps.events = translated(events.iter().collect());
    maps.roles = translated(roles.iter().collect());

    let mut result = Snapshot {
        app_id: destination.into(),
        source_app_id: source.app_id,
        seeds: seeds.to_vec(),
        ..Default::default()
    };
    for board in source.boards.into_values() {
        let board = remap::remap_board(board, &mut maps)?;
        result.boards.insert(board.id.clone(), board);
    }
    for (id, mut page) in source.pages {
        let new_id = &maps.pages[&id];
        if !remap::remap_page(&mut page, new_id, &maps).is_empty() {
            return Err(anyhow!(
                "Could not translate all page references. No changes were applied."
            ));
        }
        result.pages.insert(new_id.clone(), page);
    }
    for (id, bytes) in source.widgets {
        let new_id = &maps.widgets[&id];
        let mut doc: Value = serde_json::from_slice(&bytes)?;
        if !remap::remap_widget_json(&mut doc, &maps).is_empty() {
            return Err(anyhow!(
                "Could not translate all widget references. No changes were applied."
            ));
        }
        doc["id"] = Value::String(new_id.clone());
        result
            .widgets
            .insert(new_id.clone(), serde_json::to_vec(&doc)?);
    }
    result.related_ids = maps
        .events
        .into_values()
        .chain(maps.roles.into_values())
        .chain(
            maps.boards
                .into_values()
                .filter(|id| !result.boards.contains_key(id)),
        )
        .chain(
            maps.widgets
                .into_values()
                .filter(|id| !result.widgets.contains_key(id)),
        )
        .chain(
            maps.pages
                .into_values()
                .filter(|id| !result.pages.contains_key(id)),
        )
        .collect();
    sanitize(&mut result);
    // The download may include references to excluded categories. It must
    // never expose their full membership, even for an identity ID mapping.
    if !result.related_ids.is_empty() {
        let candidates = result.related_ids.iter().map(String::as_str).collect();
        result.related_ids = super::referenced_ids(&result, &candidates)?
            .into_iter()
            .collect();
    }
    Ok(result)
}

/// A second local copy carries the original comparison point through the
/// same ID translation as its drafts, including any existing local edits.
pub(crate) async fn duplicate_base(
    store: Store,
    original: &proto::App,
    maps: &ForkIdMap,
) -> Result<()> {
    if original.forked_from.is_none() {
        return record_initial_base(store, &maps.app_id).await;
    }
    if let Some(base) = read_base(store.clone(), &original.id).await? {
        let source_id = base.source_app_id.clone();
        let mut seeds = base.seeds.clone();
        seeds.push(maps.seed.clone());
        let mut result = remap_snapshot(
            base,
            &maps.app_id,
            std::slice::from_ref(&maps.seed),
            &original.events,
            &[],
        )?;
        result.source_app_id = source_id;
        result.seeds = seeds;
        save_base(store, &result, true).await?;
    }
    Ok(())
}

pub async fn verify_page(
    store: Store,
    app: &str,
    board: &str,
    id: &str,
    before: Option<&proto::Page>,
) -> Result<()> {
    match read_page(store, app, board, id).await {
        Ok(mut page) => {
            page.board_id = Some(board.into());
            if Some(&page) == before {
                return Ok(());
            }
        }
        Err(e) if missing(&e) && before.is_none() => return Ok(()),
        Err(e) if !missing(&e) => return Err(e),
        _ => {}
    }
    Err(anyhow!(
        "The page changed after review. Check for updates again."
    ))
}

pub async fn verify_widget(
    store: Store,
    app: &str,
    id: &str,
    before: Option<&Vec<u8>>,
) -> Result<()> {
    match read_widget(store, app, id).await {
        Ok(data) if Some(&data) == before => Ok(()),
        Err(e) if missing(&e) && before.is_none() => Ok(()),
        Err(e) if !missing(&e) => Err(e),
        _ => Err(anyhow!(
            "The widget changed after review. Check for updates again."
        )),
    }
}

/// The caller holds the writer lock for this draft. Read again under that
/// lock so a save racing the preview cannot be overwritten.
pub async fn write_board(
    store: Store,
    app_id: &str,
    before: Option<&proto::Board>,
    next: &proto::Board,
) -> Result<proto::Board> {
    let dir = root(app_id);
    let path = dir.clone().join(format!("{}.board", next.id));
    let now = flow_like_types::Timestamp::from(std::time::SystemTime::now());
    let mut next = next.clone();
    next.updated_at = Some(now);
    next.hash = None;
    if let Some(previous) = before {
        let current: proto::Board = from_compressed(store.clone(), path.clone()).await?;
        if &current != previous {
            return Err(anyhow!(
                "The board changed after review. Check for updates again."
            ));
        }
        compress_to_file(store, path, &next).await?;
    } else {
        next.created_at = Some(now);
        if let Err(error) = compress_to_file_create(store.clone(), path.clone(), &next).await {
            // A previous attempt can have saved the new board just before its
            // manifest update failed. Only adopt that exact unindexed draft.
            if !matches!(
                error.downcast_ref::<StoreError>(),
                Some(StoreError::AlreadyExists { .. })
            ) {
                return Err(error);
            }
            let existing: proto::Board = from_compressed(store.clone(), path).await?;
            next.created_at = existing.created_at;
            next.updated_at = existing.updated_at;
            if existing != next {
                return Err(anyhow!("A different board already occupies this ID."));
            }
        }
        append_to_manifest(store, app_id, &next.id, false).await?;
    }
    Ok(next)
}

/// Apply additions to the latest manifest, preserving other writers' changes.
/// Local filesystems without conditional PUTs still get a fresh read under the writer lock.
pub(super) async fn append_to_manifest(
    store: Store,
    app_id: &str,
    id: &str,
    widget: bool,
) -> Result<()> {
    let path = root(app_id).join("manifest.app");
    for _ in 0..3 {
        let (mut manifest, meta): (proto::App, _) =
            from_compressed_with_meta(store.clone(), path.clone()).await?;
        if manifest.id != app_id {
            return Err(anyhow!("The project manifest changed."));
        }
        let ids = if widget {
            &mut manifest.widget_ids
        } else {
            &mut manifest.boards
        };
        if ids.iter().any(|key| key == id) {
            return Ok(());
        }
        ids.push(id.to_owned());
        manifest.updated_at = Some(std::time::SystemTime::now().into());
        let version = UpdateVersion {
            e_tag: meta.e_tag,
            version: meta.version,
        };
        if version.e_tag.is_some() || version.version.is_some() {
            match compress_to_file_update(store.clone(), path.clone(), &manifest, version).await {
                Ok(()) => return Ok(()),
                Err(error) => match error.downcast_ref::<StoreError>() {
                    Some(StoreError::Precondition { .. }) => continue,
                    Some(StoreError::NotImplemented { .. } | StoreError::NotSupported { .. }) => {}
                    _ => return Err(error),
                },
            }
        }
        compress_to_file(store, path, &manifest).await?;
        return Ok(());
    }
    Err(anyhow!(
        "The project changed while adding a draft. Check for changes again."
    ))
}
