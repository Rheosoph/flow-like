//! The hub's whole documented API for online features no dedicated tool covers: search its
//! OpenAPI document, then call an endpoint as the signed-in account.

use super::{Ctx, Effect, Tool, err, limit, object, required, session, signed_in_session, tool};
use reqwest::Method;
use serde_json::{Map, Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};

const SPEC_TTL: Duration = Duration::from_secs(600);
const MAX_SPEC_BYTES: usize = 32 * 1024 * 1024;
const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;
const SCHEMA_DEPTH: usize = 4;
const MAX_SCHEMA_CHARS: usize = 12_000;
const METHODS: [&str; 5] = ["get", "post", "put", "patch", "delete"];

type SpecCache = Mutex<HashMap<String, (Instant, Arc<Value>)>>;

static SPECS: LazyLock<SpecCache> = LazyLock::new(|| Mutex::new(HashMap::new()));

async fn spec(ctx: &Ctx) -> Result<Arc<Value>, String> {
    let hub = session(ctx).await?.hub;
    if hub.is_empty() {
        return Err("The current profile has no hub.".into());
    }
    if let Some((fetched, spec)) = SPECS.lock().map_err(err)?.get(&hub)
        && fetched.elapsed() < SPEC_TTL
    {
        return Ok(spec.clone());
    }
    let url = format!("{}/api-doc/openapi.json", hub.trim_end_matches('/'));
    let mut response = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(err)?
        .get(&url)
        .send()
        .await
        .map_err(|error| format!("The hub's API description at {url} is unreachable: {error}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "The hub answered {} for its API description at {url}.",
            response.status()
        ));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(err)? {
        if bytes.len() + chunk.len() > MAX_SPEC_BYTES {
            return Err("The hub's API description is too large.".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    let spec = Arc::new(
        serde_json::from_slice::<Value>(&bytes)
            .map_err(|error| format!("The hub's API description is not JSON: {error}"))?,
    );
    SPECS
        .lock()
        .map_err(err)?
        .insert(hub, (Instant::now(), spec.clone()));
    Ok(spec)
}

fn words(text: &str) -> Vec<String> {
    text.split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn text<'a>(operation: &'a Value, key: &str) -> &'a str {
    operation.get(key).and_then(Value::as_str).unwrap_or("")
}

fn tags(operation: &Value) -> Vec<&str> {
    operation
        .get("tags")
        .and_then(Value::as_array)
        .map(|tags| tags.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

fn score(path: &str, operation: &Value, query: &[String]) -> usize {
    let path = path.to_lowercase();
    let summary = text(operation, "summary").to_lowercase();
    let description = text(operation, "description").to_lowercase();
    let id = text(operation, "operationId").to_lowercase();
    let tags = tags(operation).join(" ").to_lowercase();
    let mut matched = 0;
    let mut total = 0;
    for word in query {
        let weight = 3 * usize::from(path.contains(word.as_str()))
            + 3 * usize::from(summary.contains(word.as_str()))
            + 2 * usize::from(tags.contains(word.as_str()))
            + usize::from(description.contains(word.as_str()) || id.contains(word.as_str()));
        if weight > 0 {
            matched += 1;
            total += weight;
        }
    }
    if matched * 2 < query.len() { 0 } else { total }
}

/// Inlines `#/components/schemas/…` references down to `depth`; deeper ones stay as names.
fn resolve(schema: &Value, components: &Value, depth: usize) -> Value {
    match schema {
        Value::Object(map) => {
            if let Some(reference) = map.get("$ref").and_then(Value::as_str) {
                let name = reference.rsplit('/').next().unwrap_or(reference);
                return match components.get(name) {
                    Some(target) if depth > 0 => resolve(target, components, depth - 1),
                    _ => json!({ "$ref": name }),
                };
            }
            Value::Object(
                map.iter()
                    .map(|(key, value)| (key.clone(), resolve(value, components, depth)))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| resolve(item, components, depth))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn bounded(value: Value) -> Value {
    let rendered = value.to_string();
    if rendered.len() <= MAX_SCHEMA_CHARS {
        value
    } else {
        let cut = rendered
            .char_indices()
            .take_while(|(index, _)| *index < MAX_SCHEMA_CHARS)
            .last()
            .map_or(0, |(index, character)| index + character.len_utf8());
        json!({ "truncated_schema": &rendered[..cut] })
    }
}

fn relative(path: &str) -> String {
    let path = path.trim();
    let path = path.strip_prefix("/api/v1").unwrap_or(path);
    path.trim_start_matches('/').to_owned()
}

fn detail(path: &str, method: &str, operation: &Value, components: &Value) -> Value {
    let parameters = operation
        .get("parameters")
        .and_then(Value::as_array)
        .map(|parameters| {
            parameters
                .iter()
                .map(|parameter| {
                    let parameter = resolve(parameter, components, SCHEMA_DEPTH);
                    json!({
                        "name": parameter.get("name"),
                        "in": parameter.get("in"),
                        "required": parameter.get("required").and_then(Value::as_bool).unwrap_or(false),
                        "schema": parameter.get("schema"),
                        "description": parameter.get("description"),
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let body = operation
        .pointer("/requestBody/content")
        .and_then(Value::as_object)
        .and_then(|content| content.values().next())
        .and_then(|media| media.get("schema"))
        .map(|schema| bounded(resolve(schema, components, SCHEMA_DEPTH)));
    let response = operation
        .get("responses")
        .and_then(Value::as_object)
        .and_then(|responses| {
            responses
                .iter()
                .find(|(status, _)| status.starts_with('2'))
                .and_then(|(_, response)| response.pointer("/content"))
                .and_then(Value::as_object)
                .and_then(|content| content.values().next())
                .and_then(|media| media.get("schema"))
        })
        .map(|schema| bounded(resolve(schema, components, 2)));
    json!({
        "method": method.to_uppercase(),
        "path": relative(path),
        "summary": text(operation, "summary"),
        "description": text(operation, "description"),
        "tags": tags(operation),
        "parameters": parameters,
        "request_body": body,
        "response": response,
    })
}

async fn search(ctx: Ctx, args: Value) -> Result<Value, String> {
    let spec = spec(&ctx).await?;
    let components = spec
        .pointer("/components/schemas")
        .cloned()
        .unwrap_or_default();
    let paths = spec
        .get("paths")
        .and_then(Value::as_object)
        .ok_or("The hub's API description lists no paths.")?;
    let method_filter = args
        .get("method")
        .and_then(Value::as_str)
        .map(str::to_lowercase);
    if let Some(exact) = args.get("path").and_then(Value::as_str) {
        let wanted = relative(exact.split('?').next().unwrap_or(exact));
        let found = paths
            .iter()
            .filter(|(path, _)| relative(path) == wanted)
            .flat_map(|(path, item)| {
                METHODS
                    .iter()
                    .filter(|method| method_filter.as_deref().is_none_or(|m| m == **method))
                    .filter_map(move |method| item.get(*method).map(|op| (path, *method, op)))
            })
            .map(|(path, method, operation)| detail(path, method, operation, &components))
            .collect::<Vec<_>>();
        if found.is_empty() {
            return Err(format!(
                "The hub documents no endpoint at '{wanted}'. Search by words instead."
            ));
        }
        return Ok(json!({ "endpoints": found }));
    }
    let query = words(&required(&args, "query", "query")?);
    if query.is_empty() {
        return Err("query needs at least one word.".into());
    }
    let tag = args
        .get("tag")
        .and_then(Value::as_str)
        .map(str::to_lowercase);
    let count = limit(&args, "limit", "limit", 15, 40);
    let mut ranked = paths
        .iter()
        .flat_map(|(path, item)| {
            METHODS
                .iter()
                .filter_map(move |method| item.get(*method).map(|op| (path, *method, op)))
        })
        .filter(|(_, method, _)| method_filter.as_deref().is_none_or(|m| m == *method))
        .filter(|(_, _, operation)| {
            tag.as_deref().is_none_or(|tag| {
                tags(operation)
                    .iter()
                    .any(|candidate| candidate.eq_ignore_ascii_case(tag))
            })
        })
        .map(|(path, method, operation)| (score(path, operation, &query), path, method, operation))
        .filter(|(score, ..)| *score > 0)
        .collect::<Vec<_>>();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    let detailed = ranked.len() <= 3;
    let endpoints = ranked
        .into_iter()
        .take(count)
        .map(|(_, path, method, operation)| {
            if detailed {
                detail(path, method, operation, &components)
            } else {
                json!({
                    "method": method.to_uppercase(),
                    "path": relative(path),
                    "summary": text(operation, "summary"),
                    "tags": tags(operation),
                })
            }
        })
        .collect::<Vec<_>>();
    Ok(json!({
        "endpoints": endpoints,
        "next": "Pass path (and method) to hub_api_search for an endpoint's parameters and body schema, then call it with hub_api_call.",
    }))
}

fn method(args: &Value) -> Result<Method, String> {
    match required(args, "method", "method")?.to_uppercase().as_str() {
        "GET" => Ok(Method::GET),
        "POST" => Ok(Method::POST),
        "PUT" => Ok(Method::PUT),
        "PATCH" => Ok(Method::PATCH),
        "DELETE" => Ok(Method::DELETE),
        other => Err(format!("Unsupported method '{other}'.")),
    }
}

fn call_path(args: &Value) -> Result<String, String> {
    let path = relative(&required(args, "path", "path")?);
    if path.is_empty() {
        return Err("path is empty.".into());
    }
    let query = match args.get("query") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(query)) => query.clone(),
        Some(_) => return Err("query must be an object of parameter names to values.".into()),
    };
    let mut pairs = Vec::new();
    for (key, value) in &query {
        let value = match value {
            Value::String(text) => text.clone(),
            Value::Null => continue,
            other => other.to_string(),
        };
        pairs.push(format!(
            "{}={}",
            urlencoding::encode(key),
            urlencoding::encode(&value)
        ));
    }
    let full = if pairs.is_empty() {
        path
    } else if path.contains('?') {
        format!("{path}&{}", pairs.join("&"))
    } else {
        format!("{path}?{}", pairs.join("&"))
    };
    if full.to_lowercase().contains("include_secrets") {
        return Err("Secret values are not served to agents.".into());
    }
    Ok(full)
}

async fn call(ctx: Ctx, args: Value) -> Result<Value, String> {
    let method = method(&args)?;
    let path = call_path(&args)?;
    let body = args.get("body").filter(|body| !body.is_null());
    if body.is_some() && method == Method::GET {
        return Err("GET takes no body; put parameters in query.".into());
    }
    let session = signed_in_session(&ctx).await?;
    let mut response = session.request_response(method, &path, body, &[]).await?;
    let status = response.status().as_u16();
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(err)? {
        if bytes.len() + chunk.len() > MAX_BODY_BYTES {
            return Err(
                "The hub's answer exceeds 8 MiB; narrow the request (limit, offset).".into(),
            );
        }
        bytes.extend_from_slice(&chunk);
    }
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    Ok(json!({ "status": status, "body": body }))
}

pub(super) fn tools() -> Vec<Tool> {
    vec![
        tool(
            "hub_api_search",
            Effect::Read,
            "Search the hub's documented API (every online feature: bots, inbox, teams, devices, registry, courses, sales, audit, usage, …) when no dedicated tool covers what you need. Search by words (optionally tag or method); pass an exact path (and method) to get its parameters, request body and response schema. Then call it with hub_api_call.",
            object(
                json!({
                    "query": {"type": "string", "description": "Words to match against paths, summaries, tags and descriptions."},
                    "path": {"type": "string", "description": "Exact endpoint path as listed (e.g. apps/{app_id}/team) for its full description."},
                    "method": {"type": "string", "enum": ["GET", "POST", "PUT", "PATCH", "DELETE"]},
                    "tag": {"type": "string", "description": "Only endpoints with this OpenAPI tag (e.g. Bots, team, registry, devices)."},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 40},
                }),
                &[],
            ),
            search,
        )
        .large(),
        tool(
            "hub_api_call",
            Effect::ByMethod,
            "Call one hub API endpoint as the desktop's signed-in account (online apps and account features only; offline apps never reach the hub). Fill path parameters into path (e.g. apps/abc/team), put query parameters in query and the JSON body in body. Returns {status, body}. Read-only tokens may only GET. Prefer the dedicated tools where one exists: they also keep this device's copy in step.",
            object(
                json!({
                    "method": {"type": "string", "enum": ["GET", "POST", "PUT", "PATCH", "DELETE"]},
                    "path": {"type": "string", "description": "Endpoint path relative to /api/v1, path parameters filled in."},
                    "query": {"type": "object", "description": "Query parameters.", "additionalProperties": true},
                    "body": {"description": "JSON request body for POST, PUT, PATCH or DELETE."},
                }),
                &["method", "path"],
            ),
            call,
        )
        .large(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_made_relative_and_secrets_refused() {
        assert_eq!(relative("/api/v1/apps/{app_id}/team"), "apps/{app_id}/team");
        assert_eq!(relative("/apps/x"), "apps/x");
        assert_eq!(
            call_path(&json!({"path": "/apps/a/team", "query": {"limit": 5, "q": "a b"}})).unwrap(),
            "apps/a/team?limit=5&q=a%20b"
        );
        assert!(call_path(&json!({"path": "user/bits?include_secrets=true"})).is_err());
        assert!(
            call_path(&json!({"path": "user/bits", "query": {"include_secrets": true}})).is_err()
        );
    }

    #[test]
    fn search_ranks_path_and_summary_matches_and_inlines_refs() {
        let operation = json!({"summary": "List team members", "tags": ["team"]});
        assert!(score("/apps/{app_id}/team", &operation, &words("team members")) > 0);
        assert_eq!(score("/bots", &operation, &words("device rename")), 0);
        let components =
            json!({"Role": {"type": "object", "properties": {"name": {"type": "string"}}}});
        let resolved = resolve(
            &json!({"$ref": "#/components/schemas/Role"}),
            &components,
            2,
        );
        assert_eq!(resolved["properties"]["name"]["type"], "string");
        assert_eq!(
            resolve(
                &json!({"$ref": "#/components/schemas/Role"}),
                &components,
                0
            ),
            json!({"$ref": "Role"})
        );
    }
}
