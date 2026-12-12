use super::{
    AppTarget, Ctx, Effect, Tool, confirm, operation, operation_object, optional_string, required,
    segment, signed_in_session, to_json, tool, ui_bridge, unknown_operation, with_query,
};
use reqwest::Method;
use serde_json::{Value, json};
use std::time::Duration;

const REGISTRY_READS: &[&str] = &[
    "list",
    "get",
    "usage",
    "setup_status",
    "my_access",
    "policy",
    "list_enrollments",
    "certificates",
    "resource_summary",
    "app_placements",
    "unlocked",
];

const REGISTRY_OPERATIONS: &[&str] = &[
    "list",
    "get",
    "rename",
    "revoke",
    "usage",
    "setup_status",
    "my_access",
    "policy",
    "list_enrollments",
    "cancel_enrollment",
    "certificates",
    "resource_summary",
    "app_placements",
    "release_schedule",
    "give_back_schedule",
    "lock_all",
    "unlocked",
];

const CONTROL_READS: &[&str] = &[
    "inspect",
    "list_runs",
    "run_logs",
    "read_run",
    "metrics",
    "models",
];

const CONTROL_OPERATIONS: &[&str] = &[
    "inspect",
    "list_runs",
    "run_logs",
    "run_event",
    "read_run",
    "metrics",
    "models",
    "cancel_run",
    "start",
    "stop",
    "restart",
    "scale",
    "remove",
    "unlock",
];

const CAMEL_KEYS: &[(&str, &str)] = &[
    ("deviceId", "device_id"),
    ("placementId", "placement_id"),
    ("eventId", "event_id"),
    ("runId", "run_id"),
    ("nodeId", "node_id"),
    ("minLevel", "min_level"),
    ("operationId", "operation_id"),
    ("expectedRevision", "expected_revision"),
];
const LIFECYCLE: &[&str] = &["start", "stop", "restart", "scale", "remove"];
const READ_TIMEOUT: Duration = Duration::from_secs(60);
const WRITE_TIMEOUT: Duration = Duration::from_secs(120);
/// The person has to come to the window and type the password.
const UNLOCK_TIMEOUT: Duration = Duration::from_secs(300);

fn device_path(args: &Value) -> Result<String, String> {
    Ok(format!(
        "devices/{}",
        segment(&required(args, "device_id", "deviceId")?)
    ))
}

fn schedule_path(args: &Value, app_id: &str) -> Result<String, String> {
    Ok(format!(
        "apps/{}/device-schedules/{}",
        segment(app_id),
        segment(&required(args, "event_id", "eventId")?)
    ))
}

async fn hub(ctx: &Ctx, method: Method, path: &str, body: Option<&Value>) -> Result<Value, String> {
    signed_in_session(ctx)
        .await?
        .request(method, path, body)
        .await
}

fn rename_body(args: &Value) -> Result<Value, String> {
    match args.get("display_name") {
        Some(Value::String(name)) => Ok(json!({"display_name": name})),
        Some(Value::Null) => Ok(json!({"display_name": null})),
        _ => Err("rename requires display_name (1-64 characters, or null to clear it).".into()),
    }
}

async fn schedule_target(ctx: &Ctx, args: &Value) -> Result<(String, String), String> {
    let target = AppTarget::resolve(ctx, args).await?;
    if target.local {
        return Err(
            "Offline apps have no device schedules; only online apps can hand schedules to devices."
                .into(),
        );
    }
    let path = schedule_path(args, &target.app_id)?;
    Ok((target.app_id, path))
}

