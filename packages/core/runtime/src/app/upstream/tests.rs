use super::{MergePlan, Snapshot, UpstreamItem, UpstreamRequest, remap_snapshot};
use crate::{
    a2ui::{Page, SurfaceComponent, Widget},
    app::remap::derive_lineage_id,
};
use flow_like_types::{Result, proto};
use serde_json::json;

fn fork(ids: &[&str]) -> Snapshot {
    let mut snapshot = Snapshot {
        app_id: "fork".into(),
        source_app_id: "original".into(),
        seeds: vec!["first".into(), "second".into()],
        ..Default::default()
    };
    for &id in ids {
        snapshot.boards.insert(
            id.into(),
            proto::Board {
                id: id.into(),
                name: id.into(),
                ..Default::default()
            },
        );
    }
    snapshot
}

fn preview(local: &Snapshot, base: Option<&Snapshot>, incoming: &Snapshot) -> MergePlan {
    let plan = MergePlan::prepare(
        local.clone(),
        base.cloned(),
        incoming.clone(),
        &UpstreamRequest::default(),
    )
    .unwrap();
    assert_eq!(plan.before, *local);
    assert_eq!(plan.writes, Snapshot::default());
    assert_eq!(plan.review.applied, None);
    plan
}

fn select(plan: &MergePlan, keys: &[&str]) -> UpstreamRequest {
    UpstreamRequest {
        revision: Some(plan.review.revision.clone()),
        selected: Some(keys.iter().map(|k| k.to_string()).collect()),
    }
}

fn item<'a>(plan: &'a MergePlan, key: &str) -> &'a UpstreamItem {
    plan.review
        .items
        .iter()
        .find(|item| item.key == key)
        .unwrap()
}

fn status<'a>(plan: &'a MergePlan, key: &str) -> &'a str {
    &item(plan, key).status
}

#[test]
fn starting_tracking_preserves_existing_differences_and_leaves_additions_optional() -> Result<()> {
    let mut local = fork(&["main"]);
    local.boards.get_mut("main").unwrap().name = "My invoices".into();
    let mut incoming = fork(&["main", "extra"]);
    let review = preview(&local, None, &incoming);
    assert!(!review.review.has_base);
    assert_eq!(status(&review, "board:main"), "untracked");
    assert_eq!(status(&review, "board:extra"), "add");
    assert!(
        MergePlan::prepare(
            local.clone(),
            None,
            incoming.clone(),
            &select(&review, &["board:main"])
        )
        .is_err()
    );

    let tracking =
        MergePlan::prepare(local.clone(), None, incoming.clone(), &select(&review, &[]))?;
    assert_eq!(tracking.writes, Snapshot::default());
    assert_eq!(tracking.next_base.boards["main"], incoming.boards["main"]);
    incoming.boards.get_mut("main").unwrap().description = "Process refunds".into();
    let review = preview(&local, Some(&tracking.next_base), &incoming);
    assert_eq!(status(&review, "board:extra"), "add");
    let plan = MergePlan::prepare(
        local,
        Some(tracking.next_base),
        incoming,
        &select(&review, &["board:main"]),
    )?;
    assert_eq!(plan.writes.boards.len(), 1);
    assert_eq!(plan.writes.boards["main"].name, "My invoices");
    assert_eq!(plan.writes.boards["main"].description, "Process refunds");
    Ok(())
}

