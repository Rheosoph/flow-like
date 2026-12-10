#!/usr/bin/env python3
"""Verify a hot or cold backup in a new namespace with outbound traffic denied and dispatch absent."""

import base64
import copy
import json
import re
import subprocess
import tempfile
import urllib.parse
import uuid

ROLES = {"flowlike_migration", "flowlike_api", "flowlike_audit"}
EXPECTED = {"metadata.json", "database.dump", "rustfs.tar", "redis.tar"}


def completed_set(transport, settings, config, operation):
    if not re.fullmatch(r"[a-f0-9]{32}", operation or ""):
        raise ValueError("Select a full backup-set ID")
    snapshots = json.loads(transport.restic(settings, "snapshots", "--json", "--host", settings["sourceNode"],
                                           "--tag", "flow-like-application-backup,set:" + operation))
    matching = {s["id"]: s for s in snapshots if {"flow-like-application-backup", "set:" + operation}.issubset(s.get("tags", []))}
    manifests = [s for s in matching.values() if "component:manifest.json" in s.get("tags", [])]
    if len(manifests) != 1:
        raise ValueError("Backup set has no unique completion manifest")
    manifest = json.loads(transport.restic(settings, "dump", manifests[0]["id"], "manifest.json"))
    if (manifest.get("schemaVersion") != 1 or manifest.get("id") != operation or manifest.get("complete") is not True
            or manifest.get("clusterUID") != config["clusterUID"] or manifest.get("namespace") != config["namespace"]
            or manifest.get("scope") not in {"cold-application-backup", "hot-application-backup"}
            or set(manifest.get("snapshots", {})) != EXPECTED):
        raise ValueError("Completion manifest does not describe this source application")
    for component, snapshot in manifest["snapshots"].items():
        if snapshot not in matching or "component:" + component not in matching[snapshot].get("tags", []):
            raise ValueError("A committed component snapshot is absent or belongs to another backup set")
    metadata = json.loads(transport.restic(settings, "dump", manifest["snapshots"]["metadata.json"], "metadata.json"))
    recorded = metadata.get("config", {})
    if ({key: value for key, value in recorded.items() if key != "server"} != {key: value for key, value in config.items() if key != "server"}
            or not isinstance(metadata.get("databaseCounts"), dict)):
        raise ValueError("Backup configuration differs from the selected application")
    return manifest, metadata


def role_passwords(metadata):
    passwords = {}
    for resource in metadata["inventory"]["resources"]:
        if resource.get("kind") != "Secret":
            continue
        for key, encoded in resource.get("data", {}).items():
            if key not in {"DATABASE_URL", "API_DATABASE_URL", "AUDIT_DATABASE_URL"}:
                continue
            value = base64.b64decode(encoded, validate=True).decode()
            parsed = urllib.parse.urlsplit(value)
            role = urllib.parse.unquote(parsed.username or "")
            password = urllib.parse.unquote(parsed.password or "")
            if parsed.scheme not in {"postgresql", "postgres"} or parsed.path != "/flowlike" or role not in ROLES or not password:
                raise ValueError("Application database credential URL is invalid")
            if role in passwords and passwords[role] != password:
                raise ValueError("Conflicting application role credentials")
            passwords[role] = password
    if set(passwords) != ROLES:
        raise ValueError("Backup must contain credentials for exactly the three application roles")
    return passwords


def pipeline(producer, consumer, producer_env=None):
    with tempfile.TemporaryFile() as producer_errors, tempfile.TemporaryFile() as consumer_errors:
        process = subprocess.Popen(producer, stdout=subprocess.PIPE, stderr=producer_errors, env=producer_env)
        try:
            result = subprocess.run(consumer, stdin=process.stdout, stdout=subprocess.DEVNULL, stderr=consumer_errors, timeout=7200)
            process.stdout.close()
            status = process.wait(timeout=60)
            if result.returncode or status:
                raise ValueError("Restore stream or verification failed; inspect the isolated namespace before cleanup")
        finally:
            if process.poll() is None:
                process.terminate()
                process.wait(timeout=30)


