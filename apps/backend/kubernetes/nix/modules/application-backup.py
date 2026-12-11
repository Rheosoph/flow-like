#!/usr/bin/env python3
"""Create a hot or quiesced application backup with streamed payloads and an explicit journal."""

import argparse
import contextlib
import datetime
import fcntl
import importlib.util
import io
import json
import os
from pathlib import Path
import re
import select
import socket
import subprocess
import sys
import tarfile
import tempfile
import time
import uuid

BASE = Path("/var/lib/flow-like/application-backup")
KUBECONFIG = "/etc/rancher/k3s/k3s.yaml"
INSTANCE = "app.kubernetes.io/instance"
COMPONENT = "app.kubernetes.io/component"
OWNER = "flow-like-application-backup"
NAME = re.compile(r"[a-z][a-z0-9-]{0,61}[a-z0-9]$|[a-z]$")
WRITERS = {"api", "web", "compiler", "query", "audit-worker", "queue-bridge", "signaling", "nats", "execution-manager", "tool-executor",
           "redis", "rustfs", "object-gateway"}
EXCLUDABLE = {"prometheus", "grafana", "tempo", "embedding-gateway", "embedding-worker"}
COMPONENTS = {"metadata.json", "database.dump", "rustfs.tar", "redis.tar", "manifest.json"}
COUNTS = b"""CREATE TEMP TABLE flow_backup_counts(table_name text, nrows bigint);
DO $$ DECLARE r record; n bigint; BEGIN
  FOR r IN SELECT schemaname, tablename FROM pg_tables
    WHERE schemaname NOT IN ('pg_catalog', 'information_schema') AND schemaname NOT LIKE 'pg_temp_%'
    ORDER BY schemaname, tablename LOOP
    EXECUTE format('SELECT count(*) FROM %I.%I', r.schemaname, r.tablename) INTO n;
    INSERT INTO flow_backup_counts VALUES (format('%I.%I', r.schemaname, r.tablename), n);
  END LOOP;
END $$;
SELECT coalesce(jsonb_object_agg(table_name, nrows), '{}'::jsonb) FROM flow_backup_counts;
"""
COLD_ARCHIVE = "cd /data; find . -mindepth 1 -path ./lost+found -prune -o -mindepth 1 -print0 | tar --null --no-recursion -T - -cf -"
# Running writers may replace or delete nested files while tar reads; GNU tar reports that as status 1, not 2.
LIVE_ARCHIVE = ("cd /data; set +e; find . -mindepth 1 -maxdepth 1 ! -name lost+found -print0"
                " | tar --null -T - --warning=no-file-changed --warning=no-file-removed -cf -;"
                ' status=("${PIPESTATUS[@]}"); test "${status[0]}" -eq 0 && test "${status[1]}" -le 1')
REDIS_SNAPSHOT = r'''export REDISCLI_AUTH="$REDIS_PASSWORD"
field() { redis-cli INFO persistence | tr -d '\r' | sed -n "s/^$1://p"; }
started=$(redis-cli TIME | head -n 1)
reply=$(redis-cli BGSAVE SCHEDULE || true)
case "$reply" in "Background saving"*|*"already in progress"*) ;; *) exit 1 ;; esac
for _ in $(seq 3600); do
  if [ "$(field rdb_bgsave_in_progress)" = 0 ] && [ "$(redis-cli LASTSAVE)" -ge "$started" ]; then
    [ "$(field rdb_last_bgsave_status)" = ok ]
    exec cat "$(redis-cli CONFIG GET dir | tail -n 1)/$(redis-cli CONFIG GET dbfilename | tail -n 1)"
  fi
  sleep 1
done
exit 1
'''


def fields(value, expected, label):
    if not isinstance(value, dict) or set(value) != set(expected):
        raise ValueError(f"{label} must contain exactly: {', '.join(expected)}")


def validate(value):
    fields(value, ("schemaVersion", "server", "clusterUID", "namespace", "release", "database", "volumes", "secrets", "configMaps", "readerImage", "restoreStorageClass", "excludedComponents"), "application backup")
    if type(value["schemaVersion"]) is not int or value["schemaVersion"] != 1:
        raise ValueError("Unsupported application backup schema")
    if not isinstance(value["server"], str) or not re.fullmatch(r"https://[0-9.]+:6443", value["server"]):
        raise ValueError("Select the exact private Kubernetes HTTPS API endpoint")
    if not isinstance(value["clusterUID"], str) or not re.fullmatch(r"[a-f0-9-]{36}", value["clusterUID"]):
        raise ValueError("clusterUID must be the verified kube-system namespace UID")
    for key in ("namespace", "release", "restoreStorageClass"):
        if not isinstance(value[key], str) or not NAME.fullmatch(value[key]):
            raise ValueError(f"Invalid {key}")
    if value["namespace"] in {"default", "kube-system", "kube-public"}:
        raise ValueError("Use a dedicated application namespace")
    fields(value["database"], ("cluster", "name"), "database")
    if not NAME.fullmatch(value["database"]["cluster"]) or value["database"]["name"] != "flowlike":
        raise ValueError("Select the dedicated CloudNativePG cluster and flowlike database")
    fields(value["volumes"], ("rustfs", "redis"), "volumes")
    for component, volume in value["volumes"].items():
        fields(volume, ("claim", "controller"), component)
        if any(not isinstance(v, str) or not NAME.fullmatch(v) for v in volume.values()):
            raise ValueError("Volume names must be explicit Kubernetes names")
    for key in ("secrets", "configMaps"):
        names = value[key]
        if not isinstance(names, list) or not names or any(not isinstance(n, str) or not NAME.fullmatch(n) for n in names) or len(set(names)) != len(names):
            raise ValueError(f"{key} needs a nonempty explicit name allowlist")
    excluded = value["excludedComponents"]
    if not isinstance(excluded, list) or any(not isinstance(c, str) or c not in EXCLUDABLE for c in excluded) or len(set(excluded)) != len(excluded):
        raise ValueError("Only prometheus and grafana may be explicitly excluded from volume backup and maintenance")
    if not isinstance(value["readerImage"], str) or not re.fullmatch(r"[a-zA-Z0-9./:_-]+@sha256:[a-f0-9]{64}", value["readerImage"]):
        raise ValueError("Pin the volume reader image by digest; it must contain GNU tar and sleep")
    return value


