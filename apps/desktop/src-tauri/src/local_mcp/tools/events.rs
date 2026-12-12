use super::{
    AppTarget, Ctx, Effect, Tool, app_object, err, native, required, segment, to_json, tool,
};
use crate::functions::flow::event;
use reqwest::Method;
use serde_json::{Value, json};

fn version(args: &Value) -> Result<Option<(u32, u32, u32)>, String> {
    let Some(value) = args.get("version").filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let parts = value
        .as_array()
        .filter(|parts| parts.len() == 3)
        .map(|parts| {
            parts
                .iter()
                .map(|part| part.as_u64().and_then(|part| u32::try_from(part).ok()))
                .collect::<Option<Vec<_>>>()
        })
        .and_then(|parts| parts)
        .ok_or_else(|| format!("version must be [major, minor, patch] integers, got {value}."))?;
    Ok(Some((parts[0], parts[1], parts[2])))
}

fn version_query(version: Option<(u32, u32, u32)>) -> String {
    version.map_or_else(String::new, |(major, minor, patch)| {
        format!("?version={major}_{minor}_{patch}")
    })
}

async fn list_events(ctx: Ctx, args: Value) -> Result<Value, String> {
    let target = AppTarget::resolve(&ctx, &args).await?;
    let events = if target.local {
        to_json(
            event::get_events(target.app(), target.app_id.clone())
                .await
                .map_err(err)?,
        )?
    } else {
        target.hub(Method::GET, "/events", None).await?
    };
    Ok(json!({"app_id": target.app_id, "offline": target.local, "events": events}))
}

async fn get_event(ctx: Ctx, args: Value) -> Result<Value, String> {
    let target = AppTarget::resolve(&ctx, &args).await?;
    let event_id = required(&args, "event_id", "eventId")?;
    let version = version(&args)?;
    let found = if target.local {
        to_json(
            event::get_event(target.app(), target.app_id.clone(), event_id, version)
                .await
                .map_err(err)?,
        )?
    } else {
        target
            .hub(
                Method::GET,
                &format!("/events/{}{}", segment(&event_id), version_query(version)),
                None,
            )
            .await?
    };
    Ok(json!({"app_id": target.app_id, "offline": target.local, "event": found}))
}

async fn validate_event(ctx: Ctx, args: Value) -> Result<Value, String> {
    let target = AppTarget::resolve(&ctx, &args).await?;
    let event_id = required(&args, "event_id", "eventId")?;
    let version = version(&args)?;
    if target.local {
        event::validate_event(
            target.app(),
            target.app_id.clone(),
            event_id.clone(),
            version,
        )
        .await
        .map_err(|error| format!("Event '{event_id}' is invalid: {error}"))?;
    } else {
        target
            .hub(
                Method::POST,
                &format!("/events/{}/validate", segment(&event_id)),
                Some(&json!({"version": version})),
            )
            .await?;
    }
    Ok(json!({"status": "ok", "event_id": event_id, "valid": true}))
}

async fn upsert_event(ctx: Ctx, args: Value) -> Result<Value, String> {
    native(&ctx, "upsert_event", &args).await
}

async fn delete_event(ctx: Ctx, args: Value) -> Result<Value, String> {
    required(&args, "event_id", "eventId")?;
    native(&ctx, "delete_event", &args).await
}

async fn set_page_load_event(ctx: Ctx, args: Value) -> Result<Value, String> {
    native(&ctx, "set_page_load_event", &args).await
}

