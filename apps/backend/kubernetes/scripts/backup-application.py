#!/usr/bin/env python3
"""Plan or run reviewed application maintenance backups on the source server."""

import argparse
import importlib.util
import json
import os
from pathlib import Path
import shlex
import subprocess
import sys

import nixos

sys.dont_write_bytecode = True

SPEC = importlib.util.spec_from_file_location("control_plane_controller", Path(__file__).with_name("backup-control-plane.py"))
control = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(control)
SPEC = importlib.util.spec_from_file_location("application_runtime", Path(__file__).parents[1] / "nix/modules/application-backup.py")
runtime = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(runtime)


def derive_configuration(site, database, documents, cluster_uid, restore_storage_class, excluded):
    namespace = database["metadata"]["namespace"]
    if database["metadata"].get("labels", {}).get("app.kubernetes.io/managed-by") != "flow-like-database-bootstrap":
        raise ValueError("Select a database owned by the database helper")
    controllers = [d for d in documents if d.get("kind") in {"Deployment", "StatefulSet"}]
    releases = {d["metadata"].get("labels", {}).get(runtime.INSTANCE) for d in controllers}
    if len(releases) != 1 or None in releases:
        raise ValueError("Render exactly one labelled application release")
    release = releases.pop()
    if any(d.get("metadata", {}).get("namespace", namespace) != namespace for d in documents):
        raise ValueError("Rendered resources must belong to the database namespace")
    components = {}
    for controller in controllers:
        component = controller["metadata"].get("labels", {}).get(runtime.COMPONENT)
        if component in components or component not in runtime.WRITERS | set(excluded):
            raise ValueError("Unexpected or duplicated rendered controller component")
        components[component] = controller
    if not {"api", "execution-manager", "queue-bridge", "rustfs", "redis", "object-gateway"}.issubset(components):
        raise ValueError("Render the isolated execution release with bundled RustFS and Redis")
    secrets, maps = runtime.references(documents)
    for resource in documents:
        if resource.get("kind") == "Secret":
            secrets.add(resource["metadata"]["name"])
        if resource.get("kind") == "Ingress":
            secrets.update(t["secretName"] for t in resource["spec"].get("tls", []) if t.get("secretName"))
    secrets.add(database["spec"]["bootstrap"]["initdb"]["secret"]["name"])
    secrets.add(database["status"]["certificates"]["serverCASecret"])
    rustfs, redis = components["rustfs"], components["redis"]
    claims = [v["persistentVolumeClaim"]["claimName"] for v in redis["spec"]["template"]["spec"].get("volumes", []) if "persistentVolumeClaim" in v]
    if len(claims) != 1:
        raise ValueError("Redis must declare exactly one data PVC")
    return runtime.validate({"schemaVersion": 1, "server": site["cluster"]["apiServer"], "clusterUID": cluster_uid,
        "namespace": namespace, "release": release, "database": {"cluster": database["metadata"]["name"], "name": "flowlike"},
        "volumes": {"rustfs": {"claim": "data-" + rustfs["metadata"]["name"] + "-0", "controller": rustfs["metadata"]["name"]},
                    "redis": {"claim": claims[0], "controller": redis["metadata"]["name"]}},
        "secrets": sorted(secrets), "configMaps": sorted(maps), "readerImage": database["spec"]["imageName"],
        "restoreStorageClass": restore_storage_class, "excludedComponents": sorted(excluded)})