def run(command, input_value=None):
    result = subprocess.run(command, input=input_value, capture_output=True)
    if result.returncode:
        raise RuntimeError(f"{Path(command[0]).name} failed with status {result.returncode}; inspect the operation on the source host")
    return result.stdout


class Kubernetes:
    def __init__(self, config):
        self.config = config
        self.prefix = ["k3s", "kubectl", "--kubeconfig", KUBECONFIG, "--context", "default", "--server", config["server"]]

    def command(self, *args, input_value=None):
        return run(self.prefix + list(args), input_value)

    def get(self, kind, name=None, namespace=True, optional=False):
        args = ["get", kind] + ([name] if name else [])
        if namespace:
            args += ["-n", self.config["namespace"] if namespace is True else namespace]
        if optional:
            args += ["--ignore-not-found"]
        output = self.command(*args, "-o", "json")
        return json.loads(output) if output.strip() else None

    def patch(self, resource, path, old, new):
        patch = [{"op": "test", "path": "/metadata/uid", "value": resource["uid"]},
                 {"op": "test", "path": path, "value": old}, {"op": "replace", "path": path, "value": new}]
        self.command("patch", resource["kind"], resource["name"], "-n", self.config["namespace"], "--type=json", "-p", json.dumps(patch))

    def apply(self, value):
        self.command("create", "-f", "-", input_value=json.dumps(value).encode())

    def delete_uid(self, resource, name, uid):
        path = "/api/v1/namespaces/" + self.config["namespace"] + "/" + resource + "/" + name
        options = {"apiVersion": "v1", "kind": "DeleteOptions", "preconditions": {"uid": uid}, "propagationPolicy": "Foreground"}
        self.command("delete", "--raw", path, "-f", "-", input_value=json.dumps(options).encode())


def owned_resource(client, value, database):
    config = client.config
    name = value["metadata"]["name"]
    labels = value["metadata"].get("labels", {})
    if release_resource(value, config) or (labels.get("app.kubernetes.io/part-of") == "flow-like" and name.startswith(config["release"] + "-")):
        return True
    if any(owner.get("uid") == database["metadata"]["uid"] for owner in value["metadata"].get("ownerReferences", [])):
        return True
    owner_secret = database.get("spec", {}).get("bootstrap", {}).get("initdb", {}).get("secret", {}).get("name")
    if value["kind"] == "Secret" and name == owner_secret and labels.get("app.kubernetes.io/managed-by") == "flow-like-database-bootstrap":
        return True
    if name != "flow-like-trust" and not value["metadata"].get("annotations", {}).get("cert-manager.io/certificate-name"):
        return False
    marker = client.get("configmap", "flow-like-access", namespace="kube-system")
    if marker["metadata"].get("labels", {}).get("app.kubernetes.io/managed-by") != "flow-like-access":
        return False
    access = json.loads(marker["data"]["configuration"])
    if access["tls"]["namespace"] != config["namespace"]:
        return False
    if value["kind"] == "ConfigMap":
        return name == "flow-like-trust" and labels.get("app.kubernetes.io/managed-by") == "flow-like-access" and value["metadata"].get("annotations", {}).get("flow-like.io/public-roots-sha256") == marker["data"].get("publicRootsSHA256")
    if name != access["tls"]["secretName"] or value["metadata"].get("annotations", {}).get("cert-manager.io/certificate-name") != name:
        return False
    certificate = client.get("certificates.cert-manager.io", name)
    return (certificate["metadata"].get("labels", {}).get("app.kubernetes.io/managed-by") == "flow-like-access"
            and certificate["spec"].get("secretName") == name and set(certificate["spec"].get("dnsNames", [])) == set(access["dns"]["names"])
            and certificate["spec"].get("issuerRef", {}).get("name") == "flow-like-lab-ca")


def release_resource(resource, config):
    return resource.get("metadata", {}).get("labels", {}).get(INSTANCE) == config["release"]


def unfinished(job):
    return not any(c.get("status") == "True" and c.get("type") in {"Complete", "Failed"} for c in job.get("status", {}).get("conditions", []))


def active_work(pods, jobs, config):
    active = [p["metadata"]["name"] for p in pods if release_resource(p, config)
              and p["metadata"].get("labels", {}).get("flow-like.io/run")
              and p.get("status", {}).get("phase") not in {"Succeeded", "Failed"}]
    active += [j["metadata"]["name"] for j in jobs if release_resource(j, config) and unfinished(j)]
    if active:
        raise ValueError("Active executions or Jobs must finish before maintenance: " + ", ".join(active))


