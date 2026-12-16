//! Pages and widgets share a flat component list. Match by ID so an insertion
//! cannot shift a local edit onto a different component.

use flow_like_types::proto::{self, page_content::ContentType};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

type Merge<T> = Result<T, Vec<String>>;

fn choose<T: PartialEq>(base: T, local: T, upstream: T, reason: &str) -> Merge<T> {
    if upstream == base || upstream == local {
        Ok(local)
    } else if local == base {
        Ok(upstream)
    } else {
        Err(vec![reason.into()])
    }
}

fn index<'a, T>(
    entries: &'a [T],
    key: fn(&T) -> Option<&str>,
) -> Merge<(Vec<&'a str>, BTreeMap<&'a str, &'a T>)> {
    let mut order = Vec::with_capacity(entries.len());
    let mut values = BTreeMap::new();
    for entry in entries {
        let Some(id) = key(entry).filter(|k| !k.is_empty()) else {
            return Err(vec!["A document item has no ID.".into()]);
        };
        if values.insert(id, entry).is_some() {
            return Err(vec!["Two document items have the same ID.".into()]);
        }
        order.push(id);
    }
    Ok((order, values))
}

fn merge_list<T: Clone + PartialEq>(
    base: &[T],
    local: &[T],
    upstream: &[T],
    key: fn(&T) -> Option<&str>,
) -> Merge<Vec<T>> {
    let (old_order, old) = index(base, key)?;
    let (local_order, current) = index(local, key)?;
    let (new_order, incoming) = index(upstream, key)?;
    for (id, original) in &old {
        match (current.get(id), incoming.get(id)) {
            (Some(_), None) => {
                return Err(vec![
                    "The original removed an item that may still be in use.".into(),
                ]);
            }
            (None, Some(value)) if value != original => {
                return Err(vec![
                    "The original edited an item deleted in this fork.".into(),
                ]);
            }
            _ => {}
        }
    }
    let order = choose(
        old_order,
        local_order,
        new_order,
        "Both projects changed the order or membership of a list.",
    )?;
    let mut merged = Vec::with_capacity(order.len());
    for id in order {
        let item = choose(
            old.get(id),
            current.get(id),
            incoming.get(id),
            "Both projects edited the same document item.",
        )?
        .ok_or_else(|| vec!["A document item is missing.".to_owned()])?;
        merged.push((*item).clone());
    }
    Ok(merged)
}

fn content_id(item: &proto::PageContent) -> Option<&str> {
    match item.content_type.as_ref()? {
        ContentType::Component(c) => Some(&c.id),
        ContentType::ComponentId(id) => Some(id),
        ContentType::Widget(w) => Some(&w.instance_id),
    }
}

pub(super) fn merge_page(
    base: &proto::Page,
    local: &proto::Page,
    upstream: &proto::Page,
) -> Merge<proto::Page> {
    if local.id.is_empty() || base.id != local.id || upstream.id != local.id {
        return Err(vec!["The page IDs do not match.".into()]);
    }
    if base.board_id != local.board_id || upstream.board_id != local.board_id {
        return Err(vec!["The page moved to another board.".into()]);
    }
    let mut result = local.clone();
    macro_rules! field {
        ($name:ident, $reason:literal) => {
            result
                .$name
                .clone_from(choose(&base.$name, &local.$name, &upstream.$name, $reason)?);
        };
    }
    field!(name, "Both projects renamed the page.");
    field!(title, "Both projects changed the page title.");
    field!(route, "Both projects changed the page route.");
    field!(
        canvas_settings,
        "Both projects changed the canvas settings."
    );
    field!(layout_type, "Both projects changed the page layout.");
    field!(
        attached_element_id,
        "Both projects changed the page attachment."
    );
    field!(meta, "Both projects changed the page metadata.");
    field!(
        on_load_event_id,
        "Both projects changed the page load event."
    );
    field!(
        on_unload_event_id,
        "Both projects changed the page unload event."
    );
    field!(no_cache, "Both projects changed the page cache setting.");
    let interval = |p: &proto::Page| (p.on_interval_event_id.clone(), p.on_interval_seconds);
    (result.on_interval_event_id, result.on_interval_seconds) = choose(
        interval(base),
        interval(local),
        interval(upstream),
        "Both projects changed the page timer.",
    )?;

    result.components = merge_list(
        &base.components,
        &local.components,
        &upstream.components,
        |c| Some(&c.id),
    )?;
    result.content = merge_list(&base.content, &local.content, &upstream.content, content_id)?;
    let component_ids: BTreeSet<_> = result.components.iter().map(|c| &c.id).collect();
    for item in &result.content {
        if let Some(ContentType::ComponentId(id)) = &item.content_type
            && !component_ids.contains(id)
        {
            return Err(vec!["The page references a missing component.".into()]);
        }
    }
    for id in base.widget_refs.keys() {
        if !upstream.widget_refs.contains_key(id) && local.widget_refs.contains_key(id) {
            return Err(vec![
                "The original removed a widget used by the page.".into(),
            ]);
        }
    }
    for (id, widget) in &upstream.widget_refs {
        if let Some(selected) = choose(
            base.widget_refs.get(id),
            local.widget_refs.get(id),
            Some(widget),
            "Both projects changed the same embedded widget.",
        )? {
            result.widget_refs.insert(id.clone(), selected.clone());
        }
    }
    Ok(result)
}

fn widget(bytes: &[u8]) -> Merge<Map<String, Value>> {
    serde_json::from_slice(bytes).map_err(|_| vec!["The widget is not a JSON object.".into()])
}

fn items(value: Option<&Value>) -> Merge<&[Value]> {
    match value {
        None => Ok(&[]),
        Some(Value::Array(entries)) => Ok(entries),
        _ => Err(vec!["A widget list has an invalid format.".into()]),
    }
}

