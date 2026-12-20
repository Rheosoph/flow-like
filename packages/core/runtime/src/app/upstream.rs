//! Review and merge working copies in the fork's ID space. Only the source
//! revision is recorded as the next base. Recording the merged draft instead
//! would turn local edits into upstream edits on the next comparison.

mod board;
mod documents;
#[cfg(feature = "flow-runtime")]
mod offline;
mod snapshot;
mod summary;

use crate::a2ui::widget::{Page, Widget};
use crate::flow::board::Board;
use flow_like_storage::object_store::ObjectStore;
use flow_like_types::{FromProto, Message, Result, anyhow, proto};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

#[cfg(feature = "flow-runtime")]
pub use offline::merge_offline;
pub(crate) use snapshot::duplicate_base;
pub use snapshot::{
    capture, read_base, read_page, read_widget, record_initial_base, record_staged_base,
    remap_snapshot, remap_with_index, verify_page, verify_widget, write_board,
};

pub type Store = Arc<dyn ObjectStore>;
pub type Snapshot = proto::ForkSnapshot;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct UpstreamRequest {
    pub revision: Option<String>,
    pub selected: Option<Vec<String>>,
}

#[derive(Clone, Debug, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct UpstreamReview {
    pub source_app_id: String,
    pub revision: String,
    pub has_base: bool,
    pub items: Vec<UpstreamItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub applied: Option<usize>,
}

#[derive(Clone, Debug, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct UpstreamItem {
    pub key: String,
    pub name: String,
    pub kind: String,
    pub status: String,
    pub details: Vec<String>,
}

pub struct MergePlan {
    pub review: UpstreamReview,
    pub before: Snapshot,
    pub writes: Snapshot,
    next_base: Snapshot,
}

fn same_lineage(local: &Snapshot, other: &Snapshot) -> bool {
    local.app_id == other.app_id
        && local.source_app_id == other.source_app_id
        && local.seeds == other.seeds
}

fn revision(local: &Snapshot, base: Option<&Snapshot>, incoming: &Snapshot) -> String {
    let mut hash = blake3::Hasher::new();
    for snapshot in [Some(local), base, Some(incoming)].into_iter().flatten() {
        hash.update(&snapshot.encode_length_delimited_to_vec());
    }
    hash.finalize().to_hex().to_string()
}

fn page_content(page: &proto::Page) -> proto::Page {
    let mut copy = page.clone();
    copy.updated_at = None;
    copy.created_at = None;
    copy.version = None;
    copy
}

fn widget_content(bytes: &[u8]) -> Result<serde_json::Value> {
    let mut value: serde_json::Value = serde_json::from_slice(bytes)?;
    let fields = value
        .as_object_mut()
        .ok_or_else(|| anyhow!("Invalid widget."))?;
    for field in ["updatedAt", "createdAt", "version"] {
        fields.remove(field);
    }
    Ok(value)
}

struct Category<'a, T> {
    kind: &'static str,
    local: &'a BTreeMap<String, T>,
    base: &'a mut BTreeMap<String, T>,
    incoming: &'a BTreeMap<String, T>,
    writes: &'a mut BTreeMap<String, T>,
}

impl<T: Clone + summary::Summary> Category<'_, T> {
    fn review(
        self,
        review: &mut UpstreamReview,
        selected: &mut BTreeSet<String>,
        describe: impl Fn(&T) -> String,
        equal: impl Fn(&T, &T) -> Result<bool>,
        merge: impl Fn(&T, &T, &T) -> std::result::Result<T, Vec<String>>,
        validate: impl Fn(&str, &mut T, bool) -> std::result::Result<(), Vec<String>>,
    ) -> Result<()> {
        let kind = self.kind;
        for id in self.base.keys() {
            if !self.incoming.contains_key(id)
                && let Some(local) = self.local.get(id)
            {
                review.items.push(UpstreamItem {
                    key: format!("{kind}:{id}"),
                    kind: kind.into(),
                    name: describe(local),
                    status: "removed".into(),
                    details: vec![],
                });
            }
        }
        for (id, incoming) in self.incoming {
            snapshot::check_id(id)?;
            let key = format!("{kind}:{id}");
            let local = self.local.get(id);
            let base = self.base.get(id);
            let matches_local = local
                .map(|v| equal(v, incoming))
                .transpose()?
                .unwrap_or(false);
            if !review.has_base
                && let Some(local) = local
            {
                // Starting tracking is explicit. Existing differences count as local edits.
                self.base.insert(id.clone(), incoming.clone());
                if !matches_local {
                    review.items.push(UpstreamItem {
                        key,
                        kind: kind.into(),
                        name: describe(local),
                        status: "untracked".into(),
                        details: vec![],
                    });
                }
                continue;
            }
            if matches_local {
                self.base.insert(id.clone(), incoming.clone());
                continue;
            }
            if let Some(base) = base
                && equal(base, incoming)?
            {
                continue;
            }
            let candidate = match (base, local) {
                (Some(base), Some(local)) => merge(base, local, incoming),
                (Some(_), None) => Err(vec!["Deleted in this fork.".into()]),
                (None, Some(_)) => Err(vec!["This ID already belongs to a local item.".into()]),
                (None, None) => Ok(incoming.clone()),
            }
            .and_then(|mut value| {
                validate(id, &mut value, local.is_none())?;
                Ok(value)
            });
            let (status, details) = match candidate {
                Ok(value) => {
                    let summary = value.summary(local)?;
                    if selected.remove(&key) {
                        self.writes.insert(id.clone(), value);
                        self.base.insert(id.clone(), incoming.clone());
                    }
                    let details = if summary.is_empty() {
                        vec![]
                    } else {
                        vec![summary]
                    };
                    (if local.is_some() { "update" } else { "add" }, details)
                }
                Err(reasons) => ("conflict", reasons),
            };
            review.items.push(UpstreamItem {
                key,
                kind: kind.into(),
                name: describe(local.unwrap_or(incoming)),
                status: status.into(),
                details,
            });
        }
        Ok(())
    }
}