def labels(app, operation):
    return {"app.kubernetes.io/managed-by": app.OWNER, "flow-like.io/restore-operation": operation}


def meta(app, operation, namespace, name):
    result = {"name": name, "labels": labels(app, operation)}
    if namespace:
        result["namespace"] = namespace
    return result


def deny_policies(app, operation, namespace):
    return [
        {"apiVersion": "networking.k8s.io/v1", "kind": "NetworkPolicy", "metadata": meta(app, operation, namespace, "restore-deny-all"),
         "spec": {"podSelector": {}, "policyTypes": ["Ingress", "Egress"], "ingress": [], "egress": []}},
        {"apiVersion": "cilium.io/v2", "kind": "CiliumNetworkPolicy", "metadata": meta(app, operation, namespace, "restore-deny-all"),
         "spec": {"endpointSelector": {}, "ingressDeny": [{"fromEntities": ["all"]}], "egressDeny": [{"toEntities": ["all"]}]}}
    ]


def claim(app, operation, namespace, name, size, storage_class):
    if not isinstance(size, str) or not re.fullmatch(r"[1-9][0-9]*(?:Gi|Mi|Ti)", size):
        raise ValueError("Restore storage size must be an explicit positive binary quantity")
    return {"apiVersion": "v1", "kind": "PersistentVolumeClaim", "metadata": meta(app, operation, namespace, name),
            "spec": {"accessModes": ["ReadWriteOnce"], "storageClassName": storage_class, "resources": {"requests": {"storage": size}}}}


def database_pod(app, operation, namespace, image):
    if not isinstance(image, str) or not re.fullmatch(r"[a-zA-Z0-9./:_-]+@sha256:[a-f0-9]{64}", image):
        raise ValueError("Restore PostgreSQL image must retain its source digest")
    return {"apiVersion": "v1", "kind": "Pod", "metadata": meta(app, operation, namespace, "database"),
            "spec": {"restartPolicy": "Never", "automountServiceAccountToken": False, "activeDeadlineSeconds": 7200,
                     "securityContext": {"runAsNonRoot": True, "runAsUser": 26, "runAsGroup": 26, "fsGroup": 26,
                                         "seccompProfile": {"type": "RuntimeDefault"}},
                     "containers": [{"name": "postgres", "image": image,
                                     "env": [{"name": "PGDATA", "value": "/var/lib/postgresql/data/pgdata"}],
                                     "command": ["/bin/bash", "-euo", "pipefail", "-c",
                                                 "test ! -e \"$PGDATA/PG_VERSION\"; initdb -D \"$PGDATA\" --auth-local=trust --auth-host=reject; exec postgres -D \"$PGDATA\" -c listen_addresses='' -c unix_socket_directories=/tmp"],
                                     "securityContext": {"readOnlyRootFilesystem": True, "allowPrivilegeEscalation": False, "capabilities": {"drop": ["ALL"]}},
                                     "readinessProbe": {"exec": {"command": ["pg_isready", "-h", "/tmp", "-U", "postgres"]}, "periodSeconds": 2},
                                     "resources": {"requests": {"cpu": "100m", "memory": "128Mi"}, "limits": {"memory": "1Gi"}},
                                     "volumeMounts": [{"name": "data", "mountPath": "/var/lib/postgresql/data"}, {"name": "tmp", "mountPath": "/tmp"}]}],
                     "volumes": [{"name": "data", "persistentVolumeClaim": {"claimName": "database-data"}}, {"name": "tmp", "emptyDir": {"sizeLimit": "128Mi"}}]}}


def write_pod(app, config, operation, component):
    pod = app.reader_pod(config, operation, component)
    pod["metadata"] = meta(app, operation, config["namespace"], component + "-files")
    pod["spec"]["securityContext"]["fsGroup"] = 10001 if component == "rustfs" else 999
    pod["spec"]["containers"][0]["volumeMounts"][0]["readOnly"] = False
    pod["spec"]["volumes"][0]["persistentVolumeClaim"] = {"claimName": component + "-data"}
    return pod


