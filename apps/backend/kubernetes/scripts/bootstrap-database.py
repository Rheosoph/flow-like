#!/usr/bin/env python3
"""Plan or provision a separately managed PostgreSQL database inside Kubernetes."""

import argparse
import base64
import importlib.util
import json
import os
from pathlib import Path
import re
import secrets
import stat
import tempfile

import nixos

SPEC = importlib.util.spec_from_file_location("foundation", Path(__file__).with_name("bootstrap-platform.py"))
foundation = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(foundation)

OWNER = "flow-like-database-bootstrap"
CHART = {"release": "cloudnative-pg", "namespace": "cnpg-system", "version": "0.29.2",
         "url": "https://github.com/cloudnative-pg/charts/releases/download/cloudnative-pg-v0.29.2/cloudnative-pg-0.29.2.tgz",
         "sha256": "9df3f074ecaa8af10277ad155899470618ea9a565d7c7c48187bdc7887655960"}
OPERATOR_IMAGE = "ghcr.io/cloudnative-pg/cloudnative-pg:1.30.2@sha256:f96f6be3d81ec93819b443c665c575c609342fca840df90d4d87dae314a5b913"
POSTGRES_IMAGE = "ghcr.io/cloudnative-pg/postgresql:18.7-system-trixie@sha256:bd21f0fc02b23e32e05f17102d6facd6c55c5fcde38687b2c1ccbeebd306788f"
ROLES = ("flowlike_migration", "flowlike_api", "flowlike_audit")


def validate(config):
    nixos.fields(config, ("schemaVersion", "namespace", "cluster", "instances", "storageClass", "storageSizeGiB"), ("release",), "database")
    if type(config["schemaVersion"]) is not int or config["schemaVersion"] != 1 or type(config["instances"]) is not int or config["instances"] not in (1, 3):
        raise ValueError("Database schemaVersion must be 1 and instances must be 1 or 3")
    config.setdefault("release", "flow-like")
    for key in ("namespace", "cluster", "storageClass", "release"):
        if not isinstance(config[key], str) or not re.fullmatch(r"[a-z][a-z0-9-]{0,38}[a-z0-9]", config[key]):
            raise ValueError(f"{key} must be a DNS label of 2 to 40 characters")
    nixos.integer(config["storageSizeGiB"], 10, 1048576, "storageSizeGiB")
    return config


def metadata(name, namespace=None):
    result = {"name": name, "labels": {"app.kubernetes.io/managed-by": OWNER}}
    if namespace:
        result["namespace"] = namespace
    return result


def operator_values():
    return {"image": {"repository": OPERATOR_IMAGE.split(":1.30.2@")[0],
                      "tag": OPERATOR_IMAGE.split(":", 1)[1]},
            "replicaCount": 1,
            "resources": {"requests": {"cpu": "100m", "memory": "128Mi"}, "limits": {"memory": "512Mi"}}}


def cluster_manifest(config):
    name, namespace = config["cluster"], config["namespace"]
    return {"apiVersion": "postgresql.cnpg.io/v1", "kind": "Cluster", "metadata": metadata(name, namespace),
            "spec": {"instances": config["instances"], "imageName": POSTGRES_IMAGE,
                     "enableSuperuserAccess": False, "primaryUpdateStrategy": "unsupervised",
                     "bootstrap": {"initdb": {"database": "flowlike", "owner": ROLES[0],
                                               "secret": {"name": name + "-owner"},
                                               # The migration creates restricted API/audit roles and owns the schema.
                                               "postInitApplicationSQL": ["ALTER ROLE flowlike_migration CREATEROLE"]}},
                     "storage": {"storageClass": config["storageClass"], "size": f"{config['storageSizeGiB']}Gi"},
                     "resources": {"requests": {"cpu": "250m", "memory": "512Mi"}, "limits": {"memory": "1Gi"}},
                     "affinity": {"enablePodAntiAffinity": True, "podAntiAffinityType": "required"},
                     "postgresql": {"parameters": {"max_connections": "100", "shared_buffers": "128MB"}}}}