pub(super) fn merge_widget(base: &[u8], local: &[u8], upstream: &[u8]) -> Merge<Vec<u8>> {
    let base = widget(base)?;
    let local = widget(local)?;
    let upstream = widget(upstream)?;
    let id = local.get("id");
    if id.and_then(Value::as_str).is_none_or(str::is_empty)
        || id != base.get("id")
        || id != upstream.get("id")
    {
        return Err(vec!["The widget IDs do not match.".into()]);
    }

    // Keep unrecognized JSON fields. Missing and explicitly null values have different meanings.
    let mut result = local.clone();
    let fields = base.keys().chain(upstream.keys()).collect::<BTreeSet<_>>();
    for name in fields {
        let old = base.get(name);
        let current = local.get(name);
        let incoming = upstream.get(name);
        match name.as_str() {
            "id" | "version" | "createdAt" | "updatedAt" => continue,
            "components" | "actions" | "customizationOptions" | "exposedProps" | "dataModel" => {
                let key: fn(&Value) -> Option<&str> = if name == "dataModel" {
                    |v| v.get("key")?.as_str()
                } else {
                    |v| v.get("id")?.as_str()
                };
                let entries = merge_list(items(old)?, items(current)?, items(incoming)?, key)?;
                if choose(
                    old.is_some(),
                    current.is_some(),
                    incoming.is_some(),
                    "Both projects changed the same widget list.",
                )? {
                    result.insert(name.clone(), Value::Array(entries));
                } else if entries.is_empty() {
                    result.remove(name);
                } else {
                    return Err(vec!["The widget would lose locally edited items.".into()]);
                }
            }
            _ => match choose(
                old,
                current,
                incoming,
                "Both projects edited the same widget field.",
            )? {
                Some(value) => {
                    result.insert(name.clone(), value.clone());
                }
                None => {
                    result.remove(name);
                }
            },
        }
    }
    if let Some(root) = result.get("rootComponentId").and_then(Value::as_str)
        && !root.is_empty()
        && !items(result.get("components"))?
            .iter()
            .any(|c| c.get("id").and_then(Value::as_str) == Some(root))
    {
        return Err(vec!["The widget's root component is missing.".into()]);
    }
    serde_json::to_vec(&result).map_err(|_| vec!["The widget could not be saved.".into()])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn page() -> proto::Page {
        proto::Page {
            id: "page".into(),
            board_id: Some("board".into()),
            components: ["one", "two"]
                .into_iter()
                .map(|id| proto::Component {
                    id: id.into(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn page_follows_component_ids_and_preserves_local_publication_state() {
        let base = page();
        let mut local = base.clone();
        local.title = Some("Local".into());
        local.version = Some(proto::PageVersion {
            major: 2,
            ..Default::default()
        });
        local.components[0].component_json = Some(b"local".to_vec());
        let mut upstream = base.clone();
        upstream.route = "/new".into();
        upstream.components[1].component_json = Some(b"upstream".to_vec());
        upstream.components.reverse();
        let result = merge_page(&base, &local, &upstream).unwrap();
        assert_eq!(result.route, "/new");
        assert_eq!(result.title, local.title);
        assert_eq!(result.version, local.version);
        assert_eq!(result.components[0], upstream.components[0]);
        assert_eq!(result.components[1], local.components[0]);
    }

    #[test]
    fn page_rejects_reparenting_deletions_and_concurrent_component_edits() {
        let base = page();
        let mut local = base.clone();
        local.components[0].component_json = Some(b"local".to_vec());
        let mut upstream = base.clone();
        upstream.board_id = Some("elsewhere".into());
        assert!(merge_page(&base, &local, &upstream).is_err());
        upstream = base.clone();
        upstream.components[0].component_json = Some(b"upstream".to_vec());
        assert!(merge_page(&base, &local, &upstream).is_err());
        upstream.components.remove(0);
        assert!(merge_page(&base, &local, &upstream).is_err());
    }

    fn combine(base: &Value, local: &Value, upstream: &Value) -> Merge<Value> {
        let bytes = merge_widget(
            base.to_string().as_bytes(),
            local.to_string().as_bytes(),
            upstream.to_string().as_bytes(),
        )?;
        Ok(serde_json::from_slice(&bytes).unwrap())
    }

    #[test]
    fn widget_keeps_unknown_fields_timestamps_and_edits_to_other_components() {
        let base = json!({
            "id": "widget", "createdAt": 1, "version": [0, 0, 1],
            "components": [{"id":"a"}, {"id":"b"}]
        });
        let mut local = base.clone();
        local["unknown"] = json!(null);
        local["updatedAt"] = json!(5);
        local["components"][1]["content"] = json!("local");
        let mut upstream = base.clone();
        upstream["createdAt"] = json!(99);
        upstream["version"] = json!([1, 0, 0]);
        upstream["components"][0]["content"] = json!("upstream");
        let merged = combine(&base, &local, &upstream).unwrap();
        assert_eq!(merged.get("unknown"), Some(&Value::Null));
        assert_eq!(merged["components"][0]["content"], "upstream");
        assert_eq!(merged["components"][1]["content"], "local");
        assert_eq!(merged["createdAt"], 1);
        assert_eq!(merged["updatedAt"], 5);
        assert_eq!(merged["version"], local["version"]);
    }

    #[test]
    fn widget_conflicts_on_duplicate_ids_and_deletions() {
        let base = json!({"id":"widget","components":[{"id":"a"}]});
        for list in [json!([{"id":"a"},{"id":"a"}]), json!([])] {
            let mut upstream = base.clone();
            upstream["components"] = list;
            assert!(combine(&base, &base, &upstream).is_err());
        }
    }
}