#[test]
fn skipped_changes_remain_available_and_a_later_pull_cannot_overwrite_a_local_rename() -> Result<()>
{
    let base = fork(&["main", "other"]);
    let mut local = base.clone();
    local.boards.get_mut("main").unwrap().name = "Custom".into();
    let mut incoming = base.clone();
    for board in incoming.boards.values_mut() {
        board.description = "New description".into();
    }
    let review = preview(&local, Some(&base), &incoming);
    let main = item(&review, "board:main");
    assert_eq!(main.name, "Custom");
    assert_eq!(main.details, ["Description"]);
    let applied = MergePlan::prepare(
        local.clone(),
        Some(base.clone()),
        incoming.clone(),
        &select(&review, &["board:main"]),
    )?;
    assert_eq!(applied.next_base.boards["main"], incoming.boards["main"]);
    assert_eq!(applied.next_base.boards["other"], base.boards["other"]);
    local.boards.extend(applied.writes.boards);
    assert_eq!(local.boards["main"].name, "Custom");
    let replay = preview(&local, Some(&applied.next_base), &incoming);
    assert_eq!(replay.review.items.len(), 1);
    assert_eq!(status(&replay, "board:other"), "update");

    incoming.boards.get_mut("main").unwrap().name = "Renamed upstream".into();
    let review = preview(&local, Some(&applied.next_base), &incoming);
    assert_eq!(status(&review, "board:main"), "conflict");
    let mixed = select(&review, &["board:other", "board:main"]);
    assert!(MergePlan::prepare(local, Some(applied.next_base), incoming, &mixed).is_err());
    Ok(())
}

#[test]
fn a_deleted_board_is_never_recreated_or_removed_by_a_pull() {
    let base = fork(&["removed", "deleted"]);
    let local = fork(&["removed"]);
    let mut incoming = fork(&["deleted"]);
    incoming.boards.get_mut("deleted").unwrap().name = "Updated".into();
    let review = preview(&local, Some(&base), &incoming);
    assert_eq!(status(&review, "board:removed"), "removed");
    assert_eq!(status(&review, "board:deleted"), "conflict");
    for key in ["board:removed", "board:deleted", "board:unknown"] {
        assert!(
            MergePlan::prepare(
                local.clone(),
                Some(base.clone()),
                incoming.clone(),
                &select(&review, &[key])
            )
            .is_err()
        );
    }
}

#[test]
fn approval_is_bound_to_the_fork_and_all_three_revisions() {
    let original = fork(&[]);
    let incoming = fork(&["main"]);
    let review = preview(&original, Some(&original), &incoming);
    let apply = select(&review, &["board:main"]);
    let prepare =
        |local: &Snapshot, base: &Snapshot, incoming: &Snapshot, request: &UpstreamRequest| {
            MergePlan::prepare(local.clone(), Some(base.clone()), incoming.clone(), request)
        };
    let changed = fork(&["other"]);
    assert!(prepare(&changed, &original, &incoming, &apply).is_err());
    assert!(prepare(&original, &changed, &incoming, &apply).is_err());
    assert!(prepare(&original, &original, &fork(&["main", "other"]), &apply).is_err());
    assert!(
        prepare(
            &original,
            &original,
            &incoming,
            &select(&review, &["board:main", "board:main"])
        )
        .is_err()
    );
    assert!(prepare(&original, &original, &incoming, &select(&review, &[])).is_err());
    let mut unrelated = incoming.clone();
    unrelated.seeds.push("unrelated".into());
    assert!(
        prepare(
            &original,
            &original,
            &unrelated,
            &UpstreamRequest::default()
        )
        .is_err()
    );
    assert!(prepare(&original, &original, &incoming, &apply).is_ok());
}