impl MergePlan {
    pub fn prepare(
        local: Snapshot,
        base: Option<Snapshot>,
        mut incoming: Snapshot,
        request: &UpstreamRequest,
    ) -> Result<Self> {
        if local.source_app_id.is_empty()
            || local.source_app_id == local.app_id
            || !same_lineage(&local, &incoming)
            || base.as_ref().is_some_and(|s| !same_lineage(&local, s))
        {
            return Err(anyhow!("The comparison belongs to a different fork."));
        }
        snapshot::sanitize(&mut incoming);
        let mut review = UpstreamReview {
            source_app_id: local.source_app_id.clone(),
            revision: revision(&local, base.as_ref(), &incoming),
            has_base: base.is_some(),
            items: vec![],
            applied: None,
        };
        let mut selected = match (&request.revision, &request.selected) {
            (None, None) => BTreeSet::new(),
            (Some(revision), Some(keys)) if revision == &review.revision => {
                let set: BTreeSet<_> = keys.iter().cloned().collect();
                if set.len() != keys.len() || (keys.is_empty() && review.has_base) {
                    return Err(anyhow!("Select changes from the current review."));
                }
                set
            }
            _ => {
                return Err(anyhow!(
                    "The project changed after review. Check for updates again."
                ));
            }
        };
        let mut next_base = base.unwrap_or_else(|| Snapshot {
            app_id: local.app_id.clone(),
            source_app_id: local.source_app_id.clone(),
            seeds: local.seeds.clone(),
            ..Default::default()
        });
        let mut writes = Snapshot::default();
        Category {
            kind: "board",
            local: &local.boards,
            base: &mut next_base.boards,
            incoming: &incoming.boards,
            writes: &mut writes.boards,
        }
        .review(
            &mut review,
            &mut selected,
            |b| b.name.clone(),
            |a, b| Ok(board::comparable(a) == board::comparable(b)),
            board::merge_board,
            |id, b, added| {
                if b.id != id {
                    return Err(vec!["Invalid board ID.".into()]);
                }
                if added {
                    // A page is attached only when its own change is selected.
                    b.page_ids.clear();
                }
                board::validate(b)?;
                Board::validate_proto_types(b)
                    .and_then(|_| Board::from_proto(b.clone()).validate_geometry_contracts())
                    .map_err(|_| vec!["The board format is incompatible.".into()])
            },
        )?;
        Category {
            kind: "widget",
            local: &local.widgets,
            base: &mut next_base.widgets,
            incoming: &incoming.widgets,
            writes: &mut writes.widgets,
        }
        .review(
            &mut review,
            &mut selected,
            |bytes| {
                widget_content(bytes)
                    .ok()
                    .and_then(|v| v["name"].as_str().map(String::from))
                    .unwrap_or_default()
            },
            |a, b| Ok(widget_content(a)? == widget_content(b)?),
            |b, l, u| documents::merge_widget(b, l, u),
            |id, w, _| {
                let widget: Widget = serde_json::from_slice(w)
                    .map_err(|_| vec!["The widget format is incompatible.".into()])?;
                if widget.id != id {
                    return Err(vec!["Invalid widget ID.".into()]);
                }
                let roundtrip = serde_json::to_value(widget)
                    .map_err(|_| vec!["Cannot save this widget.".into()])?;
                if !retains_fields(&serde_json::from_slice(w).unwrap_or_default(), &roundtrip) {
                    return Err(vec!["Saving this widget would lose fields.".into()]);
                }
                Ok(())
            },
        )?;
        Category {
            kind: "page",
            local: &local.pages,
            base: &mut next_base.pages,
            incoming: &incoming.pages,
            writes: &mut writes.pages,
        }
        .review(
            &mut review,
            &mut selected,
            |p| p.name.clone(),
            |a, b| Ok(page_content(a) == page_content(b)),
            documents::merge_page,
            |id, p, _| {
                if p.id != id
                    || p.board_id.as_ref().is_none_or(|b| {
                        !local.boards.contains_key(b) && !incoming.boards.contains_key(b)
                    })
                {
                    return Err(vec!["Missing parent board.".into()]);
                }
                if local.pages.values().any(|other| {
                    other.id != id
                        && !p.route.is_empty()
                        && p.route == other.route
                        && local.pages.get(id).is_none_or(|prev| prev.route != p.route)
                }) {
                    return Err(vec!["Another page already uses this route.".into()]);
                }
                let roundtrip: proto::Page = Page::from(p.clone()).into();
                if page_content(&roundtrip) != page_content(p) {
                    return Err(vec!["Saving this page would lose fields.".into()]);
                }
                Ok(())
            },
        )?;
        if !selected.is_empty() {
            return Err(anyhow!(
                "A selected change is unavailable or conflicts with local edits. Check for updates again."
            ));
        }
        validate_dependencies(&local, &incoming, &writes)?;
        Ok(Self {
            review,
            before: local,
            writes,
            next_base,
        })
    }

