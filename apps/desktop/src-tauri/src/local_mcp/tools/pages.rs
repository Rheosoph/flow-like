use super::{
    AppTarget, Ctx, Effect, Tool, app_object, err, native, optional_string, required, segment,
    string, to_json, tool,
};
use crate::functions::a2ui::{page, route, widget};
use crate::functions::app;
use flow_like::a2ui::{
    authoring::lower_components,
    widget::{Page, Widget},
};
use reqwest::Method;
use serde_json::{Map, Value, json};
use std::{collections::HashSet, time::SystemTime};

const MAX_COMPONENTS: usize = 500;

const PAGE_EVENT_FIELDS: &[(&str, &str)] = &[
    ("on_load_event_id", "onLoadEventId"),
    ("on_unload_event_id", "onUnloadEventId"),
    ("on_interval_event_id", "onIntervalEventId"),
];

const WIDGET_FIELDS: &[(&str, &str)] = &[
    ("name", "name"),
    ("description", "description"),
    ("root_component_id", "rootComponentId"),
    ("tags", "tags"),
    ("exposed_props", "exposedProps"),
    ("actions", "actions"),
    ("data_model", "dataModel"),
    ("customization_options", "customizationOptions"),
];

fn path_arg(args: &Value, key: &str) -> Result<String, String> {
    let path = required(args, key, key)?;
    let path = path.trim();
    Ok(if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("/{path}")
    })
}

fn slug_route(name: &str) -> String {
    let slug = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>();
    let slug = slug
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if slug.is_empty() {
        "/page".into()
    } else {
        format!("/{slug}")
    }
}

fn components_of(args: &Value) -> Result<Option<Vec<Value>>, String> {
    let Some(raw) = args.get("components") else {
        return Ok(None);
    };
    let list = raw
        .as_array()
        .ok_or("components must be an array of component objects.")?;
    if list.len() > MAX_COMPONENTS {
        return Err(format!(
            "components has {} entries; the limit is {MAX_COMPONENTS}.",
            list.len()
        ));
    }
    let (lowered, errors) = lower_components(list.clone());
    if !errors.is_empty() {
        return Err(format!(
            "Invalid components: {}",
            errors
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("; ")
        ));
    }
    Ok(Some(lowered))
}

fn child_ids(component: &Value) -> Vec<String> {
    let mut ids = component
        .pointer("/component/children/explicitList")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if let Some(id) = component
        .pointer("/component/children/template/componentId")
        .and_then(Value::as_str)
    {
        ids.push(id.to_owned());
    }
    ids
}

fn validate_tree(components: &[Value], root: &str) -> Result<(), String> {
    let mut ids = HashSet::new();
    for component in components {
        let id = component
            .get("id")
            .and_then(Value::as_str)
            .ok_or("Every component needs a string id.")?;
        if !ids.insert(id.to_owned()) {
            return Err(format!("Duplicate component id '{id}'."));
        }
    }
    if !components.is_empty() && !ids.contains(root) {
        return Err(format!(
            "components must include the root component with id '{root}'."
        ));
    }
    for component in components {
        for child in child_ids(component) {
            if !ids.contains(&child) {
                return Err(format!(
                    "Component '{}' references missing child '{child}'.",
                    component["id"].as_str().unwrap_or_default()
                ));
            }
        }
    }
    Ok(())
}

fn merge_components(existing: &Value, incoming: Vec<Value>, remove: &[String]) -> Vec<Value> {
    let mut merged = existing.as_array().cloned().unwrap_or_default();
    for component in incoming {
        let id = component.get("id").and_then(Value::as_str);
        match merged
            .iter()
            .position(|held| held.get("id").and_then(Value::as_str) == id)
        {
            Some(index) => merged[index] = component,
            None => merged.push(component),
        }
    }
    merged.retain(|held| {
        !held
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|id| remove.iter().any(|gone| gone == id))
    });
    merged
}