pub(super) fn tools() -> Vec<Tool> {
    vec![
        tool(
            "list_events",
            Effect::Read,
            "List the events of an app: each event's id, name, type, active flag, route-relevant settings, and the board and node it is bound to (or the page it renders).",
            app_object(json!({}), &[]),
            list_events,
        ),
        tool(
            "get_event",
            Effect::Read,
            "Read one event with its full configuration, bound board/node, inputs and version.",
            app_object(
                json!({
                    "event_id": {"type": "string"},
                    "version": {"type": "array", "items": {"type": "integer"}, "minItems": 3, "maxItems": 3, "description": "Optional [major, minor, patch]; latest when omitted."},
                }),
                &["event_id"],
            ),
            get_event,
        ),
        tool(
            "validate_event",
            Effect::Read,
            "Check that an event is runnable: its board and entry node still exist and its inputs match the entry node's payload pins.",
            app_object(
                json!({
                    "event_id": {"type": "string"},
                    "version": {"type": "array", "items": {"type": "integer"}, "minItems": 3, "maxItems": 3, "description": "Optional [major, minor, patch]; latest when omitted."},
                }),
                &["event_id"],
            ),
            validate_event,
        ),
        tool(
            "upsert_event",
            Effect::Write,
            "Create or update an event. A workflow event binds to an event entry node (events_simple, events_generic or events_chat) on a board via board_id + node_id, where the node is the FlowScript event function that runs when the event fires. A page event binds to a page via page_id and renders it; its route maps a URL path such as /home to that page. The board must already contain the connected entry node.",
            app_object(
                json!({
                    "event_id": {"type": "string", "description": "Existing event to update. Omit to create."},
                    "name": {"type": "string", "description": "Event name."},
                    "description": {"type": "string"},
                    "board_id": {"type": "string", "description": "Workflow event: board holding the entry node."},
                    "node_id": {"type": "string", "description": "Workflow event: entry node id. Mutually exclusive with page_id."},
                    "page_id": {"type": "string", "description": "Page event: page to render; makes the event type page. Mutually exclusive with node_id."},
                    "event_type": {"type": "string", "description": "Workflow event only; must fit the entry node. events_simple: quick_action (default), api, cron, daemon, deeplink, rest, mcp. events_generic: generic_form (default), api, deeplink. events_chat: simple_chat (default), discord, telegram, teams."},
                    "route": {"type": "string", "description": "URL path the event or page is reachable at, for example /weather."},
                    "config": {"type": "object", "description": "Overrides merged over the event type's default configuration."},
                    "cron_expression": {"type": "string", "description": "Cron events: 5- or 6-field recurring schedule. Exclusive with scheduled_for."},
                    "scheduled_for": {"type": "object", "properties": {"date": {"type": "string", "description": "YYYY-MM-DD"}, "time": {"type": "string", "description": "HH:mm"}}, "required": ["date", "time"], "description": "Cron events: one-time run in local wall time."},
                    "timezone": {"type": "string", "description": "IANA timezone for cron events, default UTC."},
                    "execution_mode": {"type": "string", "enum": ["Local", "Remote"], "description": "Where the event runs. Local or Remote boards force their own mode."},
                    "active": {"type": "boolean", "description": "Default true."},
                }),
                &["name"],
            ),
            upsert_event,
        ),
        tool(
            "set_page_load_event",
            Effect::Write,
            "Wire a page to run a workflow when it opens, on a timer, or when it closes. Each id is an events_simple entry node on the page's board.",
            app_object(
                json!({
                    "page_id": {"type": "string"},
                    "on_load_event_id": {"type": "string", "description": "Entry node id to run when the page opens."},
                    "on_unload_event_id": {"type": "string", "description": "Entry node id to run when the page closes."},
                    "on_interval_event_id": {"type": "string", "description": "Entry node id to run repeatedly."},
                    "on_interval_seconds": {"type": "integer", "minimum": 1, "description": "Interval for on_interval_event_id."},
                    "no_cache": {"type": "boolean", "description": "Show a loading state until the load event renders instead of replaying the last output."},
                    "board_id": {"type": "string", "description": "The page's board, as a safeguard."},
                }),
                &["page_id", "on_load_event_id"],
            ),
            set_page_load_event,
        ),
        tool(
            "delete_event",
            Effect::Destructive,
            "Delete an event and its route mapping. The board and node it pointed at are untouched.",
            app_object(json!({"event_id": {"type": "string"}}), &["event_id"]),
            delete_event,
        ),
    ]
}