def clean(resource):
    result = {key: value for key, value in resource.items() if key != "status"}
    result["metadata"] = {key: value for key, value in resource["metadata"].items()
                          if key not in {"uid", "resourceVersion", "creationTimestamp", "managedFields", "generation", "ownerReferences"}}
    return result


def references(value, secrets=None, config_maps=None):
    secrets = set() if secrets is None else secrets
    config_maps = set() if config_maps is None else config_maps
    if isinstance(value, dict):
        for key, child in value.items():
            if key in {"secretKeyRef", "secretRef", "secret"} and isinstance(child, dict):
                name = child.get("name") or child.get("secretName")
                if name:
                    secrets.add(name)
            if key in {"configMapKeyRef", "configMapRef", "configMap"} and isinstance(child, dict) and child.get("name"):
                if child["name"] != "kube-root-ca.crt":
                    config_maps.add(child["name"])
            if key == "imagePullSecrets" and isinstance(child, list):
                secrets.update(item["name"] for item in child)
            references(child, secrets, config_maps)
    elif isinstance(value, list):
        for child in value:
            references(child, secrets, config_maps)
    return secrets, config_maps


def inventory(client, include_data=False, hot=False):
    config = client.config
    system = client.get("namespace", "kube-system", namespace=False)
    if system["metadata"]["uid"] != config["clusterUID"]:
        raise ValueError("Kubernetes cluster identity changed")
    namespace = client.get("namespace", config["namespace"], namespace=False)
    if not hot and client.get("hpa")["items"]:
        raise ValueError("Disable release HPAs before cold maintenance; their state is not changed automatically")
    if client.get("daemonset")["items"]:
        raise ValueError("Unexpected DaemonSet in the application namespace")
    controllers, excluded_controllers = [], []
    for kind in ("deployment", "statefulset"):
        for item in client.get(kind)["items"]:
            component = item["metadata"].get("labels", {}).get(COMPONENT)
            if not release_resource(item, config) or component not in WRITERS | set(config["excludedComponents"]):
                raise ValueError("Unexpected controller in application namespace: " + item["metadata"]["name"])
            excluded = component in config["excludedComponents"]
            if excluded:
                app_claims = {v["claim"] for v in config["volumes"].values()}
                volumes = item["spec"]["template"]["spec"].get("volumes", [])
                if any(v.get("persistentVolumeClaim", {}).get("claimName") in app_claims for v in volumes):
                    raise ValueError("Excluded monitoring controller mounts an application data volume")
            (excluded_controllers if excluded else controllers).append({"kind": kind, "name": item["metadata"]["name"], "uid": item["metadata"]["uid"],
                                "component": component, "replicas": item["spec"].get("replicas", 1),
                                "selector": item["spec"]["selector"]["matchLabels"], "manifest": clean(item)})
    if not {"api", "execution-manager", "queue-bridge", "rustfs", "redis", "object-gateway"}.issubset({c["component"] for c in controllers}):
        raise ValueError("Expected the isolated execution release with bundled RustFS and Redis")
    cronjobs = []
    for item in client.get("cronjob")["items"]:
        if not release_resource(item, config) or item["metadata"].get("labels", {}).get(COMPONENT) != "sink-trigger":
            raise ValueError("Unexpected CronJob in application namespace")
        cronjobs.append({"kind": "cronjob", "name": item["metadata"]["name"], "uid": item["metadata"]["uid"],
                         "suspend": item["spec"].get("suspend", False), "hasSuspend": "suspend" in item["spec"], "manifest": clean(item)})
    pods, jobs = client.get("pods")["items"], client.get("jobs")["items"]
    if not hot:
        active_work(pods, jobs, config)
    database = client.get("clusters.postgresql.cnpg.io", config["database"]["cluster"])
    if database["metadata"].get("labels", {}).get("app.kubernetes.io/managed-by") != "flow-like-database-bootstrap":
        raise ValueError("Database is not owned by the database helper")
    primary = database.get("status", {}).get("currentPrimary")
    if not primary or not any(c.get("type") == "Ready" and c.get("status") == "True" for c in database.get("status", {}).get("conditions", [])):
        raise ValueError("Database must have a Ready primary")
    claims = {}
    for component, volume in config["volumes"].items():
        matching = [c for c in controllers if c["component"] == component and c["name"] == volume["controller"]]
        if len(matching) != 1:
            raise ValueError("Configured volume controller does not match the release")
        claim = client.get("pvc", volume["claim"])
        if claim.get("status", {}).get("phase") != "Bound":
            raise ValueError("Data volume must be Bound")
        volumes = matching[0]["manifest"]["spec"]["template"]["spec"].get("volumes", [])
        declared = any(v.get("persistentVolumeClaim", {}).get("claimName") == volume["claim"] for v in volumes)
        if not declared and not (component == "rustfs" and volume["claim"] == "data-" + volume["controller"] + "-0"):
            raise ValueError("Data volume does not belong to its selected controller")
        claims[component] = claim
    for pod in pods:
        if pod.get("status", {}).get("phase") in {"Succeeded", "Failed"}:
            continue
        labels = pod["metadata"].get("labels", {})
        if labels.get("cnpg.io/cluster") == config["database"]["cluster"]:
            continue
        if not release_resource(pod, config) or labels.get(COMPONENT) not in WRITERS | set(config["excludedComponents"]) | {"execution-sandbox", "execution-egress", "object-store-init", "object-store-conformance", "db-migration", "sink-trigger"}:
            raise ValueError("Unexpected running Pod in application namespace")
    result = {"namespaceUID": namespace["metadata"]["uid"], "controllers": controllers, "excludedControllers": excluded_controllers, "cronjobs": cronjobs,
              "databaseUID": database["metadata"]["uid"], "primary": primary,
              "databaseManifest": clean(database), "claims": claims}
    needed_secrets, needed_maps = references([c["manifest"] for c in controllers + excluded_controllers + cronjobs])
    owner_secret = database.get("spec", {}).get("bootstrap", {}).get("initdb", {}).get("secret", {}).get("name")
    if owner_secret:
        needed_secrets.add(owner_secret)
    missing = (needed_secrets - set(config["secrets"])) | (needed_maps - set(config["configMaps"]))
    if missing:
        raise ValueError("Backup allowlist omits referenced credentials or configuration: " + ", ".join(sorted(missing)))
    if include_data:
        resources = []
        identities = []
        for kind, field in (("secret", "secrets"), ("configmap", "configMaps")):
            for name in config[field]:
                value = client.get(kind, name)
                if not owned_resource(client, value, database):
                    raise ValueError("Allowlisted resource has no recognized application ownership: " + name)
                identities.append({"kind": kind, "name": name, "uid": value["metadata"]["uid"], "version": value["metadata"].get("resourceVersion")})
                resources.append(clean(value))
        result["resources"] = resources
        result["resourceIdentities"] = identities
    return result