#[test]
fn new_boards_and_pages_follow_the_seed_chain_without_copying_private_values() -> Result<()> {
    let local = fork(&[]);
    let mut source = Snapshot {
        app_id: "original".into(),
        ..Default::default()
    };
    let mut board = proto::Board {
        id: "main".into(),
        page_ids: vec!["home".into()],
        ..Default::default()
    };
    board
        .internal_refs
        .insert("receipt".into(), "private".into());
    for id in ["token", "runtime"] {
        board.variables.insert(
            id.into(),
            proto::Variable {
                id: id.into(),
                data_type: proto::VariableType::String as i32,
                secret: id == "token",
                runtime_configured: id == "runtime",
                default_value: b"private".to_vec(),
                ..Default::default()
            },
        );
    }
    let mut load = proto::Node {
        id: "load".into(),
        ..Default::default()
    };
    load.pins.insert(
        "password".into(),
        proto::Pin {
            id: "password".into(),
            data_type: proto::VariableType::String as i32,
            options: Some(proto::PinOptions {
                sensitive: Some(true),
                ..Default::default()
            }),
            default_value: b"private".to_vec(),
            ..Default::default()
        },
    );
    board.comments.insert(
        "note".into(),
        proto::Comment {
            id: "note".into(),
            node_id: Some(load.id.clone()),
            ..Default::default()
        },
    );
    board.nodes.insert(load.id.clone(), load);
    source.boards.insert(board.id.clone(), board);
    let mut page = Page::new("home", "Home", "/").with_board_id("main");
    page.on_load_event_id = Some("load".into());
    source.pages.insert(page.id.clone(), page.into());

    let incoming = remap_snapshot(source, &local.app_id, &local.seeds, &[], &[])?;
    let id = |s: &str| derive_lineage_id(&local.seeds, s);
    let board_id = id("main");
    let page_id = id("home");
    let board = &incoming.boards[&board_id];
    assert_eq!(board.page_ids.as_slice(), std::slice::from_ref(&page_id));
    assert_eq!(board.comments["note"].node_id, Some(id("load")));
    assert!(board.internal_refs.is_empty());
    assert!(board.variables.values().all(|v| v.default_value.is_empty()));
    assert!(
        board.nodes[&id("load")].pins[&id("password")]
            .default_value
            .is_empty()
    );
    assert_eq!(incoming.pages[&page_id].board_id.as_ref(), Some(&board_id));
    assert_eq!(incoming.pages[&page_id].on_load_event_id, Some(id("load")));

    let review = preview(&local, Some(&local), &incoming);
    let board_key = format!("board:{board_id}");
    let page_key = format!("page:{page_id}");
    assert_eq!(item(&review, &board_key).details, ["1 node · 2 variables"]);
    assert!(!serde_json::to_string(&review.review)?.contains("private"));
    let apply = |keys: &[&str]| {
        MergePlan::prepare(
            local.clone(),
            Some(local.clone()),
            incoming.clone(),
            &select(&review, keys),
        )
    };
    assert!(apply(&[&page_key]).is_err());
    assert!(
        apply(&[&board_key])?.writes.boards[&board_id]
            .page_ids
            .is_empty()
    );
    let plan = apply(&[&board_key, &page_key])?;
    assert_eq!(plan.writes.pages[&page_id], incoming.pages[&page_id]);
    assert!(plan.writes.boards.contains_key(&board_id));
    Ok(())
}

#[test]
fn a_page_needs_the_new_load_node_even_when_the_parent_board_already_exists() -> Result<()> {
    let local = fork(&["main"]);
    let mut incoming = local.clone();
    let mut page = Page::new("home", "Home", "/").with_board_id("main");
    page.on_load_event_id = Some("load".into());
    incoming.pages.insert(page.id.clone(), page.into());
    let load = proto::Node {
        id: "load".into(),
        start: true,
        ..Default::default()
    };
    let board = incoming.boards.get_mut("main").unwrap();
    board.nodes.insert(load.id.clone(), load);
    let review = preview(&local, Some(&local), &incoming);
    let apply = |keys: &[&str]| {
        MergePlan::prepare(
            local.clone(),
            Some(local.clone()),
            incoming.clone(),
            &select(&review, keys),
        )
    };
    assert!(apply(&["page:home"]).is_err());
    let plan = apply(&["board:main", "page:home"])?;
    assert!(plan.writes.boards["main"].nodes.contains_key("load"));
    Ok(())
}

#[test]
fn download_only_includes_references_used_by_shared_items() -> Result<()> {
    let mut source = fork(&["main"]);
    source.app_id = "original".into();
    let page = Page::new("home", "Home", "/").with_board_id("main");
    source.pages.insert(page.id.clone(), page.into());
    let excluded = proto::App {
        widget_ids: vec!["private-widget".into()],
        ..Default::default()
    };
    let download = super::remap_with_index(
        source,
        "fork",
        &[],
        &["unrelated-event".into()],
        &[],
        &excluded,
    )?;
    assert!(download.related_ids.is_empty());
    assert!(download.widgets.is_empty());
    Ok(())
}

