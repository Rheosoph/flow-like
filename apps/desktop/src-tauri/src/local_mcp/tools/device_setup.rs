use super::{
    Ctx, Effect, Tool, confirm, operation, operation_object, required, tool, ui_bridge,
    unknown_operation,
};
use serde_json::{Map, Value, json};
use std::time::Duration;

const OPERATIONS: &[&str] = &["options", "create", "wait"];
const READS: &[&str] = &["options", "wait"];

const CAMEL_KEYS: &[(&str, &str)] = &[
    ("outputDir", "output_dir"),
    ("deviceId", "device_id"),
    ("enrollmentId", "enrollment_id"),
    ("waitSeconds", "wait_seconds"),
];
const FORWARDED: &[&str] = &[
    "name",
    "target",
    "mode",
    "backup",
    "output_dir",
    "device_id",
    "enrollment_id",
    "wait_seconds",
];

const MAX_WAIT_SECONDS: u64 = 100;
const DEFAULT_WAIT_SECONDS: u64 = 30;
/// Reading the hub's readiness and verifying the signed release.
const OPTIONS_TIMEOUT: Duration = Duration::from_secs(60);
/// Up to five minutes for the person to type the password, then the release download and packaging.
const CREATE_TIMEOUT: Duration = Duration::from_secs(20 * 60);
const WAIT_BASE_TIMEOUT: Duration = Duration::from_secs(30);

fn wait_seconds(args: &Value) -> u64 {
    args.get("wait_seconds")
        .or_else(|| args.get("waitSeconds"))
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_WAIT_SECONDS)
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
    if operation == "wait" {
        forwarded.insert("wait_seconds".into(), json!(wait_seconds(args)));
    }
    Value::Object(forwarded)
}

fn timeout(operation: &str, args: &Value) -> Duration {
    match operation {
        "options" => OPTIONS_TIMEOUT,
        "create" => CREATE_TIMEOUT,
        _ => WAIT_BASE_TIMEOUT + Duration::from_secs(wait_seconds(args)),
    }
}

async fn device_setup(ctx: Ctx, args: Value) -> Result<Value, String> {
    let operation = operation(&args)?;
    let forwarded = bridge_args(operation, &args);
    match operation {
        "options" => {}
        "create" => {
            let name = required(&forwarded, "name", "name")?;
            confirm(&args, &name, "device name")?;
        }
        "wait" => {
            required(&forwarded, "device_id", "deviceId")?;
        }
        other => return Err(unknown_operation("device_setup", other)),
    }
    ui_bridge::call(
        &ctx.app,
        "devices.setup",
        forwarded,
        timeout(operation, &args),
    )
    .await
}

pub(super) fn tools() -> Vec<Tool> {
    vec![tool(
        "device_setup",
        Effect::ReadOps(READS),
        "Set up a new device (a computer or server that runs Flow-Like's agent) through the same wizard Settings > Devices > Set up a device uses, run in the Flow-Like window with every check of the wizard. Workflow: 1) options shows what the wizard would offer now: hub readiness and gates, the hub's limits and this account's use of them, the platforms (target) with the modes (binary, docker, both) each offers, the name rules, the password rules, a suggested name and the setups that wait for their device. 2) create with name, target, mode and backup, and confirm = the name. It makes the device's keys, registers the device with the hub, downloads and verifies the agent release, and writes two files: the setup package (a zip) and a key backup file. THE DEVICE PASSWORD IS NEVER PART OF THE CALL: Flow-Like brings its window forward and asks the person to type it there (they have five minutes, or can cancel), so tell the person to look at the Flow-Like window before you call. The answer holds the device id, when the setup expires, the absolute paths and sizes of both files, whether the key backup reached the account, and the commands to run on the device (copy the package there, unpack it, start it). The package holds a one-time secret: do not share it, and do not read it back. 3) wait (device_id, optionally enrollment_id) follows the hub until the device registered and checked in, up to wait_seconds (default 30, at most 100); call it again after the person ran the commands.",
        operation_object(
            OPERATIONS,
            json!({
                "name": {"type": "string", "description": "create: the new device's name (at most 256 bytes, no control characters, no leading or trailing space, not used by another device or waiting setup; options suggests one)."},
                "target": {"type": "string", "description": "create: the platform of the device, as options lists it, e.g. aarch64-unknown-linux-gnu."},
                "mode": {"type": "string", "enum": ["binary", "docker", "both"], "description": "create: what the package starts: the agent binary, the Docker image, or both. Only the modes options lists for the target."},
                "backup": {"type": "boolean", "description": "create: also keep an encrypted key backup in the person's account (default true). Without it the key backup file is the only copy of the device's keys outside this computer."},
                "output_dir": {"type": "string", "description": "create: an absolute folder for the two files (created when missing). Default: the user's Downloads folder. Existing files are never overwritten; a free name is picked."},
                "device_id": {"type": "string", "description": "wait: the deviceId create returned."},
                "enrollment_id": {"type": "string", "description": "wait: the enrollmentId create returned; lets the wizard's tray entry finish when the device checked in."},
                "wait_seconds": {"type": "integer", "minimum": 0, "maximum": 100, "description": "wait: how long to wait for the device (default 30)."},
                "confirm": {"type": "string", "description": "create: repeat the device name. Creating registers a device with the hub and uses one of the account's setups."},
            }),
        ),
        device_setup,
    )]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwards_only_known_fields_with_the_action() {
        let forwarded = bridge_args(
            "create",
            &json!({
                "operation": "create",
                "confirm": "pi",
                "name": "pi",
                "outputDir": "/tmp/out",
                "password": "never forwarded",
                "target": "aarch64-unknown-linux-gnu",
                "mode": "binary",
                "backup": false,
            }),
        );
        assert_eq!(forwarded["action"], "create");
        assert_eq!(forwarded["name"], "pi");
        assert_eq!(forwarded["output_dir"], "/tmp/out");
        assert_eq!(forwarded["target"], "aarch64-unknown-linux-gnu");
        assert_eq!(forwarded["backup"], false);
        assert!(forwarded.get("password").is_none());
        assert!(forwarded.get("confirm").is_none());
        assert!(forwarded.get("operation").is_none());
    }

    #[test]
    fn reads_are_operations_and_waits_are_bounded() {
        for read in READS {
            assert!(OPERATIONS.contains(read), "{read}");
        }
        assert!(!READS.contains(&"create"));
        assert_eq!(
            wait_seconds(&json!({"wait_seconds": 1000})),
            MAX_WAIT_SECONDS
        );
        assert_eq!(wait_seconds(&json!({})), DEFAULT_WAIT_SECONDS);
        let forwarded = bridge_args("wait", &json!({"deviceId": "d1", "waitSeconds": 5}));
        assert_eq!(forwarded["device_id"], "d1");
        assert_eq!(forwarded["wait_seconds"], 5);
        assert_eq!(timeout("create", &json!({})), CREATE_TIMEOUT);
        assert_eq!(timeout("options", &json!({})), OPTIONS_TIMEOUT);
        assert_eq!(
            timeout("wait", &json!({"waitSeconds": 5})),
            WAIT_BASE_TIMEOUT + Duration::from_secs(5)
        );
    }
}