def check_namespace(client, journal, app):
    actual = client.get("namespace", journal["namespace"], namespace=False)
    expected_labels = labels(app, journal["id"])
    if actual["metadata"]["uid"] != journal["namespaceUID"] or any(actual["metadata"].get("labels", {}).get(k) != v for k, v in expected_labels.items()):
        raise ValueError("Restore namespace identity or ownership changed")
    return actual


def record_resource(client, app, journal, path, kind, name):
    value = client.get(kind, name)
    record = {"kind": kind, "name": name, "uid": value["metadata"]["uid"]}
    journal["resources"].append(record)
    app.save(path, journal)
    return value


def restore_check(app, client, transport, settings, operation):
    # Validate source identity and available single-replica capacity before creating anything.
    if client.get("namespace", "kube-system", namespace=False)["metadata"]["uid"] != client.config["clusterUID"]:
        raise ValueError("Kubernetes cluster identity changed")
    transport.checked_repository(settings)
    manifest, metadata = completed_set(transport, settings, client.config, operation)
    passwords = role_passwords(metadata)
    storage = client.get("storageclass", client.config["restoreStorageClass"], namespace=False)
    if storage.get("provisioner") != "driver.longhorn.io" or storage.get("parameters", {}).get("numberOfReplicas") != "1" or storage.get("reclaimPolicy") != "Retain":
        raise ValueError("This rehearsal requires an explicit one-replica Longhorn StorageClass with Retain")
    client.get("crd", "ciliumnetworkpolicies.cilium.io", namespace=False)
    restore_id = uuid.uuid4().hex
    namespace = "flow-restore-" + restore_id[:20]
    directory = app.BASE / "restores" / restore_id
    directory.mkdir(mode=0o700, parents=True, exist_ok=False)
    path = directory / "journal.json"
    journal = {"schemaVersion": 1, "id": restore_id, "backupSet": operation, "namespace": namespace,
               "clusterUID": client.config["clusterUID"], "resources": [], "volumes": [], "state": "creating"}
    app.save(path, journal)
    target_config = copy.deepcopy(client.config)
    target_config["namespace"] = namespace
    target = app.Kubernetes(target_config)
    target.apply({"apiVersion": "v1", "kind": "Namespace", "metadata": meta(app, restore_id, None, namespace)})
    observed = target.get("namespace", namespace, namespace=False)
    journal.update(namespaceUID=observed["metadata"]["uid"], namespaceLabels=observed["metadata"]["labels"])
    app.save(path, journal)
    print("Isolated restore journal: " + str(path), flush=True)
    try:
        for policy in deny_policies(app, restore_id, namespace):
            target.apply(policy)
            record_resource(target, app, journal, path, "networkpolicy" if policy["kind"] == "NetworkPolicy" else "ciliumnetworkpolicy", "restore-deny-all")
        sizes = {component: value["spec"]["resources"]["requests"]["storage"] for component, value in metadata["inventory"]["claims"].items()}
        sizes["database"] = metadata["inventory"]["databaseManifest"]["spec"]["storage"]["size"]
        for component, size in sizes.items():
            name = component + "-data"
            target.apply(claim(app, restore_id, namespace, name, size, target_config["restoreStorageClass"]))
            record_resource(target, app, journal, path, "pvc", name)
            target.command("wait", "--for=jsonpath={.status.phase}=Bound", "pvc/" + name, "-n", namespace, "--timeout=300s")
            pvc = target.get("pvc", name)
            pv = target.get("pv", pvc["spec"]["volumeName"], namespace=False)
            handle = pv["spec"]["csi"]["volumeHandle"]
            volume = target.get("volumes.longhorn.io", handle, namespace="longhorn-system")
            journal["volumes"].append({"pvName": pv["metadata"]["name"], "pvUID": pv["metadata"]["uid"], "pvcUID": pvc["metadata"]["uid"],
                                       "volumeName": handle, "volumeUID": volume["metadata"]["uid"]})
            app.save(path, journal)
        target.apply(database_pod(app, restore_id, namespace, metadata["inventory"]["databaseManifest"]["spec"]["imageName"]))
        record_resource(target, app, journal, path, "pod", "database")
        target.command("wait", "--for=condition=Ready", "pod/database", "-n", namespace, "--timeout=300s")
        statements = ["CREATE ROLE " + role + " LOGIN" + (" CREATEROLE" if role == "flowlike_migration" else "")
                      + " PASSWORD '" + passwords[role].replace("'", "''") + "';" for role in sorted(ROLES)]
        statements.append("CREATE DATABASE flowlike OWNER flowlike_migration;")
        target.command("exec", "-i", "-n", namespace, "database", "-c", "postgres", "--", "psql", "-h", "/tmp", "-q", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "postgres", input_value="\n".join(statements).encode())
        pipeline(transport.restic_command(settings, "dump", manifest["snapshots"]["database.dump"], "database.dump"),
                 target.prefix + ["exec", "-i", "-n", namespace, "database", "-c", "postgres", "--", "pg_restore", "-h", "/tmp", "--exit-on-error", "--username=postgres", "--dbname=flowlike"],
                 producer_env=transport.restic_environment(settings))
        # The source uses its default socket; this isolated PostgreSQL instance only uses /tmp.
        original_command = target.command
        def socket_command(*args, **kwargs):
            values = list(args)
            if "psql" in values:
                position = values.index("psql") + 1
                values[position:position] = ["-h", "/tmp"]
            return original_command(*values, **kwargs)
        target.command = socket_command
        if app.database_counts(target, "database") != metadata["databaseCounts"]:
            raise ValueError("Restored database table counts differ from the source snapshot")
        target.command = original_command
        for component in ("rustfs", "redis"):
            pod = write_pod(app, target_config, restore_id, component)
            target.apply(pod)
            name = pod["metadata"]["name"]
            record_resource(target, app, journal, path, "pod", name)
            target.command("wait", "--for=condition=Ready", "pod/" + name, "-n", namespace, "--timeout=240s")
            producer = transport.restic_command(settings, "dump", manifest["snapshots"][component + ".tar"], component + ".tar")
            command = target.prefix + ["exec", "-i", "-n", namespace, name, "--", "tar", "-C", "/data", "--no-same-owner", "--same-permissions", "-f", "-"]
            pipeline(producer, command + ["-x"], producer_env=transport.restic_environment(settings))
            pipeline(producer, command + ["-d"], producer_env=transport.restic_environment(settings))
        check_namespace(target, journal, app)
        journal["state"] = "verified"
        app.save(path, journal)
        print(json.dumps({"restoreOperation": restore_id, "namespace": namespace, "backupSet": operation,
                          "status": "Database row counts and restored volume contents verified. Application services and Redis dispatch were never started; outbound traffic remains denied."}, indent=2))
    except Exception:
        app.save(path, journal)
        print("Restore rehearsal stopped. Resources remain isolated for inspection; journal: " + str(path), flush=True)
        raise