def save(path, value):
    with tempfile.NamedTemporaryFile(mode="w", dir=path.parent, delete=False) as stream:
        os.chmod(stream.name, 0o600)
        json.dump(value, stream, indent=2)
        stream.flush()
        os.fsync(stream.fileno())
        temporary = Path(stream.name)
    temporary.replace(path)


def wait_absent(client, controller):
    selector = ",".join(k + "=" + v for k, v in controller["selector"].items())
    deadline = time.monotonic() + 240
    while time.monotonic() < deadline:
        pods = json.loads(client.command("get", "pods", "-n", client.config["namespace"], "-l", selector, "-o", "json"))["items"]
        if not pods:
            return
        time.sleep(2)
    raise ValueError("Controller did not stop within maintenance deadline: " + controller["name"])


def check_uids(client, journal):
    if client.get("namespace", "kube-system", namespace=False)["metadata"]["uid"] != client.config["clusterUID"]:
        raise ValueError("Kubernetes cluster identity changed")
    if client.get("namespace", client.config["namespace"], namespace=False)["metadata"]["uid"] != journal["inventory"]["namespaceUID"]:
        raise ValueError("Application namespace was replaced")
    all_controllers = journal["inventory"]["controllers"] + journal["inventory"].get("excludedControllers", [])
    for item in all_controllers + journal["inventory"]["cronjobs"]:
        actual = client.get(item["kind"], item["name"])
        if actual["metadata"]["uid"] != item["uid"]:
            raise ValueError("Maintenance controller was replaced: " + item["name"])
    if client.get("clusters.postgresql.cnpg.io", client.config["database"]["cluster"])["metadata"]["uid"] != journal["inventory"]["databaseUID"]:
        raise ValueError("Database was replaced during maintenance")
    for claim in journal["inventory"]["claims"].values():
        if client.get("pvc", claim["metadata"]["name"])["metadata"]["uid"] != claim["metadata"]["uid"]:
            raise ValueError("Application data volume was replaced during maintenance")
    expected_crons = {(c["name"], c["uid"]) for c in journal["inventory"]["cronjobs"]}
    actual_crons = {(c["metadata"]["name"], c["metadata"]["uid"]) for c in client.get("cronjob")["items"]}
    if actual_crons != expected_crons:
        raise ValueError("CronJob inventory changed during maintenance")
    expected = {(c["kind"], c["name"], c["uid"]) for c in all_controllers}
    actual = {(kind, c["metadata"]["name"], c["metadata"]["uid"]) for kind in ("deployment", "statefulset") for c in client.get(kind)["items"]}
    autoscaled = journal.get("mode", "cold") == "cold" and client.get("hpa")["items"]
    if actual != expected or autoscaled or client.get("daemonset")["items"]:
        raise ValueError("Writer inventory or autoscaling changed during maintenance")
    for resource in journal["inventory"].get("resourceIdentities", []):
        current = client.get(resource["kind"], resource["name"])
        if current["metadata"]["uid"] != resource["uid"] or current["metadata"].get("resourceVersion") != resource["version"]:
            raise ValueError("Application credentials or configuration changed during maintenance")


def remove_reader(client, reader):
    current = client.get("pod", reader["name"], optional=True)
    if current is None:
        return
    if current["metadata"]["uid"] != reader["uid"] or current["metadata"].get("labels", {}).get("app.kubernetes.io/managed-by") != OWNER:
        raise ValueError("Backup reader Pod was replaced; automatic deletion refused")
    client.delete_uid("pods", reader["name"], reader["uid"])
    client.command("wait", "--for=delete", "pod/" + reader["name"], "-n", client.config["namespace"], "--timeout=120s")