fn removed_ids(args: &Value) -> Vec<String> {
    args.get("remove_component_ids")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn replace_components(slot: &mut Value, args: &Value, root: &str) -> Result<(), String> {
    let incoming = components_of(args)?;
    let remove = removed_ids(args);
    let merge = optional_string(args, "components_mode").as_deref() == Some("merge");
    if incoming.is_none() && remove.is_empty() {
        return Ok(());
    }
    let next = if merge || incoming.is_none() {
        merge_components(slot, incoming.unwrap_or_default(), &remove)
    } else {
        incoming.unwrap_or_default()
    };
    validate_tree(&next, root)?;
    *slot = Value::Array(next);
    Ok(())
}

fn set_text(object: &mut Map<String, Value>, key: &str, value: Option<&str>) {
    if let Some(value) = value {
        object.insert(key.into(), json!(value));
    }
}

fn apply_page_edits(page: &mut Value, args: &Value) -> Result<(), String> {
    let object = page
        .as_object_mut()
        .ok_or("The stored page is not an object.")?;
    set_text(object, "name", string(args, "name", "name"));
    set_text(object, "title", string(args, "title", "title"));
    if string(args, "route", "route").is_some() {
        object.insert("route".into(), json!(path_arg(args, "route")?));
    }
    for (snake, camel) in PAGE_EVENT_FIELDS {
        match args.get(*snake) {
            Some(Value::String(id)) if !id.trim().is_empty() => {
                object.insert((*camel).into(), json!(id.trim()));
            }
            Some(Value::String(_) | Value::Null) => {
                object.remove(*camel);
            }
            Some(_) => {
                return Err(format!(
                    "{snake} must be an event id string, or '' to clear."
                ));
            }
            None => {}
        }
    }
    match args.get("on_interval_seconds").and_then(Value::as_u64) {
        Some(0) => {
            object.remove("onIntervalSeconds");
        }
        Some(seconds) => {
            object.insert("onIntervalSeconds".into(), json!(seconds));
        }
        None => {}
    }
    if let Some(no_cache) = args.get("no_cache").and_then(Value::as_bool) {
        object.insert("noCache".into(), json!(no_cache));
    }
    if let Some(canvas) = args.get("canvas_settings") {
        let additions = canvas
            .as_object()
            .ok_or("canvas_settings must be an object (backgroundColor, backgroundImage, padding, customCss).")?;
        let slot = object
            .entry("canvasSettings")
            .or_insert_with(|| Value::Object(Map::new()));
        if !slot.is_object() {
            *slot = Value::Object(Map::new());
        }
        if let Some(settings) = slot.as_object_mut() {
            settings.extend(additions.clone());
        }
    }
    let slot = object
        .entry("components")
        .or_insert_with(|| Value::Array(Vec::new()));
    replace_components(slot, args, "root")
}

fn finish_page(mut page: Value) -> Result<Page, String> {
    let mut typed: Page = serde_json::from_value(page.take())
        .map_err(|error| format!("The page is not valid after the edit: {error}"))?;
    typed.updated_at = SystemTime::now();
    Ok(typed)
}

fn board_query(board_id: Option<&str>) -> String {
    board_id
        .map(|id| format!("?board_id={}", segment(id)))
        .unwrap_or_default()
}

async fn read_page(
    target: &AppTarget,
    page_id: &str,
    board_id: Option<&str>,
) -> Result<Value, String> {
    let value = if target.local {
        to_json(
            page::get_page(
                target.app(),
                target.app_id.clone(),
                page_id.to_owned(),
                board_id.map(str::to_owned),
                None,
            )
            .await
            .map_err(err)?,
        )?
    } else {
        target
            .hub(
                Method::GET,
                &format!("/pages/{}{}", segment(page_id), board_query(board_id)),
                None,
            )
            .await?
    };
    if value.get("id").and_then(Value::as_str) != Some(page_id) {
        return Err(format!(
            "Page '{page_id}' was not found in app {}.",
            target.app_id
        ));
    }
    Ok(value)
}

/// Online apps: the hub write is the outcome. A failed local mirror update must not turn a saved
/// page into an error the agent retries (a retried create_page would duplicate the page).
async fn persist_page(target: &AppTarget, page: Page) -> Result<Value, String> {
    if target.local {
        return to_json(
            page::update_page(target.app(), target.app_id.clone(), page)
                .await
                .map_err(err)?,
        );
    }
    let sent = to_json(&page)?;
    target
        .hub(
            Method::PUT,
            &format!("/pages/{}", segment(&page.id)),
            Some(&json!({"page": sent})),
        )
        .await?;
    let page_id = page.id.clone();
    if let Err(error) = page::update_page(target.app(), target.app_id.clone(), page).await {
        tracing::debug!(
            "Local MCP: page {page_id} saved on the hub, local copy not updated: {error}"
        );
    }
    Ok(sent)
}

fn page_summary(page: &Value) -> Value {
    json!({
        "page_id": page.get("id"),
        "board_id": page.get("boardId"),
        "name": page.get("name"),
        "route": page.get("route"),
        "title": page.get("title"),
        "component_count": page.get("components").and_then(Value::as_array).map(Vec::len),
    })
}

async fn list_pages(ctx: Ctx, args: Value) -> Result<Value, String> {
    let target = AppTarget::resolve(&ctx, &args).await?;
    let board = optional_string(&args, "board_id");
    let pages = if target.local {
        to_json(
            page::get_pages(target.app(), target.app_id.clone(), board.clone())
                .await
                .map_err(err)?,
        )?
    } else {
        target
            .hub(
                Method::GET,
                &format!("/pages{}", board_query(board.as_deref())),
                None,
            )
            .await?
    };
    Ok(json!({"app_id": target.app_id, "offline": target.local, "pages": pages}))
}

async fn get_page(ctx: Ctx, args: Value) -> Result<Value, String> {
    let target = AppTarget::resolve(&ctx, &args).await?;
    let page_id = required(&args, "page_id", "pageId")?;
    let board = optional_string(&args, "board_id");
    let page = read_page(&target, &page_id, board.as_deref()).await?;
    Ok(json!({"app_id": target.app_id, "offline": target.local, "page": page}))
}

async fn default_board(target: &AppTarget) -> Result<String, String> {
    let record = if target.local {
        to_json(
            app::get_app(target.app(), target.app_id.clone())
                .await
                .map_err(err)?,
        )?
    } else {
        target.hub(Method::GET, "", None).await?
    };
    record
        .get("boards")
        .and_then(Value::as_array)
        .and_then(|boards| boards.first())
        .and_then(|board| board.as_str().map(str::to_owned))
        .ok_or_else(|| {
            format!(
                "App {} has no board to attach the page to. Pass board_id.",
                target.app_id
            )
        })
}

async fn create_page(ctx: Ctx, args: Value) -> Result<Value, String> {
    let target = AppTarget::resolve(&ctx, &args).await?;
    let name = required(&args, "name", "name")?;
    let route = optional_string(&args, "route")
        .map(|_| path_arg(&args, "route"))
        .transpose()?
        .unwrap_or_else(|| slug_route(&name));
    let board_id = match optional_string(&args, "board_id") {
        Some(board) => board,
        None => default_board(&target).await?,
    };
    let page_id = flow_like_types::create_id();
    if target.local {
        page::create_page(
            target.app(),
            target.app_id.clone(),
            page_id.clone(),
            name.clone(),
            route.clone(),
            board_id.clone(),
            optional_string(&args, "title"),
        )
        .await
        .map_err(err)?;
    }
    let mut value = to_json(Page::new(&page_id, &name, &route).with_board_id(&board_id))?;
    value["components"] = json!([{
        "id": "root",
        "style": {"className": "flex-1 h-full overflow-auto"},
        "component": {"type": "column", "gap": "8px", "children": {"explicitList": []}},
    }]);
    apply_page_edits(&mut value, &args)?;
    let stored = persist_page(&target, finish_page(value)?).await?;
    Ok(
        json!({"status": "ok", "app_id": target.app_id, "offline": target.local, "page": page_summary(&stored)}),
    )
}

async fn update_page(ctx: Ctx, args: Value) -> Result<Value, String> {
    let target = AppTarget::resolve(&ctx, &args).await?;
    let page_id = required(&args, "page_id", "pageId")?;
    let board = optional_string(&args, "board_id");
    let mut value = read_page(&target, &page_id, board.as_deref()).await?;
    apply_page_edits(&mut value, &args)?;
    let stored = persist_page(&target, finish_page(value)?).await?;
    Ok(
        json!({"status": "ok", "app_id": target.app_id, "offline": target.local, "page": page_summary(&stored)}),
    )
}

async fn delete_page(ctx: Ctx, args: Value) -> Result<Value, String> {
    let target = AppTarget::resolve(&ctx, &args).await?;
    let page_id = required(&args, "page_id", "pageId")?;
    let board = optional_string(&args, "board_id");
    let current = read_page(&target, &page_id, board.as_deref()).await?;
    let board_id = board
        .or_else(|| {
            current
                .get("boardId")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .ok_or_else(|| format!("Page '{page_id}' has no board; pass board_id."))?;
    page::delete_page(
        target.app(),
        target.app_id.clone(),
        page_id.clone(),
        board_id.clone(),
    )
    .await
    .map_err(err)?;
    if !target.local {
        target
            .hub(
                Method::DELETE,
                &format!(
                    "/pages/{}{}",
                    segment(&page_id),
                    board_query(Some(&board_id))
                ),
                None,
            )
            .await?;
    }
    Ok(json!({"status": "ok", "deleted_page_id": page_id, "offline": target.local}))
}

async fn list_routes(ctx: Ctx, args: Value) -> Result<Value, String> {
    let target = AppTarget::resolve(&ctx, &args).await?;
    let routes = if target.local {
        to_json(
            route::get_app_routes(target.app(), target.app_id.clone())
                .await
                .map_err(err)?,
        )?
    } else {
        target.hub(Method::GET, "/routes", None).await?
    };
    Ok(json!({"app_id": target.app_id, "offline": target.local, "routes": routes}))
}

async fn set_route(ctx: Ctx, args: Value) -> Result<Value, String> {
    let target = AppTarget::resolve(&ctx, &args).await?;
    let path = path_arg(&args, "path")?;
    let event_id = required(&args, "event_id", "eventId")?;
    if !target.local {
        target
            .hub(
                Method::POST,
                "/routes",
                Some(&json!({"path": path, "eventId": event_id, "isDefault": path == "/"})),
            )
            .await?;
    }
    let local = route::set_app_route(
        target.app(),
        target.app_id.clone(),
        path.clone(),
        event_id.clone(),
    )
    .await;
    if target.local {
        local.map_err(err)?;
    }
    Ok(
        json!({"status": "ok", "app_id": target.app_id, "path": path, "event_id": event_id, "offline": target.local}),
    )
}

async fn delete_route(ctx: Ctx, args: Value) -> Result<Value, String> {
    let target = AppTarget::resolve(&ctx, &args).await?;
    let path = optional_string(&args, "path")
        .map(|_| path_arg(&args, "path"))
        .transpose()?;
    let event_id = optional_string(&args, "event_id");
    if path.is_none() && event_id.is_none() {
        return Err("Pass path or event_id to identify the route to delete.".into());
    }
    if !target.local {
        let hub_id = match (&event_id, &path) {
            (Some(event), _) => event.clone(),
            (None, Some(path)) => target
                .hub(
                    Method::GET,
                    &format!("/routes/by-path?path={}", segment(path)),
                    None,
                )
                .await?
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| format!("No route with path '{path}' exists on the hub."))?,
            (None, None) => String::new(),
        };
        target
            .hub(
                Method::DELETE,
                &format!("/routes/{}", segment(&hub_id)),
                None,
            )
            .await?;
    }
    let local = match (&event_id, &path) {
        (Some(event), _) => {
            route::delete_app_route_by_event(target.app(), target.app_id.clone(), event.clone())
                .await
        }
        (None, Some(path)) => {
            route::delete_app_route_by_path(target.app(), target.app_id.clone(), path.clone()).await
        }
        (None, None) => Ok(()),
    };
    if target.local {
        local.map_err(err)?;
    }
    Ok(
        json!({"status": "ok", "app_id": target.app_id, "path": path, "event_id": event_id, "offline": target.local}),
    )
}

fn widget_summary(widget: &Value) -> Value {
    json!({
        "id": widget.get("id"),
        "name": widget.get("name"),
        "description": widget.get("description"),
        "tags": widget.get("tags"),
        "version": widget.get("version"),
        "component_count": widget.get("components").and_then(Value::as_array).map(Vec::len),
    })
}

async fn read_widget(target: &AppTarget, widget_id: &str) -> Result<Value, String> {
    if target.local {
        to_json(
            widget::get_widget(
                target.app(),
                target.app_id.clone(),
                widget_id.to_owned(),
                None,
            )
            .await
            .map_err(err)?,
        )
    } else {
        target
            .hub(
                Method::GET,
                &format!("/widgets/{}", segment(widget_id)),
                None,
            )
            .await
    }
}

async fn persist_widget(target: &AppTarget, widget: Widget) -> Result<(), String> {
    if target.local {
        return widget::update_widget(target.app(), target.app_id.clone(), widget)
            .await
            .map_err(err);
    }
    target
        .hub(
            Method::PUT,
            &format!("/widgets/{}", segment(&widget.id)),
            Some(&json!({"widget": widget})),
        )
        .await?;
    let widget_id = widget.id.clone();
    if let Err(error) = widget::update_widget(target.app(), target.app_id.clone(), widget).await {
        tracing::debug!(
            "Local MCP: widget {widget_id} saved on the hub, local copy not updated: {error}"
        );
    }
    Ok(())
}

fn apply_widget_edits(value: &mut Value, args: &Value) -> Result<(), String> {
    let object = value
        .as_object_mut()
        .ok_or("The stored widget is not an object.")?;
    for (snake, camel) in WIDGET_FIELDS {
        if let Some(field) = args.get(*snake) {
            object.insert((*camel).into(), field.clone());
        }
    }
    let root = object
        .get("rootComponentId")
        .and_then(Value::as_str)
        .unwrap_or("root")
        .to_owned();
    let slot = object
        .entry("components")
        .or_insert_with(|| Value::Array(Vec::new()));
    replace_components(slot, args, &root)
}

fn finish_widget(value: Value) -> Result<Widget, String> {
    let mut widget: Widget = serde_json::from_value(value)
        .map_err(|error| format!("The widget is not valid after the edit: {error}"))?;
    widget.updated_at = SystemTime::now();
    Ok(widget)
}

async fn list_widgets(ctx: Ctx, args: Value) -> Result<Value, String> {
    let target = AppTarget::resolve(&ctx, &args).await?;
    let widgets = if target.local {
        let all = to_json(
            widget::get_widgets(target.app(), target.app_id.clone())
                .await
                .map_err(err)?,
        )?;
        Value::Array(
            all.as_array()
                .map(|list| list.iter().map(widget_summary).collect())
                .unwrap_or_default(),
        )
    } else {
        target.hub(Method::GET, "/widgets", None).await?
    };
    Ok(json!({"app_id": target.app_id, "offline": target.local, "widgets": widgets}))
}

async fn get_widget(ctx: Ctx, args: Value) -> Result<Value, String> {
    let target = AppTarget::resolve(&ctx, &args).await?;
    let widget_id = required(&args, "widget_id", "widgetId")?;
    let widget = read_widget(&target, &widget_id).await?;
    Ok(json!({"app_id": target.app_id, "offline": target.local, "widget": widget}))
}

async fn create_widget(ctx: Ctx, args: Value) -> Result<Value, String> {
    let target = AppTarget::resolve(&ctx, &args).await?;
    let name = required(&args, "name", "name")?;
    let widget_id = flow_like_types::create_id();
    let created = widget::create_widget(
        target.app(),
        target.app_id.clone(),
        widget_id.clone(),
        name,
        optional_string(&args, "description"),
    )
    .await
    .map_err(err)?;
    let mut value = to_json(created)?;
    value["components"] = json!([{
        "id": "root",
        "style": {"className": "flex-1 h-full overflow-auto"},
        "component": {"type": "column", "gap": "8px", "children": {"explicitList": []}},
    }]);
    apply_widget_edits(&mut value, &args)?;
    persist_widget(&target, finish_widget(value)?).await?;
    Ok(
        json!({"status": "ok", "app_id": target.app_id, "widget_id": widget_id, "offline": target.local}),
    )
}

async fn update_widget(ctx: Ctx, args: Value) -> Result<Value, String> {
    let target = AppTarget::resolve(&ctx, &args).await?;
    let widget_id = required(&args, "widget_id", "widgetId")?;
    let mut value = read_widget(&target, &widget_id).await?;
    apply_widget_edits(&mut value, &args)?;
    persist_widget(&target, finish_widget(value)?).await?;
    Ok(
        json!({"status": "ok", "app_id": target.app_id, "widget_id": widget_id, "offline": target.local}),
    )
}

async fn delete_widget(ctx: Ctx, args: Value) -> Result<Value, String> {
    let target = AppTarget::resolve(&ctx, &args).await?;
    let widget_id = required(&args, "widget_id", "widgetId")?;
    if !target.local {
        target
            .hub(
                Method::DELETE,
                &format!("/widgets/{}", segment(&widget_id)),
                None,
            )
            .await?;
    }
    let local = widget::delete_widget(target.app(), target.app_id.clone(), widget_id.clone()).await;
    if target.local {
        local.map_err(err)?;
    }
    Ok(json!({"status": "ok", "deleted_widget_id": widget_id, "offline": target.local}))
}

async fn inspect_ui(ctx: Ctx, args: Value) -> Result<Value, String> {
    AppTarget::resolve(&ctx, &args).await?;
    native(&ctx, "ui_inspect", &args).await
}

fn components_schema() -> Value {
    json!({
        "type": "array",
        "items": {"type": "object"},
        "description": "Flat component list, parents referencing children by id (e.g. {\"id\":\"title\",\"type\":\"text\",\"content\":\"Hi\"}, {\"id\":\"root\",\"type\":\"column\",\"children\":[\"title\"]}). Plain values are wrapped into bound values automatically; the stored form from get_page is accepted too. See a2ui_guide for component types and props."
    })
}

fn page_edit_properties() -> Value {
    json!({
        "name": {"type": "string"},
        "title": {"type": "string", "description": "Browser/window title."},
        "route": {"type": "string", "description": "Page route such as /dashboard."},
        "components": components_schema(),
        "components_mode": {"type": "string", "enum": ["replace", "merge"], "description": "replace (default) swaps the whole tree and needs a component with id 'root'; merge upserts the given components by id and keeps the rest."},
        "remove_component_ids": {"type": "array", "items": {"type": "string"}, "description": "Component ids to delete (also detach them from their parent's children)."},
        "canvas_settings": {"type": "object", "description": "Merged into the page canvas: backgroundColor, backgroundImage, padding, customCss."},
        "on_load_event_id": {"type": "string", "description": "Board event (node id) run when the page opens; '' clears."},
        "on_unload_event_id": {"type": "string", "description": "Board event run when the user leaves; '' clears."},
        "on_interval_event_id": {"type": "string", "description": "Board event run every on_interval_seconds; '' clears."},
        "on_interval_seconds": {"type": "integer", "description": "Interval for on_interval_event_id; 0 clears."},
        "no_cache": {"type": "boolean", "description": "Do not replay the last rendered output while onLoad refreshes."},
    })
}

fn widget_edit_properties() -> Value {
    json!({
        "name": {"type": "string"},
        "description": {"type": "string"},
        "components": components_schema(),
        "components_mode": {"type": "string", "enum": ["replace", "merge"]},
        "remove_component_ids": {"type": "array", "items": {"type": "string"}},
        "root_component_id": {"type": "string", "description": "Default 'root'."},
        "tags": {"type": "array", "items": {"type": "string"}},
        "exposed_props": {"type": "array", "items": {"type": "object"}, "description": "Props pages can set when placing the widget."},
        "actions": {"type": "array", "items": {"type": "object"}, "description": "Widget actions that pages bind to board events."},
        "data_model": {"type": "array", "items": {"type": "object"}},
        "customization_options": {"type": "array", "items": {"type": "object"}},
    })
}

pub(super) fn tools() -> Vec<Tool> {
    vec![
        tool(
            "list_pages",
            Effect::Read,
            "List an app's UI pages with id, board, name and route.",
            app_object(
                json!({"board_id": {"type": "string", "description": "Only pages of this board."}}),
                &[],
            ),
            list_pages,
        ),
        tool(
            "get_page",
            Effect::Read,
            "Read one page: route, title, canvas settings, onLoad/unload/interval board events and its flat component list, in a form update_page accepts back.",
            app_object(
                json!({
                    "page_id": {"type": "string"},
                    "board_id": {"type": "string", "description": "Optional; found automatically."},
                }),
                &["page_id"],
            ),
            get_page,
        )
        .large(),
        tool(
            "create_page",
            Effect::Write,
            "Create a UI page on a board, optionally with components. Page actions and onLoad events trigger events of the page's board; list them with inspect_app and bind them with on_load_event_id or component actions.",
            app_object(
                {
                    let mut properties = page_edit_properties();
                    properties["board_id"] = json!({"type": "string", "description": "Board that owns the page and its events. Defaults to the app's first board."});
                    properties
                },
                &["name"],
            ),
            create_page,
        ),
        tool(
            "update_page",
            Effect::Write,
            "Change a page. Only the fields passed change, so title, route, canvas settings or board events can be set without resending components. Component actions name board events; see a2ui_guide and use inspect_ui for real ids.",
            app_object(
                {
                    let mut properties = page_edit_properties();
                    properties["page_id"] = json!({"type": "string"});
                    properties["board_id"] = json!({"type": "string", "description": "Optional; found automatically."});
                    properties
                },
                &["page_id"],
            ),
            update_page,
        ),
        tool(
            "delete_page",
            Effect::Destructive,
            "Delete a page. Online apps delete it on the hub too.",
            app_object(
                json!({"page_id": {"type": "string"}, "board_id": {"type": "string"}}),
                &["page_id"],
            ),
            delete_page,
        ),
        tool(
            "list_routes",
            Effect::Read,
            "List the app's routes, each mapping a URL path to the board event that serves it.",
            app_object(json!({}), &[]),
            list_routes,
        ),
        tool(
            "set_route",
            Effect::Write,
            "Map a route path (e.g. /api/hello or /) to a board event. A path can serve one event.",
            app_object(
                json!({
                    "path": {"type": "string"},
                    "event_id": {"type": "string", "description": "Event id from inspect_app."},
                }),
                &["path", "event_id"],
            ),
            set_route,
        ),
        tool(
            "delete_route",
            Effect::Destructive,
            "Remove a route by its path or by its event id; the event itself stays.",
            app_object(
                json!({"path": {"type": "string"}, "event_id": {"type": "string"}}),
                &[],
            ),
            delete_route,
        ),
        tool(
            "list_widgets",
            Effect::Read,
            "List the reusable widgets defined in an app. Package widgets are listed by inspect_ui.",
            app_object(json!({}), &[]),
            list_widgets,
        ),
        tool(
            "get_widget",
            Effect::Read,
            "Read one widget with its components, exposed props and actions.",
            app_object(json!({"widget_id": {"type": "string"}}), &["widget_id"]),
            get_widget,
        )
        .large(),
        tool(
            "create_widget",
            Effect::Write,
            "Create a reusable widget (a component tree pages can place), optionally with components, exposed props and actions.",
            app_object(widget_edit_properties(), &["name"]),
            create_widget,
        ),
        tool(
            "update_widget",
            Effect::Write,
            "Change a widget. Only the fields passed change; components follow the same rules as update_page.",
            app_object(
                {
                    let mut properties = widget_edit_properties();
                    properties["widget_id"] = json!({"type": "string"});
                    properties
                },
                &["widget_id"],
            ),
            update_widget,
        ),
        tool(
            "delete_widget",
            Effect::Destructive,
            "Delete a widget from the app. Pages that place it lose it.",
            app_object(json!({"widget_id": {"type": "string"}}), &["widget_id"]),
            delete_widget,
        ),
        tool(
            "inspect_ui",
            Effect::Read,
            "Inspect an app's UI: real page, component, action, binding and widget ids, including package widgets. operation: list (default), page (needs page_id), widgets, widget (needs widget_selector).",
            app_object(
                json!({
                    "operation": {"type": "string", "enum": ["list", "page", "widgets", "widget"]},
                    "page_id": {"type": "string"},
                    "board_id": {"type": "string"},
                    "widget_selector": {"type": "string", "description": "Widget id or name."},
                }),
                &[],
            ),
            inspect_ui,
        ),
    ]
}