def retained_volumes(target, journal, delete=False):
    observed = []
    for volume in journal["volumes"]:
        pv = target.get("pv", volume["pvName"], namespace=False, optional=True)
        lv = target.get("volumes.longhorn.io", volume["volumeName"], namespace="longhorn-system", optional=True)
        if (pv is not None and (pv["metadata"]["uid"] != volume["pvUID"] or pv["spec"].get("claimRef", {}).get("uid") != volume["pvcUID"])) or (lv is not None and lv["metadata"]["uid"] != volume["volumeUID"]):
            raise ValueError("Restore volume identity changed; cleanup refused")
        observed.append((volume, pv, lv))
    if not delete:
        return
    for volume, pv, lv in observed:
        if lv is not None:
            target.command("wait", "--for=jsonpath={.status.state}=detached", "volumes.longhorn.io/" + volume["volumeName"], "-n", "longhorn-system", "--timeout=300s")
        for url, uid, present in (("/apis/longhorn.io/v1beta2/namespaces/longhorn-system/volumes/" + volume["volumeName"], volume["volumeUID"], lv),
                                  ("/api/v1/persistentvolumes/" + volume["pvName"], volume["pvUID"], pv)):
            if present is None:
                continue
            options = {"apiVersion": "v1", "kind": "DeleteOptions", "preconditions": {"uid": uid}}
            target.command("delete", "--raw", url, "-f", "-", input_value=json.dumps(options).encode())