def pause(client, journal, path):
    journal["state"] = "pausing"
    save(path, journal)
    for cron in journal["inventory"]["cronjobs"]:
        if cron["hasSuspend"]:
            client.patch(cron, "/spec/suspend", cron["suspend"], True)
        else:
            patch = [{"op": "test", "path": "/metadata/uid", "value": cron["uid"]}, {"op": "add", "path": "/spec/suspend", "value": True}]
            client.command("patch", "cronjob", cron["name"], "-n", client.config["namespace"], "--type=json", "-p", json.dumps(patch))
    ordered = sorted(journal["inventory"]["controllers"], key=lambda c: ({"execution-manager": 1, "rustfs": 2, "redis": 2}.get(c["component"], 0), c["name"]))
    for controller in ordered:
        if controller["component"] == "execution-manager":
            active_work(client.get("pods")["items"], client.get("jobs")["items"], client.config)
        client.patch(controller, "/spec/replicas", controller["replicas"], 0)
        wait_absent(client, controller)
    check_uids(client, journal)
    active_work(client.get("pods")["items"], client.get("jobs")["items"], client.config)
    journal["state"] = "paused"
    save(path, journal)


def resume(client, journal, path):
    check_uids(client, journal)
    expected = {(c["kind"], c["name"], c["uid"]) for c in journal["inventory"]["controllers"] + journal["inventory"].get("excludedControllers", [])}
    actual = {(kind, c["metadata"]["name"], c["metadata"]["uid"]) for kind in ("deployment", "statefulset") for c in client.get(kind)["items"]}
    if actual != expected or client.get("hpa")["items"]:
        raise ValueError("Controller inventory or autoscaling changed; resume requires review")
    for reader in list(journal.get("readers", [])):
        remove_reader(client, reader)
        journal["readers"].remove(reader)
        save(path, journal)
    ordered = sorted(journal["inventory"]["controllers"], key=lambda c: ({"redis": 0, "rustfs": 0, "nats": 1, "execution-manager": 2, "api": 4, "queue-bridge": 4}.get(c["component"], 3), c["name"]))
    for controller in ordered:
        current = client.get(controller["kind"], controller["name"])["spec"].get("replicas", 1)
        if current not in {0, controller["replicas"]}:
            raise ValueError("Replica count changed outside maintenance")
    for controller in ordered:
        current = client.get(controller["kind"], controller["name"])["spec"].get("replicas", 1)
        if current != controller["replicas"]:
            client.patch(controller, "/spec/replicas", current, controller["replicas"])
        if controller["replicas"]:
            client.command("rollout", "status", controller["kind"] + "/" + controller["name"], "-n", client.config["namespace"], "--timeout=240s")
    for cron in journal["inventory"]["cronjobs"]:
        actual = client.get("cronjob", cron["name"])["spec"].get("suspend", False)
        if actual != cron["suspend"]:
            client.patch(cron, "/spec/suspend", actual, cron["suspend"])
    journal["state"] = "resumed"
    save(path, journal)


def snapshot(transport, settings, operation, mode, component, producer=None, data=None, source=None):
    args = ("backup", "--json", "--host", settings["sourceNode"], "--tag", OWNER, "--tag", "set:" + operation,
            "--tag", "mode:" + mode, "--tag", "component:" + component, "--stdin", "--stdin-filename", component)
    if source is not None:
        output = transport.restic(settings, *args, stdin=source)
    elif producer:
        with tempfile.TemporaryFile() as errors:
            process = subprocess.Popen(producer, stdout=subprocess.PIPE, stderr=errors)
            try:
                output = transport.restic(settings, *args, stdin=process.stdout)
                process.stdout.close()
                if process.wait() != 0:
                    raise ValueError("Payload producer failed; this backup set is incomplete")
            finally:
                if process.poll() is None:
                    process.terminate()
                    process.wait()
    else:
        output = transport.restic(settings, *args, input=data)
    summaries = [json.loads(line) for line in output.splitlines() if line.strip()]
    ids = [item["snapshot_id"] for item in summaries if item.get("message_type") == "summary" and item.get("snapshot_id")]
    if len(ids) != 1:
        raise ValueError("Restic did not confirm one completed component")
    return ids[0]


def reader_pod(config, operation, component, node=None):
    pod = {"apiVersion": "v1", "kind": "Pod", "metadata": {"name": "flow-backup-" + operation[:12] + "-" + component,
            "namespace": config["namespace"], "labels": {"app.kubernetes.io/managed-by": OWNER, "flow-like.io/backup-set": operation}},
            "spec": {"restartPolicy": "Never", "automountServiceAccountToken": False, "activeDeadlineSeconds": 7200,
                     "securityContext": {"runAsNonRoot": True, "runAsUser": 10001 if component == "rustfs" else 999,
                                         "runAsGroup": 10001 if component == "rustfs" else 999, "seccompProfile": {"type": "RuntimeDefault"}},
                     "containers": [{"name": "reader", "image": config["readerImage"], "command": ["/bin/sh", "-ec", "exec sleep 7200"],
                                     "resources": {"requests": {"cpu": "10m", "memory": "32Mi"}, "limits": {"memory": "256Mi"}},
                                     "securityContext": {"readOnlyRootFilesystem": True, "allowPrivilegeEscalation": False, "capabilities": {"drop": ["ALL"]}},
                                     "volumeMounts": [{"name": "data", "mountPath": "/data", "readOnly": True}]}],
                     "volumes": [{"name": "data", "persistentVolumeClaim": {"claimName": config["volumes"][component]["claim"], "readOnly": True}}]}}
    if node:
        # A ReadWriteOnce volume attached to a running writer is only mountable on that writer's node.
        pod["spec"]["nodeName"] = node
    return pod


