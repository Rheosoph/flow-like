use super::{
    AppTarget, Ctx, Effect, Tool, confirm, operation, operation_object, required, tool, ui_bridge,
    unknown_operation,
};
use serde_json::{Map, Value, json};
use std::time::Duration;

const OPERATIONS: &[&str] = &[
    "plan", "deploy", "status", "stop", "retry", "skip", "resume",
];
const READS: &[&str] = &["plan", "status"];
const RUN_ACTIONS: &[&str] = &["status", "stop", "retry", "skip", "resume"];

const CAMEL_KEYS: &[(&str, &str)] = &[
    ("appId", "app_id"),
    ("deviceIds", "device_ids"),
    ("serviceId", "service_id"),
    ("eventId", "event_id"),
    ("startStopped", "start_stopped"),
    ("settleSeconds", "settle_seconds"),
    ("waitSeconds", "wait_seconds"),
    ("deploymentId", "deployment_id"),
];
const FORWARDED: &[&str] = &[
    "app_id",
    "device_ids",
    "mode",
    "service_id",
    "event_id",
    "draft",
    "targets",
    "timings",
    "start_stopped",
    "settle_seconds",
    "wait_seconds",
    "deployment_id",
    "target",
];

const MAX_WAIT_SECONDS: u64 = 100;
/// The window follows a started deploy this long unless wait_seconds says otherwise.
const DEPLOY_WAIT_SECONDS: u64 = 60;
/// Loading the app and connecting to the devices, before the settle budget runs out.
const PLAN_TIMEOUT: Duration = Duration::from_secs(120);
/// Preparing (exporting the app, publishing Latest flows, approvals) can take minutes on large apps.
const PREPARE_TIMEOUT: Duration = Duration::from_secs(420);
const RUN_TIMEOUT: Duration = Duration::from_secs(30);

fn wait_seconds(args: &Value, default: u64) -> u64 {
    args.get("wait_seconds")
        .or_else(|| args.get("waitSeconds"))
        .and_then(Value::as_u64)
        .unwrap_or(default)
        .min(MAX_WAIT_SECONDS)
}

fn bridge_args(operation: &str, args: &Value) -> Value {
    let mut source = args.as_object().cloned().unwrap_or_default();
    for (camel, snake) in CAMEL_KEYS {
        if let Some(value) = source.remove(*camel) {
            source.entry(*snake).or_insert(value);
        }
    }
    let mut forwarded: Map<String, Value> = source
        .into_iter()
        .filter(|(key, _)| FORWARDED.contains(&key.as_str()))
        .collect();
    forwarded.insert("action".into(), json!(operation));
    Value::Object(forwarded)
}

fn timeout(operation: &str, args: &Value) -> Duration {
    match operation {
        "plan" => PLAN_TIMEOUT,
        "deploy" => PREPARE_TIMEOUT + Duration::from_secs(wait_seconds(args, DEPLOY_WAIT_SECONDS)),
        _ => RUN_TIMEOUT + Duration::from_secs(wait_seconds(args, 0)),
    }
}

async fn device_deploy(ctx: Ctx, args: Value) -> Result<Value, String> {
    let operation = operation(&args)?;
    let forwarded = bridge_args(operation, &args);
    match operation {
        "plan" | "deploy" => {
            let target = AppTarget::resolve(&ctx, &forwarded).await?;
            if operation == "deploy" {
                confirm(&args, &target.app_id, "app id")?;
            }
            ui_bridge::call(
                &ctx.app,
                "devices.deploy",
                forwarded,
                timeout(operation, &args),
            )
            .await
        }
        op if RUN_ACTIONS.contains(&op) => {
            required(&forwarded, "deployment_id", "deployment_id")?;
            ui_bridge::call(
                &ctx.app,
                "devices.deploy_run",
                forwarded,
                timeout(operation, &args),
            )
            .await
        }
        other => Err(unknown_operation("device_deploy", other)),
    }
}