async fn devices(ctx: Ctx, args: Value) -> Result<Value, String> {
    let operation = operation(&args)?;
    match operation {
        "list" => hub(&ctx, Method::GET, "devices", None).await,
        "get" => hub(&ctx, Method::GET, &device_path(&args)?, None).await,
        "rename" => {
            let body = rename_body(&args)?;
            hub(&ctx, Method::PATCH, &device_path(&args)?, Some(&body)).await
        }
        "revoke" => {
            let device_id = required(&args, "device_id", "deviceId")?;
            confirm(&args, &device_id, "device id")?;
            hub(&ctx, Method::DELETE, &device_path(&args)?, None).await?;
            Ok(json!({"status": "revoked", "device_id": device_id}))
        }
        "usage" => hub(&ctx, Method::GET, "devices/usage", None).await,
        "setup_status" => hub(&ctx, Method::GET, "devices/setup", None).await,
        "my_access" => {
            let path = format!("{}/management/my-access", device_path(&args)?);
            hub(&ctx, Method::GET, &path, None).await
        }
        "policy" => {
            let path = format!("{}/management/policy", device_path(&args)?);
            hub(&ctx, Method::GET, &path, None).await
        }
        "list_enrollments" => {
            let state = optional_string(&args, "state").unwrap_or_else(|| "open".into());
            if !matches!(state.as_str(), "open" | "recent") {
                return Err("state must be 'open' or 'recent'.".into());
            }
            let path = with_query("devices/enrollments", &[("state", Some(state))]);
            hub(&ctx, Method::GET, &path, None).await
        }
        "cancel_enrollment" => {
            let id = required(&args, "enrollment_id", "enrollmentId")?;
            confirm(&args, &id, "enrollment id")?;
            let path = format!("devices/enrollments/{}", segment(&id));
            hub(&ctx, Method::DELETE, &path, None).await?;
            Ok(json!({"status": "cancelled", "enrollment_id": id}))
        }
        "certificates" => {
            let path = if args.get("device_id").is_some() {
                format!("{}/certificate-notices", device_path(&args)?)
            } else {
                "devices/certificate-inventory".to_owned()
            };
            hub(&ctx, Method::GET, &path, None).await
        }
        "resource_summary" => hub(&ctx, Method::GET, "devices/resource-summary", None).await,
        "app_placements" => {
            let target = AppTarget::resolve(&ctx, &args).await?;
            target.hub(Method::GET, "/device-placements", None).await
        }
        "release_schedule" => {
            let (app_id, path) = schedule_target(&ctx, &args).await?;
            let body = json!({
                "device_id": required(&args, "device_id", "deviceId")?,
                "placement_id": required(&args, "placement_id", "placementId")?,
            });
            let mut answer = hub(&ctx, Method::PUT, &path, Some(&body)).await?;
            answer["app_id"] = json!(app_id);
            Ok(answer)
        }
        "give_back_schedule" => {
            let (_, path) = schedule_target(&ctx, &args).await?;
            hub(&ctx, Method::DELETE, &path, None).await
        }
        "lock_all" => {
            crate::device_tunnels::lock_all_devices(&ctx.app).await;
            Ok(
                json!({"status": "locked", "note": "Every device key held by this computer was locked."}),
            )
        }
        "unlocked" => ui_bridge::call(&ctx.app, "devices.key_states", json!({}), READ_TIMEOUT)
            .await
            .and_then(to_json),
        other => Err(unknown_operation("devices", other)),
    }
}

fn bridge_operation(operation: &str) -> Option<&'static str> {
    Some(match operation {
        "inspect" => "devices.inspect",
        "list_runs" => "devices.list_runs",
        "run_logs" => "devices.run_logs",
        "run_event" => "devices.run_event",
        "read_run" => "devices.read_run",
        "metrics" => "devices.metrics",
        "models" => "devices.models",
        "cancel_run" => "devices.cancel_run",
        "unlock" => "devices.unlock",
        op if LIFECYCLE.contains(&op) => "devices.lifecycle",
        _ => return None,
    })
}

fn bridge_timeout(operation: &str) -> Duration {
    if operation == "unlock" {
        UNLOCK_TIMEOUT
    } else if LIFECYCLE.contains(&operation) {
        WRITE_TIMEOUT
    } else {
        READ_TIMEOUT
    }
}