def psql(client, pod):
    return ["exec", "-i", "-n", client.config["namespace"], pod, "-c", "postgres", "--",
            "psql", "-qAt", "-v", "ON_ERROR_STOP=1", "--username=postgres", "--dbname=flowlike"]


def database_counts(client, pod):
    return json.loads(client.command(*psql(client, pod), input_value=b"BEGIN;\n" + COUNTS + b"ROLLBACK;\n"))


def read_line(stream, timeout):
    deadline = time.monotonic() + timeout
    data = b""
    while not data.endswith(b"\n"):
        remaining = deadline - time.monotonic()
        if remaining <= 0 or not select.select([stream], [], [], remaining)[0]:
            raise ValueError("PostgreSQL snapshot session did not answer in time")
        chunk = os.read(stream.fileno(), 65536)
        if not chunk:
            raise ValueError("PostgreSQL snapshot session ended before answering")
        data += chunk
    return data.decode()


@contextlib.contextmanager
def database_snapshot(client, pod):
    # One exported REPEATABLE READ snapshot makes the recorded row counts and pg_dump describe the same instant.
    with tempfile.TemporaryFile() as errors, subprocess.Popen(client.prefix + psql(client, pod), stdin=subprocess.PIPE,
                                                              stdout=subprocess.PIPE, stderr=errors) as session:
        def query(sql):
            session.stdin.write(sql)
            session.stdin.flush()
            return read_line(session.stdout, 3600)
        try:
            name = query(b"BEGIN ISOLATION LEVEL REPEATABLE READ;\nSELECT pg_export_snapshot();\n").strip()
            if not re.fullmatch(r"[0-9A-F]+-[0-9A-F]+(?:-[0-9]+)?", name):
                raise ValueError("PostgreSQL returned an unexpected snapshot identifier")
            yield name, json.loads(query(COUNTS))
            session.stdin.write(b"ROLLBACK;\n")
            session.stdin.close()
            if session.wait(timeout=60):
                raise ValueError("PostgreSQL snapshot session failed; this backup set is incomplete")
        finally:
            if session.poll() is None:
                session.terminate()


def running_pod(client, record, component):
    controller = next(c for c in record["controllers"] if c["name"] == client.config["volumes"][component]["controller"])
    selector = ",".join(k + "=" + v for k, v in controller["selector"].items())
    pods = [p for p in json.loads(client.command("get", "pods", "-n", client.config["namespace"], "-l", selector, "-o", "json"))["items"]
            if p.get("status", {}).get("phase") == "Running" and not p["metadata"].get("deletionTimestamp")]
    if len(pods) != 1 or not pods[0].get("spec", {}).get("nodeName"):
        raise ValueError("Hot backup requires exactly one running " + component + " Pod")
    return pods[0]


def archive_volume(client, journal, path, component, store, node=None):
    pod = reader_pod(client.config, journal["id"], component, node)
    client.apply(pod)
    reader = {"name": pod["metadata"]["name"], "uid": client.get("pod", pod["metadata"]["name"])["metadata"]["uid"]}
    journal["readers"].append(reader)
    save(path, journal)
    try:
        client.command("wait", "--for=condition=Ready", "pod/" + reader["name"], "-n", client.config["namespace"], "--timeout=240s")
        store(component + ".tar", producer=client.prefix + ["exec", "-n", client.config["namespace"], reader["name"], "--",
                                                            "bash", "-euo", "pipefail", "-c", LIVE_ARCHIVE if node else COLD_ARCHIVE])
    finally:
        remove_reader(client, reader)
        journal["readers"].remove(reader)
        save(path, journal)


def redis_archive(client, pod, destination):
    # Package one point-in-time RDB as dump.rdb and as a Redis 7 AOF base, so AOF-enabled Redis loads it too.
    command = client.prefix + ["exec", "-n", client.config["namespace"], pod, "-c", "redis", "--", "sh", "-ec", REDIS_SNAPSHOT]
    with tempfile.TemporaryFile(dir=BASE) as rdb, tempfile.TemporaryFile() as errors:
        if subprocess.run(command, stdout=rdb, stderr=errors, timeout=7200).returncode:
            raise ValueError("Redis snapshot failed; this backup set is incomplete")
        size = rdb.tell()
        rdb.seek(0)
        if rdb.read(5) != b"REDIS":
            raise ValueError("Redis returned no RDB snapshot; this backup set is incomplete")
        manifest = b"file appendonly.aof.1.base.rdb seq 1 type b\n"
        moment = int(time.time())
        def member(name, size):
            info = tarfile.TarInfo("./" + name)
            info.size, info.mode, info.uid, info.gid, info.mtime = size, 0o600, 999, 999, moment
            return info
        # No directory entry: extraction creates appendonlydir, and the volume's fsGroup setgid bit
        # would make a recorded directory mode fail the restore comparison.
        with tarfile.open(fileobj=destination, mode="w") as archive:
            for name in ("dump.rdb", "appendonlydir/appendonly.aof.1.base.rdb"):
                rdb.seek(0)
                archive.addfile(member(name, size), rdb)
            archive.addfile(member("appendonlydir/appendonly.aof.manifest", len(manifest)), io.BytesIO(manifest))
    destination.seek(0)