    pub async fn finish(mut self, store: Store) -> Result<UpstreamReview> {
        snapshot::save_base(store, &self.next_base, !self.review.has_base).await?;
        self.review.applied =
            Some(self.writes.boards.len() + self.writes.pages.len() + self.writes.widgets.len());
        Ok(self.review)
    }
}

fn retains_fields(original: &serde_json::Value, saved: &serde_json::Value) -> bool {
    use serde_json::Value;
    match (original, saved) {
        (Value::Object(a), Value::Object(b)) => a
            .iter()
            .all(|(k, v)| b.get(k).is_some_and(|value| retains_fields(v, value)) || v.is_null()),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| retains_fields(x, y))
        }
        _ => original == saved,
    }
}

fn validate_dependencies(local: &Snapshot, incoming: &Snapshot, writes: &Snapshot) -> Result<()> {
    let board = |id: &str| writes.boards.get(id).or_else(|| local.boards.get(id));
    let mut routes = BTreeSet::new();
    for page in writes.pages.values() {
        if page.board_id.as_deref().and_then(board).is_none() {
            return Err(anyhow!(
                "Select the parent board for {} as well.",
                page.name
            ));
        }
        if !page.route.is_empty() && !routes.insert(&page.route) {
            return Err(anyhow!("Two selected pages use the same route."));
        }
    }
    if writes.boards.is_empty() && writes.pages.is_empty() && writes.widgets.is_empty() {
        return Ok(());
    }

    fn inventory<'a>(snapshot: &'a Snapshot, ids: &mut BTreeSet<&'a str>) {
        ids.extend(snapshot.related_ids.iter().map(String::as_str));
        ids.extend(
            snapshot
                .widgets
                .keys()
                .chain(snapshot.pages.keys())
                .map(String::as_str),
        );
        for board in snapshot.boards.values() {
            ids.insert(&board.id);
            for layer in board.layers.values() {
                ids.insert(&layer.id);
                ids.extend(layer.pins.keys().map(String::as_str));
            }
            for node in board
                .nodes
                .values()
                .chain(board.layers.values().flat_map(|l| l.nodes.values()))
            {
                ids.insert(&node.id);
                ids.extend(node.pins.keys().map(String::as_str));
            }
        }
    }

    let mut available = BTreeSet::new();
    inventory(local, &mut available);
    inventory(writes, &mut available);
    let mut unavailable = BTreeSet::new();
    inventory(incoming, &mut unavailable);
    unavailable.retain(|id| !available.contains(id));
    if !unavailable.is_empty() && !referenced_ids(writes, &unavailable)?.is_empty() {
        return Err(anyhow!(
            "A selected change references an item missing from this fork. Include its changes or leave that change out."
        ));
    }
    Ok(())
}

fn referenced_ids(snapshot: &Snapshot, candidates: &BTreeSet<&str>) -> Result<BTreeSet<String>> {
    use crate::a2ui::{id_refs::IdRef, page_remap};
    let found = std::cell::RefCell::new(BTreeSet::new());
    let visit = |id: &str| {
        let head = id.split_once('/').map_or(id, |(page, _)| page);
        if candidates.contains(head) {
            found.borrow_mut().insert(head.to_string());
        }
        None::<String>
    };
    let mut field = |_: IdRef, id: &str| visit(id);
    let mut literal = |id: &str| visit(id);
    // Pin defaults can contain nested JSON IDs or a page/component path.
    for graph in snapshot.boards.values() {
        let pins = graph
            .nodes
            .values()
            .chain(graph.layers.values().flat_map(|l| l.nodes.values()))
            .flat_map(|n| n.pins.values())
            .chain(graph.layers.values().flat_map(|l| l.pins.values()));
        for pin in pins {
            if let Ok(mut value) = serde_json::from_slice(&pin.default_value) {
                crate::a2ui::id_refs::rewrite_unkeyed_json_ids(
                    &mut value,
                    &mut field,
                    &mut literal,
                );
            }
        }
    }
    let mut check = page_remap::IdTranslators {
        by_field: &mut field,
        by_literal: &mut literal,
    };
    for page in snapshot.pages.values() {
        page_remap::remap_page_refs(&mut page.clone(), &mut check);
    }
    for bytes in snapshot.widgets.values() {
        page_remap::remap_widget_json(&mut serde_json::from_slice(bytes)?, &mut check);
    }
    Ok(found.into_inner())
}

#[cfg(test)]
mod tests;