#[test]
fn nested_pin_defaults_cannot_reference_an_unselected_page() -> Result<()> {
    let local = fork(&["main"]);
    let mut incoming = local.clone();
    let page = Page::new("home", "Home", "/").with_board_id("main");
    incoming.pages.insert(page.id.clone(), page.into());
    let pin = proto::Pin {
        id: "target".into(),
        data_type: proto::VariableType::String as i32,
        default_value: serde_json::to_vec(&json!({"targets": ["home/button"]}))?,
        ..Default::default()
    };
    let node = proto::Node {
        id: "goto".into(),
        pins: [(pin.id.clone(), pin)].into(),
        ..Default::default()
    };
    incoming
        .boards
        .get_mut("main")
        .unwrap()
        .nodes
        .insert(node.id.clone(), node);
    let review = preview(&local, Some(&local), &incoming);
    let apply = |keys: &[&str]| {
        MergePlan::prepare(
            local.clone(),
            Some(local.clone()),
            incoming.clone(),
            &select(&review, keys),
        )
    };
    assert!(apply(&["board:main"]).is_err());
    let plan = apply(&["board:main", "page:home"])?;
    assert!(plan.writes.pages.contains_key("home"));
    Ok(())
}

#[test]
fn a_new_page_cannot_take_a_local_route_or_another_selected_route() {
    let base = fork(&["main"]);
    let mut local = base.clone();
    let mut incoming = base.clone();
    let page = |id: &str, route: &str| Page::new(id, id, route).with_board_id("main").into();
    local.pages.insert("custom".into(), page("custom", "/"));
    incoming.pages.insert("home".into(), page("home", "/"));
    for id in ["one", "two"] {
        incoming.pages.insert(id.into(), page(id, "/orders"));
    }
    let review = preview(&local, Some(&base), &incoming);
    assert_eq!(status(&review, "page:home"), "conflict");
    let request = select(&review, &["page:one", "page:two"]);
    assert!(MergePlan::prepare(local, Some(base), incoming, &request).is_err());
}

#[test]
fn page_and_widget_updates_preserve_fork_specific_titles_and_tags() -> Result<()> {
    let mut base = fork(&["main"]);
    let page = Page::new("invoice", "Invoice", "/invoice").with_board_id("main");
    base.pages.insert(page.id.clone(), page.into());
    let mut widget = Widget::new("total", "Total", "root")
        .with_component(SurfaceComponent::new("root", json!({"type": "divider"})));
    base.widgets
        .insert(widget.id.clone(), serde_json::to_vec(&widget)?);
    let mut local = base.clone();
    local.pages.get_mut("invoice").unwrap().title = Some("My invoice".into());
    widget.tags.push("custom".into());
    local
        .widgets
        .insert(widget.id.clone(), serde_json::to_vec(&widget)?);
    let mut incoming = base.clone();
    incoming.pages.get_mut("invoice").unwrap().name = "Receipt".into();
    widget.tags.clear();
    widget.description = Some("Sum of all items".into());
    incoming
        .widgets
        .insert(widget.id.clone(), serde_json::to_vec(&widget)?);
    let review = preview(&local, Some(&base), &incoming);
    assert_eq!(item(&review, "page:invoice").details, ["Name"]);
    assert_eq!(item(&review, "widget:total").details, ["Description"]);
    let plan = MergePlan::prepare(
        local,
        Some(base),
        incoming,
        &select(&review, &["page:invoice", "widget:total"]),
    )?;
    let merged_page = &plan.writes.pages["invoice"];
    assert_eq!(merged_page.title.as_deref(), Some("My invoice"));
    assert_eq!(merged_page.name, "Receipt");
    let merged_widget: Widget = serde_json::from_slice(&plan.writes.widgets["total"])?;
    assert_eq!(merged_widget.tags, ["custom"]);
    assert_eq!(merged_widget.description, widget.description);
    Ok(())
}