def same_application(left, right):
    # API failover or endpoint migration does not change the recorded cluster identity.
    return {key: value for key, value in left.items() if key != "server"} == {key: value for key, value in right.items() if key != "server"}


def require_resumed_operations():
    for path in sorted((BASE / "operations").glob("*/journal.json")):
        journal = json.loads(path.read_text())
        if journal.get("mode", "cold") == "cold" and journal.get("state") != "resumed":
            raise ValueError("An earlier maintenance operation needs inspection and explicit resume before a new backup: " + str(path))


def release_interrupted(client):
    # Hot runs pause nothing; a killed run can only leave its read-only reader Pod behind.
    for path in sorted((BASE / "operations").glob("*/journal.json")):
        journal = json.loads(path.read_text())
        if journal.get("mode") != "hot" or (journal["state"] != "running" and not journal["readers"]):
            continue
        for reader in list(journal["readers"]):
            remove_reader(client, reader)
            journal["readers"].remove(reader)
            save(path, journal)
        if journal["state"] == "running":
            journal["state"] = "interrupted"
        save(path, journal)


def retained(times, settings):
    # Restic's keep-daily/weekly/monthly buckets, applied to whole committed sets instead of single snapshots.
    keep = set()
    ordered = sorted(times, key=times.get, reverse=True)
    for count, bucket in ((settings["keepDaily"], lambda moment: moment.date()),
                          (settings["keepWeekly"], lambda moment: moment.isocalendar()[:2]),
                          (settings["keepMonthly"], lambda moment: (moment.year, moment.month))):
        last = None
        for key in ordered:
            if count and bucket(times[key]) != last:
                keep.add(key)
                last = bucket(times[key])
                count -= 1
    return keep


def retain(transport, settings):
    sets = {}
    for item in json.loads(transport.restic(settings, "snapshots", "--json", "--host", settings["sourceNode"], "--tag", OWNER)):
        tags = item.get("tags") or []
        owners = [t.removeprefix("set:") for t in tags if t.startswith("set:")]
        components = [t.removeprefix("component:") for t in tags if t.startswith("component:")]
        if len(owners) != 1 or len(components) != 1 or components[0] in sets.get(owners[0], {}):
            raise ValueError("Repository holds an application snapshot outside exactly one backup set; retention refused")
        sets.setdefault(owners[0], {})[components[0]] = item
    committed = {key: members for key, members in sets.items() if set(members) == COMPONENTS}
    if not committed:
        raise ValueError("No committed backup set exists; retention refused")
    times = {key: datetime.datetime.fromisoformat(members["manifest.json"]["time"]) for key, members in committed.items()}
    keep = retained(times, settings)
    cold = [key for key, members in committed.items() if "mode:hot" not in members["manifest.json"].get("tags", [])]
    if cold:
        keep.add(max(cold, key=times.get))
    if max(times, key=times.get) not in keep:
        raise ValueError("Retention would remove the newest committed backup set; refused")
    newest = max(times.values())
    # Incomplete sets are removed only once a newer set has committed.
    expired = [key for key in sets if key not in keep and (key in committed or all(
        datetime.datetime.fromisoformat(item["time"]) < newest for item in sets[key].values()))]
    if expired:
        transport.restic(settings, "forget", "--prune", *[item["id"] for key in expired for item in sets[key].values()])
    return len(committed) - len([key for key in expired if key in committed]), len(expired)