def cleanup(app, client, operation):
    if not re.fullmatch(r"[a-f0-9]{32}", operation or ""):
        raise ValueError("Cleanup requires a recorded restore-operation ID")
    path = app.BASE / "restores" / operation / "journal.json"
    journal = json.loads(path.read_text())
    if client.get("namespace", "kube-system", namespace=False)["metadata"]["uid"] != journal["clusterUID"]:
        raise ValueError("Kubernetes cluster identity changed")
    config = copy.deepcopy(client.config)
    config["namespace"] = journal["namespace"]
    target = app.Kubernetes(config)
    if target.get("namespace", config["namespace"], namespace=False, optional=True) is None:
        retained_volumes(target, journal, delete=True)
        journal["state"] = "cleaned"
        app.save(path, journal)
        print("Restore namespace is already absent; journal retained.")
        return
    check_namespace(target, journal, app)
    # Preflight every recorded resource before deleting any of them.
    for resource in journal["resources"]:
        current = target.get(resource["kind"], resource["name"], optional=True)
        if current is None:
            continue
        if current["metadata"]["uid"] != resource["uid"] or current["metadata"].get("labels", {}).get("flow-like.io/restore-operation") != operation:
            raise ValueError("Restore resource was replaced; cleanup refused")
    for kind in ("deployment", "statefulset", "daemonset", "cronjob", "job", "service", "secret"):
        if target.get(kind)["items"]:
            raise ValueError("Unexpected resources in restore namespace; cleanup refused")
    for kind in ("pod", "pvc", "networkpolicy", "ciliumnetworkpolicy"):
        expected = {(r["name"], r["uid"]) for r in journal["resources"] if r["kind"] == kind}
        if any((v["metadata"]["name"], v["metadata"]["uid"]) not in expected for v in target.get(kind)["items"]):
            raise ValueError("Unrecorded resources in restore namespace; cleanup refused")
    if any(v["metadata"]["name"] != "kube-root-ca.crt" for v in target.get("configmap")["items"]):
        raise ValueError("Unexpected ConfigMap in restore namespace; cleanup refused")
    retained_volumes(target, journal)
    journal["state"] = "cleaning"
    app.save(path, journal)
    for resource in journal["resources"]:
        if resource["kind"] != "pod":
            continue
        if target.get("pod", resource["name"], optional=True) is None:
            continue
        target.delete_uid("pods", resource["name"], resource["uid"])
        target.command("wait", "--for=delete", "pod/" + resource["name"], "-n", config["namespace"], "--timeout=180s")
    for resource in journal["resources"]:
        if resource["kind"] == "pvc":
            if target.get("pvc", resource["name"], optional=True) is None:
                continue
            target.delete_uid("persistentvolumeclaims", resource["name"], resource["uid"])
            target.command("wait", "--for=delete", "pvc/" + resource["name"], "-n", config["namespace"], "--timeout=180s")
    retained_volumes(target, journal, delete=True)
    options = {"apiVersion": "v1", "kind": "DeleteOptions", "preconditions": {"uid": journal["namespaceUID"]}}
    target.command("delete", "--raw", "/api/v1/namespaces/" + config["namespace"], "-f", "-", input_value=json.dumps(options).encode())
    target.command("wait", "--for=delete", "namespace/" + config["namespace"], "--timeout=300s")
    journal["state"] = "cleaned"
    app.save(path, journal)
    print("Recorded restore resources removed; journal retained.")