fn bridge_args(operation: &str, args: &Value) -> Value {
    let mut forwarded = args.clone();
    if let Some(object) = forwarded.as_object_mut() {
        for (camel, snake) in CAMEL_KEYS {
            if let Some(value) = object.remove(*camel) {
                object.entry(*snake).or_insert(value);
            }
        }
        object.remove("operation");
        object.remove("confirm");
        if LIFECYCLE.contains(&operation) {
            object.insert("action".into(), json!(operation));
        }
    }
    forwarded
}

async fn device_control(ctx: Ctx, args: Value) -> Result<Value, String> {
    let operation = operation(&args)?;
    let bridge = bridge_operation(operation)
        .ok_or_else(|| unknown_operation("device_control", operation))?;
    required(&args, "device_id", "deviceId")?;
    if operation == "remove" {
        let placement = required(&args, "placement_id", "placementId")?;
        confirm(&args, &placement, "placement id")?;
        if args.get("expected_revision").is_none() && args.get("expectedRevision").is_none() {
            return Err(
                "remove requires expected_revision: the placement's config_revision from inspect."
                    .into(),
            );
        }
    }
    ui_bridge::call(
        &ctx.app,
        bridge,
        bridge_args(operation, &args),
        bridge_timeout(operation),
    )
    .await
}