def backup(client, transport, settings, mode):
    hot = mode == "hot"
    require_resumed_operations()
    if hot:
        release_interrupted(client)
    record = inventory(client, include_data=True, hot=hot)
    spec = importlib.util.spec_from_file_location("application_restore_validation", os.environ.get("FLOW_BACKUP_RESTORE", str(Path(__file__).with_name("application-restore.py"))))
    restore = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(restore)
    restore.role_passwords({"inventory": record})
    transport.checked_repository(settings)
    transport.ensure_escrow(settings)
    operation = uuid.uuid4().hex
    directory = BASE / "operations" / operation
    directory.mkdir(mode=0o700, parents=True, exist_ok=False)
    path = directory / "journal.json"
    # Secret contents only enter encrypted streams, never the maintenance journal.
    public = {"namespaceUID": record["namespaceUID"], "databaseUID": record["databaseUID"],
              "controllers": [{key: value for key, value in c.items() if key != "manifest"} for c in record["controllers"]],
              "excludedControllers": [{key: value for key, value in c.items() if key != "manifest"} for c in record["excludedControllers"]],
              "cronjobs": [{key: value for key, value in c.items() if key != "manifest"} for c in record["cronjobs"]],
              "resourceIdentities": record.get("resourceIdentities", []),
              "claims": {key: {"metadata": {field: value["metadata"][field] for field in ("name", "uid")}} for key, value in record["claims"].items()}}
    journal = {"schemaVersion": 1, "id": operation, "mode": mode, "createdAt": datetime.datetime.now(datetime.timezone.utc).isoformat(),
               "config": client.config, "inventory": public, "state": "running" if hot else "planned", "snapshots": {}, "readers": []}
    save(path, journal)
    print(("Backup" if hot else "Maintenance") + " journal: " + str(path), flush=True)
    def store(component, **payload):
        journal["snapshots"][component] = snapshot(transport, settings, operation, mode, component, **payload)
    try:
        if not hot:
            pause(client, journal, path)
        with database_snapshot(client, record["primary"]) as (name, counts):
            metadata = {"config": client.config, "inventory": record, "mode": mode, "databaseCounts": counts,
                        "helmValues": json.loads(run(["helm", "--kubeconfig", KUBECONFIG, "--kube-context", "default", "get", "values", client.config["release"], "-n", client.config["namespace"], "--all", "-o", "json"]))}
            store("metadata.json", data=json.dumps(metadata).encode())
            store("database.dump", producer=client.prefix + ["exec", "-n", client.config["namespace"], record["primary"], "-c", "postgres", "--",
                                                             "pg_dump", "--format=custom", "--snapshot=" + name, "--username=postgres", "--dbname=flowlike"])
        # Hot object files are copied after the database snapshot, so rows rarely reference objects absent from the set.
        archive_volume(client, journal, path, "rustfs", store, running_pod(client, record, "rustfs")["spec"]["nodeName"] if hot else None)
        if hot:
            with tempfile.TemporaryFile(dir=BASE) as archive:
                redis_archive(client, running_pod(client, record, "redis")["metadata"]["name"], archive)
                store("redis.tar", source=archive)
        else:
            archive_volume(client, journal, path, "redis", store)
        transport.restic(settings, "check")
        check_uids(client, journal)
        manifest = {"schemaVersion": 1, "id": operation, "clusterUID": client.config["clusterUID"], "namespace": client.config["namespace"],
                    "createdAt": journal["createdAt"], "snapshots": journal["snapshots"], "scope": mode + "-application-backup", "complete": True}
        journal["manifestSnapshot"] = snapshot(transport, settings, operation, mode, "manifest.json", data=json.dumps(manifest).encode())
        journal["state"] = "complete"
        save(path, journal)
        if not hot:
            resume(client, journal, path)
    except Exception:
        if hot:
            journal["state"] = "failed"
        save(path, journal)
        print(("Hot backup failed; no workload was paused. Journal: " + str(path)) if hot else
              ("Backup or resume failed. Maintenance state is recorded at " + str(path) + "; inspect it before explicit resume."), file=sys.stderr)
        raise
    print(json.dumps({"backupSet": operation, "mode": mode, "manifestSnapshot": journal["manifestSnapshot"],
                      "status": "Backup committed." + ("" if hot else " Recorded workload state resumed.")}, indent=2), flush=True)
    kept, removed = retain(transport, settings)
    print(f"Retention kept {kept} committed backup sets and removed {removed} expired or incomplete sets.")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--transport-config", required=True, type=Path)
    parser.add_argument("command", choices=("init", "plan", "backup", "resume", "check", "restore-check", "cleanup-restore"))
    parser.add_argument("--operation")
    parser.add_argument("--mode", choices=("hot", "cold"), default="hot", help="hot keeps writers running; cold pauses them")
    parser.add_argument("--application-config", type=Path, help="Public allowlist file; standard input when omitted")
    args = parser.parse_args(argv)
    settings = json.loads(args.transport_config.read_text())
    if os.geteuid() != 0 or socket.gethostname() != settings["sourceNode"]:
        raise ValueError("Run as root on the configured source node")
    os.umask(0o077)
    spec = importlib.util.spec_from_file_location("backup_transport", os.environ["FLOW_BACKUP_TRANSPORT"])
    transport = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(transport)
    transport.BASE = BASE
    transport.check_private_inputs(settings)
    with (BASE / "operation.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        if args.command == "init":
            transport.initialize(settings)
            return
        if args.command == "check":
            transport.verify(settings)
            return
        config = validate(json.loads(args.application_config.read_text()) if args.application_config else json.load(sys.stdin))
        client = Kubernetes(config)
        if args.command == "plan":
            hot = args.mode == "hot"
            record = inventory(client, hot=hot)
            print(json.dumps({"namespace": config["namespace"], "mode": args.mode, "controllers": [{k: c[k] for k in ("kind", "name", "uid", "replicas")} for c in record["controllers"]],
                              "excludedControllers": [{k: c[k] for k in ("kind", "name", "uid")} for c in record["excludedControllers"]],
                              "cronjobs": [c["name"] for c in record["cronjobs"]], "claims": {k: v["metadata"]["name"] for k, v in record["claims"].items()},
                              "limits": ["Hot mode keeps writers running; RustFS files are copied live after the database snapshot." if hot
                                         else "Cold maintenance stops all application writers.",
                                         "No point-in-time recovery or automatic replay of restored queues."]}, indent=2))
        elif args.command == "backup":
            backup(client, transport, settings, args.mode)
        elif args.command == "resume":
            if not args.operation or not re.fullmatch(r"[a-f0-9]{32}", args.operation):
                raise ValueError("Resume requires the recorded operation ID")
            path = BASE / "operations" / args.operation / "journal.json"
            journal = json.loads(transport.private_file(path).read_text())
            if journal.get("mode") == "hot":
                raise ValueError("Hot backups pause no workload; there is nothing to resume")
            if not same_application(journal["config"], config):
                raise ValueError("Resume configuration differs from the maintenance journal")
            resume(client, journal, path)
            print("Recorded workload state resumed.")
        else:
            spec = importlib.util.spec_from_file_location("application_restore", os.environ["FLOW_BACKUP_RESTORE"])
            restore = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(restore)
            if args.command == "restore-check":
                restore.restore_check(sys.modules[__name__], client, transport, settings, args.operation)
            else:
                restore.cleanup(sys.modules[__name__], client, args.operation)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, RuntimeError, KeyError) as error:
        raise SystemExit(str(error)) from None