def network_policy(config):
    name, namespace = config["cluster"], config["namespace"]
    selector = {"matchLabels": {"cnpg.io/cluster": name}}
    return {"apiVersion": "networking.k8s.io/v1", "kind": "NetworkPolicy",
            "metadata": metadata(name + "-clients", namespace), "spec": {
                "podSelector": selector, "policyTypes": ["Ingress"], "ingress": [
                    {"from": [{"podSelector": selector}], "ports": [{"protocol": "TCP", "port": 5432}]},
                    {"from": [{"podSelector": {"matchLabels": {"app.kubernetes.io/instance": config["release"]},
                        "matchExpressions": [{"key": "app.kubernetes.io/component", "operator": "In",
                                              "values": ["api", "db-migration", "audit-worker"]}]}}],
                     "ports": [{"protocol": "TCP", "port": 5432}]},
                    {"from": [{"namespaceSelector": {"matchLabels": {"kubernetes.io/metadata.name": CHART["namespace"]}},
                               "podSelector": {"matchLabels": {"app.kubernetes.io/name": "cloudnative-pg"}}}],
                     "ports": [{"protocol": "TCP", "port": 8000}]}]}}


def kubelet_policy(config):
    # Cilium's allow-localhost=policy also applies to kubelet HTTP probes.
    return {"apiVersion": "cilium.io/v2", "kind": "CiliumNetworkPolicy",
            "metadata": metadata(config["cluster"] + "-health", config["namespace"]),
            "spec": {"endpointSelector": {"matchLabels": {"cnpg.io/cluster": config["cluster"]}},
                     "ingress": [{"fromEntities": ["host"],
                                  "toPorts": [{"ports": [{"port": "8000", "protocol": "TCP"}]}]}]}}


def write_private(path, value):
    if path.is_symlink() or (path.exists() and not path.is_file()):
        raise ValueError("Private output must be a regular file")
    with tempfile.NamedTemporaryFile(mode="w", dir=path.parent, delete=False) as stream:
        temporary = Path(stream.name)
        os.chmod(temporary, 0o600)
        stream.write(value)
    temporary.replace(path)


def private_inputs(directory, config, initialize=False):
    directory = directory.absolute()
    if directory.is_symlink():
        raise ValueError("Private directory must not be a symlink")
    if initialize:
        directory.mkdir(mode=0o700, parents=False, exist_ok=False)
        payload = {"config": config, "passwords": {role: secrets.token_hex(32) for role in ROLES}}
        write_private(directory / "credentials.json", json.dumps(payload, indent=2) + "\n")
    path = directory / "credentials.json"
    if (not directory.is_dir() or stat.S_IMODE(directory.stat().st_mode) != 0o700
            or path.is_symlink() or not path.is_file() or stat.S_IMODE(path.stat().st_mode) != 0o600):
        raise ValueError("Use a private directory (0700) containing credentials.json (0600)")
    payload = nixos.read_config(path)
    # Scaling and increasing storage do not rotate database credentials.
    if any(payload["config"][key] != config[key] for key in ("namespace", "cluster")):
        raise ValueError("Credentials belong to a different database")
    if set(payload.get("passwords", {})) != set(ROLES) or any(
            not isinstance(value, str) or not re.fullmatch(r"[a-f0-9]{64}", value) for value in payload["passwords"].values()):
        raise ValueError("Invalid database credential record")
    return payload["passwords"]


def owner_secret(config, passwords):
    return {"apiVersion": "v1", "kind": "Secret", "metadata": metadata(config["cluster"] + "-owner", config["namespace"]),
            "type": "kubernetes.io/basic-auth",
            "data": {key: base64.b64encode(value.encode()).decode()
                     for key, value in {"username": ROLES[0], "password": passwords[ROLES[0]]}.items()}}


