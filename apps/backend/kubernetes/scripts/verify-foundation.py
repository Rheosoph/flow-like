#!/usr/bin/env python3
"""Exercise runsc and Longhorn persistence, preserving evidence until explicit cleanup."""

import argparse
import importlib.util
import json
import os
from pathlib import Path
import secrets
import stat
import tempfile
import time
from urllib.parse import quote

SPEC = importlib.util.spec_from_file_location("foundation_bootstrap", Path(__file__).with_name("bootstrap-platform.py"))
bootstrap = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(bootstrap)
LABEL = "flow-like.io/foundation-proof"
NAME = "foundation-check"
IMAGE = "docker.io/library/busybox:1.37.0"


def arguments(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--kubeconfig", required=True, type=Path)
    parser.add_argument("--context", required=True)
    parser.add_argument("--server", required=True)
    parser.add_argument("--state", required=True, type=Path, help="Private proof state outside the Nix flake")
    parser.add_argument("--storage-class", default="longhorn-r1")
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("prepare")
    verify = commands.add_parser("verify")
    verify.add_argument("--after-reboot", action="store_true")
    commands.add_parser("cleanup")
    args = parser.parse_args(argv)
    target = bootstrap.arguments(["--kubeconfig", str(args.kubeconfig), "--context", args.context, "--server", args.server])
    args.kubeconfig, args.server = target.kubeconfig, target.server
    args.state = args.state.expanduser().absolute()
    flake = Path(__file__).resolve().parents[1] / "nix"
    if args.state.resolve().is_relative_to(flake):
        raise ValueError("Keep proof state outside the Nix flake")
    return args


def save(path, state, exclusive=False):
    if exclusive:
        fd = os.open(path, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600)
        with os.fdopen(fd, "w") as stream:
            json.dump(state, stream, indent=2)
            stream.flush()
            os.fsync(stream.fileno())
        return
    if path.is_symlink() or not path.is_file():
        raise ValueError("Proof state must remain a regular file")
    with tempfile.NamedTemporaryFile(mode="w", dir=path.parent, prefix=".foundation-proof-", delete=False) as stream:
        temporary = Path(stream.name)
        try:
            os.chmod(temporary, 0o600)
            json.dump(state, stream, indent=2)
            stream.flush()
            os.fsync(stream.fileno())
            os.replace(temporary, path)
        finally:
            temporary.unlink(missing_ok=True)


def load(args):
    if args.state.is_symlink() or not args.state.is_file():
        raise ValueError("Proof state must be an existing regular file")
    if stat.S_IMODE(args.state.stat().st_mode) != 0o600:
        raise ValueError("Proof state must have mode 0600")
    state = json.loads(args.state.read_text())
    if state.get("schema") != 1 or state.get("server") != args.server or state.get("context") != args.context:
        raise ValueError("Proof state does not match the selected server and context")
    if state.get("storageClass") != args.storage_class:
        raise ValueError("--storage-class must match the recorded proof")
    if not state.get("owner") or state.get("namespace") != "flow-like-proof-" + state["owner"]:
        raise ValueError("Invalid proof ownership record")
    if state.get("phase") in ("prepared", "verified-after-reboot") and any(not state.get(key) for key in (
            "namespaceUID", "deploymentUID", "pvcUID", "pvName", "pvUID", "volumeName", "volumeUID",
            "marker", "podUID", "nodeName", "nodeUID", "bootID")):
        raise ValueError("Completed proof state is missing immutable resource identities")
    return state


def check_target(client, args):
    bootstrap.validate_context(json.loads(client.kubectl("config", "view", "--minify", "-o", "json")), args)


def owned(obj, state, recorded=None):
    meta = obj.get("metadata", {})
    if meta.get("labels", {}).get(LABEL) != state["owner"]:
        raise ValueError("Resource ownership differs from the proof; refusing to continue")
    uid = meta.get("uid")
    if not uid or (recorded and uid != recorded):
        raise ValueError("Resource UID differs from the proof; refusing to continue")
    return uid


def identify(client, args, state, allow_missing=False):
    """Record resources after partial creation, or reject replacement identities."""
    namespace = client.get("namespace", state["namespace"], optional=True)
    if namespace is None:
        if not allow_missing:
            raise ValueError("The proof namespace is missing")
    else:
        state["namespaceUID"] = owned(namespace, state, state.get("namespaceUID"))
    for kind, field in (("deployment", "deploymentUID"), ("pvc", "pvcUID")):
        obj = client.get(kind, NAME, "-n", state["namespace"], optional=True) if namespace else None
        if obj is None:
            if not allow_missing:
                raise ValueError(f"The proof {kind} is missing")
            continue
        state[field] = owned(obj, state, state.get(field))
        if kind == "pvc":
            if obj["spec"].get("storageClassName") != state["storageClass"]:
                raise ValueError("The proof PVC storage class changed")
            bound = obj.get("spec", {}).get("volumeName")
            if bound:
                if state.get("pvName") and state["pvName"] != bound:
                    raise ValueError("The proof PVC was rebound to another PV")
                state["pvName"] = bound
    if state.get("pvName"):
        pv = client.get("pv", state["pvName"], optional=True)
        if pv is None and not allow_missing:
            raise ValueError("The proof PV is missing")
        if pv:
            claim = pv.get("spec", {}).get("claimRef", {})
            csi = pv.get("spec", {}).get("csi", {})
            if (claim.get("uid") != state.get("pvcUID") or claim.get("namespace") != state["namespace"]
                    or claim.get("name") != NAME or csi.get("driver") != "driver.longhorn.io"
                    or pv["spec"].get("persistentVolumeReclaimPolicy") != "Retain"):
                raise ValueError("The retained PV no longer belongs to this Longhorn proof")
            if state.get("pvUID") and state["pvUID"] != pv["metadata"]["uid"]:
                raise ValueError("The proof PV UID changed")
            if state.get("volumeName") and state["volumeName"] != csi.get("volumeHandle"):
                raise ValueError("The proof volume handle changed")
            state["pvUID"] = pv["metadata"]["uid"]
            state["volumeName"] = csi["volumeHandle"]
    if state.get("volumeName"):
        volume = client.get("volumes.longhorn.io", state["volumeName"], "-n", "longhorn-system", optional=True)
        if volume is None and not allow_missing:
            raise ValueError("The proof Longhorn volume is missing")
        if volume:
            if state.get("volumeUID") and state["volumeUID"] != volume["metadata"]["uid"]:
                raise ValueError("The proof Longhorn volume UID changed")
            if not state.get("pvUID"):
                raise ValueError("Cannot establish Longhorn ownership without its PV identity")
            state["volumeUID"] = volume["metadata"]["uid"]
    save(args.state, state)


def manifests(state):
    def meta(name, namespaced=True):
        result = {"name": name, "labels": {LABEL: state["owner"]}}
        if namespaced:
            result["namespace"] = state["namespace"]
        return result
    return [
        {"apiVersion": "v1", "kind": "Namespace", "metadata": meta(state["namespace"], False)},
        {"apiVersion": "v1", "kind": "PersistentVolumeClaim", "metadata": meta(NAME),
         "spec": {"storageClassName": state["storageClass"], "accessModes": ["ReadWriteOnce"], "resources": {"requests": {"storage": "1Gi"}}}},
        {"apiVersion": "apps/v1", "kind": "Deployment", "metadata": meta(NAME), "spec": {
            "replicas": 1, "strategy": {"type": "Recreate"}, "selector": {"matchLabels": {LABEL: state["owner"]}},
            "template": {"metadata": {"labels": {LABEL: state["owner"]}}, "spec": {
                "runtimeClassName": "runsc", "automountServiceAccountToken": False,
                "securityContext": {"runAsUser": 1000, "runAsGroup": 1000, "fsGroup": 1000},
                "containers": [{"name": "check", "image": IMAGE, "command": ["sh", "-c", "while true; do sleep 3600; done"],
                                "resources": {"requests": {"cpu": "100m", "memory": "128Mi"}, "limits": {"cpu": "1", "memory": "256Mi"}},
                                "securityContext": {"allowPrivilegeEscalation": False, "readOnlyRootFilesystem": True, "capabilities": {"drop": ["ALL"]}, "seccompProfile": {"type": "RuntimeDefault"}},
                                "volumeMounts": [{"name": "data", "mountPath": "/data"}]}],
                "volumes": [{"name": "data", "persistentVolumeClaim": {"claimName": NAME}}],
            }}}},
    ]


def ready_pod(client, state):
    client.kubectl("rollout", "status", f"deployment/{NAME}", "-n", state["namespace"], "--timeout=300s")
    deployment = client.get("deployment", NAME, "-n", state["namespace"])
    owned(deployment, state, state.get("deploymentUID"))
    replicasets = client.get("replicasets", "-n", state["namespace"], "-l", f"{LABEL}={state['owner']}")["items"]
    allowed = {rs["metadata"]["uid"] for rs in replicasets if any(owner.get("uid") == state["deploymentUID"] and owner.get("controller") for owner in rs["metadata"].get("ownerReferences", []))}
    deadline = time.monotonic() + 300
    while True:
        pods = client.get("pods", "-n", state["namespace"], "-l", f"{LABEL}={state['owner']}")["items"]
        ready = [p for p in pods if not p["metadata"].get("deletionTimestamp") and any(c.get("type") == "Ready" and c.get("status") == "True" for c in p.get("status", {}).get("conditions", []))]
        if len(ready) == 1:
            break
        if len(ready) > 1 or time.monotonic() >= deadline:
            raise ValueError("Expected exactly one Ready proof pod")
        time.sleep(2)
    pod = ready[0]
    owned(pod, state)
    if pod["spec"].get("runtimeClassName") != "runsc" or not any(owner.get("uid") in allowed and owner.get("controller") for owner in pod["metadata"].get("ownerReferences", [])):
        raise ValueError("The Ready pod is not the runsc pod owned by the proof Deployment")
    if not any(volume.get("name") == "data" and volume.get("persistentVolumeClaim", {}).get("claimName") == NAME for volume in pod["spec"].get("volumes", [])):
        raise ValueError("The runsc pod is not using the original proof PVC")
    return pod


def execute(client, state, pod, *command):
    return client.kubectl("exec", pod["metadata"]["name"], "-n", state["namespace"], "-c", "check", "--", *command)


def healthy_volume(client, state):
    client.kubectl("wait", "--for=jsonpath={.status.robustness}=healthy", "volumes.longhorn.io/" + state["volumeName"],
                   "-n", "longhorn-system", "--timeout=300s")
    volume = client.get("volumes.longhorn.io", state["volumeName"], "-n", "longhorn-system")
    if volume["metadata"]["uid"] != state["volumeUID"] or volume.get("status", {}).get("robustness") != "healthy":
        raise ValueError("The original Longhorn volume is not healthy")


def delete_uid(client, resource, name, uid, namespace=None):
    if not uid:
        raise ValueError("Refusing deletion without a recorded UID")
    group = "/apis/apps/v1" if resource == "deployments" else "/apis/longhorn.io/v1beta2" if resource == "volumes" else "/api/v1"
    path = group + ("/namespaces/" + quote(namespace, safe="") if namespace else "") + "/" + resource + "/" + quote(name, safe="")
    options = {"apiVersion": "v1", "kind": "DeleteOptions", "preconditions": {"uid": uid}, "propagationPolicy": "Foreground"}
    client.kubectl("delete", "--raw", path, "-f", "-", input_value=json.dumps(options))


def prepare(client, args):
    if args.state.exists() or args.state.is_symlink():
        raise ValueError("Proof state already exists; verify or clean it up before preparing another proof")
    check_target(client, args)
    runtime = client.get("runtimeclass", "runsc")
    if runtime.get("handler") != "runsc":
        raise ValueError("RuntimeClass runsc must use handler runsc")
    storage = client.get("storageclass", args.storage_class)
    if storage.get("provisioner") != "driver.longhorn.io" or storage.get("reclaimPolicy") != "Retain":
        raise ValueError("The proof requires an explicit Retain Longhorn storage class")
    nonce = secrets.token_hex(8)
    state = {"schema": 1, "phase": "preparing", "owner": nonce, "namespace": "flow-like-proof-" + nonce,
             "server": args.server, "context": args.context, "storageClass": args.storage_class, "marker": secrets.token_hex(32)}
    save(args.state, state, exclusive=True)
    for manifest in manifests(state):
        result = json.loads(client.kubectl("create", "-f", "-", "-o", "json", input_value=json.dumps(manifest)))
        key = {"Namespace": "namespaceUID", "PersistentVolumeClaim": "pvcUID", "Deployment": "deploymentUID"}[manifest["kind"]]
        state[key] = owned(result, state)
        save(args.state, state)
    pod = ready_pod(client, state)
    identify(client, args, state)
    execute(client, state, pod, "sh", "-c", 'printf "%s" "$1" > /data/marker && sync', "--", state["marker"])
    state["firstPodUID"] = pod["metadata"]["uid"]
    save(args.state, state)
    delete_uid(client, "pods", pod["metadata"]["name"], pod["metadata"]["uid"], state["namespace"])
    client.kubectl("wait", "--for=delete", "pod/" + pod["metadata"]["name"], "-n", state["namespace"], "--timeout=120s")
    pod = ready_pod(client, state)
    if pod["metadata"]["uid"] == state["firstPodUID"] or execute(client, state, pod, "cat", "/data/marker") != state["marker"]:
        raise ValueError("Marker did not survive replacement with a new runsc pod")
    healthy_volume(client, state)
    node = client.get("node", pod["spec"]["nodeName"])
    state.update({"phase": "prepared", "podUID": pod["metadata"]["uid"], "nodeName": node["metadata"]["name"],
                  "nodeUID": node["metadata"]["uid"], "bootID": node["status"]["nodeInfo"]["bootID"]})
    if not state["bootID"]:
        raise ValueError("The proof node has no boot ID")
    save(args.state, state)
    print(f"Proof prepared in {state['namespace']}: runsc pod replacement preserved the marker. State: {args.state}")
    print(f"For a reboot proof, cordon {state['nodeName']}, reboot it, wait for Ready, uncordon it, then run verify --after-reboot.")


def verify(client, args, state):
    if state.get("phase") not in ("prepared", "verified-after-reboot"):
        raise ValueError("Prepare did not complete; inspect the retained evidence or run cleanup")
    if client.get("runtimeclass", "runsc").get("handler") != "runsc":
        raise ValueError("RuntimeClass runsc no longer uses handler runsc")
    identify(client, args, state)
    if args.after_reboot:
        node = client.get("node", state["nodeName"])
        if node["metadata"]["uid"] != state["nodeUID"]:
            raise ValueError("The original node was replaced; this is not a reboot proof")
        boot = node["status"]["nodeInfo"].get("bootID")
        if not boot or boot == state["bootID"]:
            raise ValueError("The original node boot ID has not changed")
    pod = ready_pod(client, state)
    if execute(client, state, pod, "cat", "/data/marker") != state["marker"]:
        raise ValueError("The recorded marker was not recovered from the original PVC")
    healthy_volume(client, state)
    if args.after_reboot:
        state["phase"] = "verified-after-reboot"
        state["verifiedBootID"] = boot
    state["verifiedPodUID"] = pod["metadata"]["uid"]
    save(args.state, state)
    print("Reboot and persistent marker verified." if args.after_reboot else "Runsc workload and original persistent marker verified.")


def cleanup(client, args, state):
    identify(client, args, state, allow_missing=True)
    state["phase"] = "cleaning"
    save(args.state, state)
    for resource, kind, name, uid, namespace in [
        ("deployments", "deployment", NAME, state.get("deploymentUID"), state["namespace"]),
        ("persistentvolumeclaims", "pvc", NAME, state.get("pvcUID"), state["namespace"]),
        ("volumes", "volumes.longhorn.io", state.get("volumeName"), state.get("volumeUID"), "longhorn-system"),
        ("persistentvolumes", "pv", state.get("pvName"), state.get("pvUID"), None),
        ("namespaces", "namespace", state["namespace"], state.get("namespaceUID"), None),
    ]:
        if not name or not uid:
            continue
        flags = ["-n", namespace] if namespace else []
        obj = client.get(kind, name, *flags, optional=True)
        if obj is None:
            continue
        if obj["metadata"]["uid"] != uid:
            raise ValueError("Cleanup found a replacement resource; refusing deletion")
        if kind == "volumes.longhorn.io" and obj.get("status", {}).get("state") != "detached":
            client.kubectl("wait", "--for=jsonpath={.status.state}=detached", f"{kind}/{name}", *flags, "--timeout=300s")
        delete_uid(client, resource, name, uid, namespace)
        client.kubectl("wait", "--for=delete", f"{kind}/{name}", *flags, "--timeout=300s")
    state["phase"] = "cleaned"
    save(args.state, state)
    print("Proof resources and retained Longhorn volume removed. The state file remains as a record.")


def main(argv=None):
    args = arguments(argv)
    client = bootstrap.Client(args)
    if args.command == "prepare":
        prepare(client, args)
    else:
        state = load(args)
        check_target(client, args)
        if args.command == "verify":
            verify(client, args, state)
        else:
            cleanup(client, args, state)


if __name__ == "__main__":
    try:
        main()
    except (ValueError, KeyError, OSError) as error:
        raise SystemExit(str(error) + ". Resources and proof state are preserved on failure.") from None