pub(super) fn tools() -> Vec<Tool> {
    vec![tool(
        "device_deploy",
        Effect::ReadOps(READS),
        "Deploy an app to devices, or update the services of an app that devices already run, through the same deploy wizard Settings > Devices uses (run headless in the Flow-Like window, with every check of the wizard). The devices' keys must be unlocked (device_control unlock asks the person for the password in the window). Workflow: 1) plan with app_id and device_ids (mode update to update the services the devices run; service_id with one device to update that one service; event_id to deploy one event). The answer shows the wizard's draft, the planned services per device, the variables each event needs, issues (errors block), exceptions (warnings need acknowledging per device in targets.<device>.over.acknowledged), blockers per step and the devices' gates. 2) Change choices with draft (the same fields as the returned draft, e.g. events, split, vars, secrets, endpoint, approval, spending, isolation, order, strategy, start) and targets (per device id: choices, serveBoth, over), and plan again until nothing blocks. 3) deploy with the same arguments and confirm = app_id: it prepares the version on this computer (may publish a version of flows that follow Latest, as the wizard does), checks the services it updates, then starts the run and follows it for wait_seconds. Nothing is sent while anything blocks. 4) status follows the run by deployment_id; stop, retry and skip (target = a row's target), resume act on it as the Rollout step does. Secret values are never echoed; an access token of a new endpoint is returned once in run.accessTokens and then forgotten.",
        operation_object(
            OPERATIONS,
            json!({
                "app_id": {"type": "string", "description": "plan, deploy: the app from list_apps."},
                "device_ids": {"type": "array", "items": {"type": "string"}, "description": "plan, deploy: devices from devices list (at most 32)."},
                "mode": {"type": "string", "enum": ["new", "update"], "description": "plan, deploy: update the app's services the devices already run instead of adding new ones."},
                "service_id": {"type": "string", "description": "plan, deploy: update exactly this service on the one device in device_ids."},
                "event_id": {"type": "string", "description": "plan, deploy: deploy this one event."},
                "draft": {"type": "object", "description": "plan, deploy: fields of the wizard's draft to change, in the shape the plan returns (camelCase). Settable: version, scope, events, split, serviceIds, maxInstances, vars, secrets, secretsMode, endpoint, hostOnDemand, isolation, approval, spending, writes, start, order, stopOnFail, strategy, acceptRemovedEvents, keepEvents, ownService."},
                "targets": {"type": "object", "description": "plan, deploy: per device id {choices: {<planned service key>: {kind: new} | {kind: update|add, serviceId}}, serveBoth: [event ids], over: {vars, secrets, host, port, certificateId, token, isolation, spendingLimitMicros, allowUnencrypted, trustAgent, scheduleTwice, acknowledged, removeOverrides}}. A device not in device_ids is added."},
                "timings": {"type": "object", "properties": {"stabilize_seconds": {"type": "integer", "minimum": 2, "maximum": 60}, "deadline_seconds": {"type": "integer", "minimum": 10, "maximum": 600}}, "description": "deploy: a safe update's times (default 10 and 120)."},
                "start_stopped": {"type": "boolean", "description": "deploy: start a service that is stopped now once it is updated."},
                "settle_seconds": {"type": "integer", "minimum": 0, "maximum": 60, "description": "plan, deploy: how long devices may take to connect and reads to arrive (default 20). The answer says settled: false when it was cut short."},
                "wait_seconds": {"type": "integer", "minimum": 0, "maximum": 100, "description": "deploy (default 60), status and the run actions (default 0): follow the run this long before answering."},
                "deployment_id": {"type": "string", "description": "status, stop, retry, skip, resume: the deploymentId deploy returned."},
                "target": {"type": "string", "description": "retry, skip: a row's target from status."},
                "confirm": {"type": "string", "description": "deploy: repeat the app_id. Deploying changes what the devices run."},
            }),
        ),
        device_deploy,
    )]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwards_only_known_fields_with_the_action() {
        let forwarded = bridge_args(
            "deploy",
            &json!({
                "operation": "deploy",
                "confirm": "app",
                "appId": "app",
                "deviceIds": ["d1"],
                "draft": {"events": ["e"]},
                "secret_elsewhere": "x",
            }),
        );
        assert_eq!(forwarded["action"], "deploy");
        assert_eq!(forwarded["app_id"], "app");
        assert_eq!(forwarded["device_ids"], json!(["d1"]));
        assert_eq!(forwarded["draft"]["events"], json!(["e"]));
        assert!(forwarded.get("confirm").is_none());
        assert!(forwarded.get("operation").is_none());
        assert!(forwarded.get("secret_elsewhere").is_none());
    }

    #[test]
    fn reads_are_operations_and_waits_are_bounded() {
        for read in READS {
            assert!(OPERATIONS.contains(read), "{read}");
        }
        for action in RUN_ACTIONS {
            assert!(OPERATIONS.contains(action), "{action}");
        }
        assert_eq!(
            wait_seconds(&json!({"wait_seconds": 1000}), 0),
            MAX_WAIT_SECONDS
        );
        assert_eq!(
            timeout("deploy", &json!({})),
            PREPARE_TIMEOUT + Duration::from_secs(DEPLOY_WAIT_SECONDS)
        );
        assert_eq!(
            timeout("status", &json!({"waitSeconds": 5})),
            RUN_TIMEOUT + Duration::from_secs(5)
        );
        assert_eq!(timeout("plan", &json!({})), PLAN_TIMEOUT);
    }
}