def connection_environment(config, passwords, ca_file):
    host = f"{config['cluster']}-rw.{config['namespace']}.svc.cluster.local"
    values = {"DATABASE_PROVIDER": "postgresql", "DATABASE_CA_FILE": str(ca_file.resolve())}
    for key, role in zip(("DATABASE_URL", "API_DATABASE_URL", "AUDIT_DATABASE_URL"), ROLES):
        values[key] = f"postgresql://{role}:{passwords[role]}@{host}:5432/flowlike?sslmode=verify-full&sslrootcert=/etc/database/ca.crt"
    return values


def owned(resource):
    if resource and resource.get("metadata", {}).get("labels", {}).get("app.kubernetes.io/managed-by") != OWNER:
        raise ValueError("Refusing to adopt an existing database resource owned by another installation")


def provision(client, args, config, passwords):
    foundation.validate_context(json.loads(client.kubectl("config", "view", "--minify", "-o", "json")), args)
    storage = client.get("storageclass", config["storageClass"])
    if storage.get("reclaimPolicy") != "Retain":
        raise ValueError("Database storage must use a Retain storage class")
    ready = [n for n in client.get("nodes")["items"] if any(c.get("type") == "Ready" and c.get("status") == "True"
              for c in n.get("status", {}).get("conditions", [])) and not n.get("spec", {}).get("unschedulable")]
    if len(ready) < config["instances"]:
        raise ValueError("Insufficient Ready nodes for required database anti-affinity")
    marker = client.get("configmap", "flow-like-database-bootstrap", "-n", "kube-system", optional=True)
    owned(marker)
    if marker and json.loads(marker["data"]["identity"]) != {key: config[key] for key in ("namespace", "cluster")}:
        raise ValueError("Database bootstrap marker selects a different database")
    releases = foundation.list_releases(client)
    for release in releases:
        if release.get("chart", "").startswith("cloudnative-pg-") and (
                release.get("name"), release.get("namespace")) != (CHART["release"], CHART["namespace"]):
            raise ValueError("An unrelated PostgreSQL operator already manages this cluster")
    existing_operator = [r for r in releases if r["name"] == CHART["release"] and r["namespace"] == CHART["namespace"]]
    if existing_operator and (not marker or existing_operator[0]["chart"] != "cloudnative-pg-" + CHART["version"]):
        raise ValueError("Refusing to adopt or upgrade an existing PostgreSQL operator")
    cluster = None
    if client.get("crd", "clusters.postgresql.cnpg.io", optional=True):
        if not marker:
            raise ValueError("An existing PostgreSQL operator requires its own administration workflow")
        cluster = client.get("clusters.postgresql.cnpg.io", config["cluster"], "-n", config["namespace"], optional=True)
        owned(cluster)
        if cluster:
            old = cluster["spec"]
            if old["imageName"] != POSTGRES_IMAGE or old["storage"]["storageClass"] != config["storageClass"]:
                raise ValueError("Database image/storage-class changes need a separately reviewed migration")
            if int(old["storage"]["size"].removesuffix("Gi")) > config["storageSizeGiB"] or old["instances"] > config["instances"]:
                raise ValueError("Database storage or instance reduction needs separate maintenance")
    desired_secret = owner_secret(config, passwords)
    existing_secret = client.get("secret", desired_secret["metadata"]["name"], "-n", config["namespace"], optional=True)
    owned(existing_secret)
    if existing_secret and existing_secret.get("data") != desired_secret["data"]:
        raise ValueError("Existing database owner credentials differ; this helper does not rotate them")
    if cluster and not existing_secret:
        raise ValueError("Existing database lost its owner Secret; restore it instead of generating new credentials")
    owned(client.get("networkpolicy", config["cluster"] + "-clients", "-n", config["namespace"], optional=True))
    cilium = client.get("crd", "ciliumnetworkpolicies.cilium.io", optional=True) is not None
    if cilium:
        owned(client.get("ciliumnetworkpolicy", config["cluster"] + "-health", "-n", config["namespace"], optional=True))
    with tempfile.TemporaryDirectory(prefix="flow-like-postgresql-") as temp:
        chart, values = Path(temp) / "operator.tgz", Path(temp) / "operator.json"
        foundation.fetch_chart(CHART, chart)
        values.write_text(json.dumps(operator_values()))
        rendered = client.helm("template", CHART["release"], str(chart), "-n", CHART["namespace"], "-f", str(values))
        if OPERATOR_IMAGE not in rendered:
            raise ValueError("The operator chart did not render the pinned image")
        client.apply({"apiVersion": "v1", "kind": "ConfigMap", "metadata": metadata("flow-like-database-bootstrap", "kube-system"),
                      "data": {"identity": json.dumps({key: config[key] for key in ("namespace", "cluster")})}})
        if not client.get("namespace", config["namespace"], optional=True):
            client.apply({"apiVersion": "v1", "kind": "Namespace", "metadata": metadata(config["namespace"])})
        print("Installing pinned CloudNativePG operator...", flush=True)
        client.helm("upgrade", "--install", CHART["release"], str(chart), "--namespace", CHART["namespace"],
                    "--create-namespace", "--values", str(values), "--wait", "--timeout", "10m")
    client.kubectl("wait", "--for=condition=Established", "crd/clusters.postgresql.cnpg.io", "--timeout=120s")
    client.apply(desired_secret)
    client.apply(network_policy(config))
    if cilium:
        client.apply(kubelet_policy(config))
    client.apply(cluster_manifest(config))
    print("Waiting for PostgreSQL and verified TLS configuration...", flush=True)
    client.kubectl("wait", "--for=condition=Ready", "clusters.postgresql.cnpg.io/" + config["cluster"],
                   "-n", config["namespace"], "--timeout=600s")
    ca = client.get("secret", config["cluster"] + "-ca", "-n", config["namespace"])
    ca_file = args.private_dir / "database-ca.pem"
    certificate = base64.b64decode(ca["data"]["ca.crt"], validate=True).decode()
    if "-----BEGIN CERTIFICATE-----" not in certificate:
        raise ValueError("PostgreSQL CA Secret contains no PEM certificate")
    write_private(ca_file, certificate)
    write_private(args.private_dir / "setup-environment.json", json.dumps(connection_environment(config, passwords, ca_file), indent=2) + "\n")
    print("PostgreSQL ready. Private connection settings saved for setup-config.py; credentials were not printed.")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--config", required=True, type=Path)
    parser.add_argument("--private-dir", required=True, type=Path)
    parser.add_argument("--kubeconfig", required=True, type=Path)
    parser.add_argument("--context", required=True)
    parser.add_argument("--server", required=True)
    parser.add_argument("--initialize", action="store_true", help="Generate local private credentials; no cluster changes")
    parser.add_argument("--apply", action="store_true")
    args = parser.parse_args(argv)
    if args.initialize and args.apply:
        raise ValueError("Initialize private credentials separately before applying")
    config = validate(nixos.read_config(args.config))
    target = foundation.arguments(["--kubeconfig", str(args.kubeconfig), "--context", args.context, "--server", args.server])
    args.kubeconfig, args.server = target.kubeconfig, target.server
    args.private_dir = args.private_dir.absolute()
    if args.initialize:
        private_inputs(args.private_dir, config, True)
        print("Created private database credentials. No cluster resources were changed.")
    elif args.apply:
        provision(foundation.Client(args), args, config, private_inputs(args.private_dir, config))
    else:
        print(json.dumps({"mode": "plan", "target": args.server, "operator": CHART,
                          "cluster": cluster_manifest(config), "networkPolicy": network_policy(config),
                          "limits": ["No automatic database upgrades, removal or credential rotation.",
                                     "Backups and a restore rehearsal are required separately.",
                                     "One instance provides no PostgreSQL failover."]}, indent=2))
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (ValueError, KeyError, OSError) as error:
        raise SystemExit(str(error)) from None