def configure(args, site):
    if not all((args.manifest, args.kubeconfig, args.context, args.namespace, args.database, args.output)):
        raise ValueError("Configure needs --manifest, --kubeconfig, --context, --namespace, --database and --output")
    if args.output.exists() or args.output.is_symlink():
        raise ValueError("Choose a new configuration output; review it before replacing an older configuration")
    try:
        import yaml
    except ImportError:
        raise ValueError("Configure requires PyYAML; use the repository Nix development shell") from None
    class UniqueLoader(yaml.SafeLoader):
        pass
    def mapping(loader, node, deep=False):
        result = {}
        for key_node, value_node in node.value:
            key = loader.construct_object(key_node, deep=deep)
            if key in result:
                raise ValueError("Rendered YAML contains duplicate mapping keys")
            result[key] = loader.construct_object(value_node, deep=deep)
        return result
    UniqueLoader.add_constructor(yaml.resolver.BaseResolver.DEFAULT_MAPPING_TAG, mapping)
    documents = [d for d in yaml.load_all(args.manifest.read_text(), Loader=UniqueLoader) if d]
    prefix = ["kubectl", "--kubeconfig", str(args.kubeconfig), "--context", args.context]
    def read(*arguments):
        return json.loads(runtime.run(prefix + list(arguments)))
    context = read("config", "view", "--minify", "-o", "json")
    clusters = context.get("clusters", [])
    if len(clusters) != 1 or clusters[0]["cluster"].get("server") != site["cluster"]["apiServer"] or clusters[0]["cluster"].get("insecure-skip-tls-verify"):
        raise ValueError("Kubeconfig must select the exact site API endpoint with TLS verification")
    database = read("get", "clusters.postgresql.cnpg.io", args.database, "-n", args.namespace, "-o", "json")
    uid = read("get", "namespace", "kube-system", "-o", "json")["metadata"]["uid"]
    result = derive_configuration(site, database, documents, uid, args.restore_storage_class, args.exclude_component)
    with open(args.output, "x", opener=lambda path, flags: os.open(path, flags, 0o600)) as stream:
        json.dump(result, stream, indent=2)
        stream.write("\n")
    print(json.dumps({"configuration": str(args.output), "namespace": result["namespace"],
                      "secretCount": len(result["secrets"]), "configMapNames": result["configMaps"],
                      "excludedComponents": result["excludedComponents"],
                      "status": "Public allowlist written from the reviewed render and live database identity. No cluster resources changed."}, indent=2))


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=("configure", "prepare", "init", "plan", "backup", "resume", "check", "restore-check", "cleanup-restore"))
    parser.add_argument("--config", required=True, type=Path)
    parser.add_argument("--application-config", type=Path, help="Public allowlist; defaults to applicationBackup.application")
    parser.add_argument("--mode", choices=("hot", "cold"), default="hot", help="hot keeps writers running; cold pauses them for full consistency")
    parser.add_argument("--identity", type=Path)
    parser.add_argument("--known-hosts", type=Path)
    parser.add_argument("--operation")
    parser.add_argument("--manifest", type=Path, help="Exact private Helm render used for deployment")
    parser.add_argument("--kubeconfig", type=Path)
    parser.add_argument("--context")
    parser.add_argument("--namespace")
    parser.add_argument("--database", help="CloudNativePG Cluster name")
    parser.add_argument("--output", type=Path)
    parser.add_argument("--restore-storage-class", default="longhorn-r1")
    parser.add_argument("--exclude-component", choices=sorted(runtime.EXCLUDABLE), action="append", default=[])
    parser.add_argument("--apply", action="store_true", help="Execute only the selected server operation; plan remains read-only")
    args = parser.parse_args(argv)
    site = nixos.validate(nixos.read_config(args.config))
    if args.command == "configure":
        configure(args, site)
        return
    source = next(n for n in site["nodes"] if n["name"] == site["cluster"]["bootstrapNode"])
    settings = site.get("applicationBackup", {})
    if args.command != "prepare" and not settings.get("enabled"):
        raise ValueError("Configure and deploy the separate applicationBackup source and target first")
    application = None
    if args.command not in {"prepare", "init", "check"}:
        if args.application_config is None and "application" not in settings:
            raise ValueError("Provide the public --application-config allowlist or applicationBackup.application")
        application = runtime.validate(nixos.read_config(args.application_config) if args.application_config else settings["application"])
        if application["server"] != site["cluster"]["apiServer"]:
            raise ValueError("Application API endpoint must match the site inventory")
    print(json.dumps({"operation": args.command, "sourceNode": source["name"], "sourceIP": source["ipv4"],
                      "namespace": application["namespace"] if application else None,
                      "repository": settings.get("repository", {"type": "sftp", "targetNode": settings.get("targetNode")}),
                      "mode": args.mode if args.command in {"plan", "backup"} else None,
                      "schedule": {"dailyHotBackupAtUTC": settings.get("dailyAt", "01:30") if "application" in settings else None,
                                   "keepDaily": settings.get("keepDaily", 7), "keepWeekly": settings.get("keepWeekly", 4),
                                   "keepMonthly": settings.get("keepMonthly", 6), "weeklyCheckDataPercent": settings.get("checkDataPercent", 5)},
                      "scope": "Explicit application resources, PostgreSQL/RustFS/Redis backup; no control-plane repository reuse"}, indent=2), flush=True)
    if not args.apply:
        print("No server changed. Add --apply for this operation. Plan with --apply performs only live read checks.")
        return
    if not args.identity or not args.identity.is_file() or not args.known_hosts or not args.known_hosts.is_file():
        raise ValueError("Provide the SSH identity and verified known_hosts file")
    ssh = ["ssh", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes", "-o", "IdentitiesOnly=yes",
           "-o", "GlobalKnownHostsFile=/dev/null", "-o", "UserKnownHostsFile=" + str(args.known_hosts.resolve()),
           "-o", "ConnectTimeout=10", "-i", str(args.identity.resolve()), f"{site['admin']['user']}@{source['ipv4']}"]
    if args.command == "prepare":
        script = control.PREPARE.replace("control-plane-backup", "application-backup")
        subprocess.run(ssh + ["sudo -n bash -s"], input=script, text=True, check=True)
        print(control.credential_hint(settings, "/var/lib/flow-like/application-backup/private")
              or "Set applicationBackup.sshClientPublicKey to the printed dedicated public key. Credentials stayed on the server.")
    else:
        command = ["sudo", "-n", "flow-like-application-backup", args.command]
        if args.operation:
            command += ["--operation", args.operation]
        if args.command in {"plan", "backup"}:
            command += ["--mode", args.mode]
        subprocess.run(ssh + [shlex.join(command)], input=json.dumps(application) if application else None, text=True, check=True)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        raise SystemExit(str(error)) from None