pub(super) fn tools() -> Vec<Tool> {
    vec![
        tool(
            "devices",
            Effect::ReadOps(REGISTRY_READS),
            "Manage the user's device registry on the hub (computers, phones, standalone runners): list and inspect devices, rename, revoke, usage and limits, setup readiness, access and policy of a device, open enrollments, certificates, which devices run an app's services (app_placements) and who runs an app's schedules (release_schedule hands one to a device, give_back_schedule returns it to the hub). 'unlocked' shows which devices have their keys unlocked in the app; 'lock_all' locks them. Pairing a NEW device is the device_setup tool; open enrollments can be listed and cancelled here. Acting on a device (unlock, runs, logs, start/stop) is device_control; deploying or updating apps on devices is device_deploy.",
            operation_object(
                REGISTRY_OPERATIONS,
                json!({
                    "device_id": {"type": "string", "description": "From list. Needed by get, rename, revoke, my_access, policy; optional for certificates (one device's certificate notices)."},
                    "display_name": {"type": ["string", "null"], "description": "rename: 1-64 characters; null clears the name."},
                    "confirm": {"type": "string", "description": "revoke: repeat the device_id. cancel_enrollment: repeat the enrollment_id. Revoking stops the device's credentials working and cannot be undone."},
                    "state": {"type": "string", "enum": ["open", "recent"], "description": "list_enrollments, default open."},
                    "enrollment_id": {"type": "string", "description": "cancel_enrollment, from list_enrollments."},
                    "app_id": {"type": "string", "description": "app_placements, release_schedule, give_back_schedule."},
                    "event_id": {"type": "string", "description": "release_schedule, give_back_schedule: the event whose schedule moves."},
                    "placement_id": {"type": "string", "description": "release_schedule: the device placement that takes the schedule, from app_placements."},
                }),
            ),
            devices,
        ),
        tool(
            "device_control",
            Effect::ReadOps(CONTROL_READS),
            "Act on a registered device over its end-to-end encrypted tunnel, through the Flow-Like desktop window. Needs the device's keys unlocked: unlock opens the device's unlock sheet in the Flow-Like window and waits (up to 5 minutes) until the person typed the password and closed it, then returns the key state; the password never goes through MCP. inspect lists the device's placements (deployed services) with state and config_revision; list_runs and run_logs read finished workflow executions of a placement; run_event starts a person-started event (payload up to 64 fields / 12 KB) and returns an operation_id; read_run and cancel_run follow or stop it; start, stop, restart, scale (replicas 1-32) and remove change a placement. expected_revision is read from the device when omitted. metrics reads retained metric history (device-wide, or one placement when placement_id is given); models reads the device's model host. Deploying or updating an app on a device is the device_deploy tool.",
            operation_object(
                CONTROL_OPERATIONS,
                json!({
                    "device_id": {"type": "string", "description": "From devices list."},
                    "placement_id": {"type": "string", "description": "A placement id from inspect. Needed by everything except inspect, read_run and cancel_run."},
                    "offset": {"type": "integer", "minimum": 0, "description": "list_runs, run_logs paging."},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 50, "description": "list_runs (max 20, default 20), run_logs (max 50, default 50)."},
                    "run_id": {"type": "string", "description": "run_logs: a run_id from list_runs."},
                    "node_id": {"type": "string", "description": "run_logs: only this node's logs."},
                    "min_level": {"type": "integer", "minimum": 0, "maximum": 4, "description": "run_logs: lowest log level."},
                    "event_id": {"type": "string", "description": "run_event: the event to run; it must be person-started and its service running."},
                    "payload": {"type": "object", "description": "run_event: field names to values."},
                    "operation_id": {"type": "string", "description": "read_run, cancel_run: the operation_id run_event returned."},
                    "fields": {"type": "array", "items": {"type": "string"}, "description": "metrics: up to 8 fields; device: cpu_percent, memory_used_bytes, memory_total_bytes, agent_cpu_percent_of_one_core, agent_memory_bytes, ready_replicas, desired_replicas, placements; placement: cpu_percent, memory_bytes, running_replicas, desired_replicas, processes_observed."},
                    "after": {"type": ["integer", "string"], "description": "metrics: previous page's next (number). models: previous page's next cursor (string, with list=true)."},
                    "list": {"type": "boolean", "description": "models: list hosted models instead of the overview."},
                    "replicas": {"type": "integer", "minimum": 1, "maximum": 32, "description": "scale: instance count."},
                    "expected_revision": {"type": "integer", "minimum": 0, "description": "Placement config_revision from inspect. Required for remove; read from the device when omitted for run_event and the other lifecycle commands."},
                    "confirm": {"type": "string", "description": "remove: repeat the placement_id. Removing a placement deletes it from the device and cannot be undone."},
                }),
            ),
            device_control,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_control_operation_has_a_bridge_handler_and_every_read_is_listed() {
        for operation in CONTROL_OPERATIONS {
            assert!(bridge_operation(operation).is_some(), "{operation}");
        }
        for read in CONTROL_READS {
            assert!(CONTROL_OPERATIONS.contains(read), "{read}");
        }
        for read in REGISTRY_READS {
            assert!(REGISTRY_OPERATIONS.contains(read), "{read}");
        }
        assert_eq!(bridge_operation("scale"), Some("devices.lifecycle"));
        assert_eq!(bridge_operation("deploy"), None);
        assert_eq!(bridge_operation("unlock"), Some("devices.unlock"));
        assert_eq!(bridge_timeout("unlock"), UNLOCK_TIMEOUT);
        assert!(!CONTROL_READS.contains(&"unlock"));
    }

    #[test]
    fn lifecycle_calls_forward_the_action_and_drop_confirm() {
        let forwarded = bridge_args(
            "remove",
            &json!({"operation": "remove", "device_id": "d", "placement_id": "p", "confirm": "p"}),
        );
        assert_eq!(forwarded["action"], "remove");
        assert!(forwarded.get("confirm").is_none());
        assert!(forwarded.get("operation").is_none());
        assert_eq!(bridge_timeout("remove"), WRITE_TIMEOUT);
        let camel = bridge_args("inspect", &json!({"deviceId": "d"}));
        assert_eq!(camel["device_id"], "d");
        assert!(camel.get("deviceId").is_none());
        assert_eq!(bridge_timeout("inspect"), READ_TIMEOUT);
    }

    #[test]
    fn rename_and_paths_are_checked() {
        assert!(rename_body(&json!({})).is_err());
        assert_eq!(
            rename_body(&json!({"display_name": null})).unwrap()["display_name"],
            Value::Null
        );
        assert_eq!(
            device_path(&json!({"device_id": "a/b"})).unwrap(),
            "devices/a%2Fb"
        );
        assert_eq!(
            schedule_path(&json!({"event_id": "e 1"}), "app1").unwrap(),
            "apps/app1/device-schedules/e%201"
        );
    }
}
