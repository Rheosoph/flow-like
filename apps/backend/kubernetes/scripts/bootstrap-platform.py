#!/usr/bin/env python3
"""Plan or install the networking and storage foundation on prepared NixOS nodes."""

import argparse
import hashlib
import ipaddress
import json
from pathlib import Path
import re
import subprocess
import tempfile
import time
import urllib.request
from urllib.parse import urlsplit


# Checksums come from the upstream Helm indexes. Changing a pin requires a new
# compatibility review; this helper does not upgrade existing chart versions.
CHARTS = {
    "cilium": {
        "release": "cilium", "namespace": "kube-system", "version": "1.20.5",
        "url": "https://helm.cilium.io/cilium-1.20.5.tgz",
        "sha256": "0c7592eb75179ecf46dd3ec22145916f0164c4401214ea15afb5b230b1d11a21",
    },
    "kyverno": {
        "release": "flow-like-kyverno", "namespace": "kyverno", "version": "3.10.0",
        "url": "https://kyverno.github.io/kyverno/kyverno-3.10.0.tgz",
        "sha256": "55961392dc0821eb367323f0e9585c061dd4407ef7ada921bd56ea1642c2a301",
    },
    "longhorn": {
        "release": "longhorn", "namespace": "longhorn-system", "version": "1.13.0",
        "url": "https://github.com/longhorn/charts/releases/download/longhorn-1.13.0/longhorn-1.13.0.tgz",
        "sha256": "e57f010d2a8bcf0da5b8b03ffecf49c5bc35ddc2663588ce8f22b7567b6133ed",
    },
}
NIXOS_PATH = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/run/wrappers/bin:/nix/var/nix/profiles/default/bin:/run/current-system/sw/bin"
OWNER = "flow-like-nixos-bootstrap"
MARKER = "flow-like-nixos-platform"
POLICY = "longhorn-nixos-path"
FOREIGN_CNI = re.compile(r"flannel|calico|canal|weave|antrea|kube-router|kube-ovn|ovn-kubernetes|multus", re.I)


def arguments(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--kubeconfig", required=True, type=Path)
    parser.add_argument("--context", required=True)
    parser.add_argument("--server", required=True, help="Expected HTTPS Kubernetes API URL")
    parser.add_argument("--pod-cidr", default="172.20.0.0/16")
    parser.add_argument("--replicas", type=int, choices=(1, 3), default=1)
    parser.add_argument("--apply", action="store_true", help="Install after preflight checks; otherwise print an offline plan")
    args = parser.parse_args(argv)
    server = urlsplit(args.server)
    if (server.scheme != "https" or not server.hostname or server.username or server.password
            or server.query or server.fragment or server.path not in ("", "/")):
        raise ValueError("--server must be an HTTPS API URL without credentials, path, query or fragment")
    try:
        port = server.port or 443
    except ValueError:
        raise ValueError("--server has an invalid port") from None
    if not 1 <= port <= 65535:
        raise ValueError("--server has an invalid port")
    if not args.context.strip() or args.context.startswith("-"):
        raise ValueError("--context must name the intended kubeconfig context")
    network = ipaddress.ip_network(args.pod_cidr, strict=True)
    if network.version != 4 or network.prefixlen > 24:
        raise ValueError("--pod-cidr must be an IPv4 network containing at least one /24 node range")
    if re.fullmatch(r"[0-9.]+", server.hostname) and ipaddress.ip_address(server.hostname) in network:
        raise ValueError("The API address overlaps --pod-cidr")
    args.server = args.server.rstrip("/")
    args.pod_cidr = str(network)
    args.kubeconfig = args.kubeconfig.expanduser().resolve()
    return args


def values(args):
    server = urlsplit(args.server)
    redundant = args.replicas == 3
    return {
        "cilium": {
            "k8sServiceHost": server.hostname, "k8sServicePort": server.port or 443,
            "kubeProxyReplacement": False, "routingMode": "tunnel", "tunnelProtocol": "vxlan",
            "ipam": {"mode": "kubernetes"}, "ipv6": {"enabled": False},
            # With Flannel disabled, K3s omits its CNI directory overrides.
            # Containerd therefore reads the standard external-CNI paths.
            "cni": {"binPath": "/opt/cni/bin", "confPath": "/etc/cni/net.d"},
            "bpf": {"autoMount": {"enabled": False}},
            "cgroup": {"autoMount": {"enabled": False}, "hostRoot": "/sys/fs/cgroup"},
            "extraConfig": {"allow-localhost": "policy"},
            "policyEnforcementMode": "default", "rollOutCiliumPods": True,
            "updateStrategy": {"rollingUpdate": {"maxUnavailable": 1}},
            "envoy": {"updateStrategy": {"rollingUpdate": {"maxUnavailable": 1}}},
            "operator": {"replicas": 2 if redundant else 1, "rollOutPods": True},
            "hubble": {"relay": {"enabled": True}, "ui": {"enabled": True}},
        },
        "kyverno": {
            "admissionController": {
                "replicas": 3 if redundant else 1,
                "container": {"resources": {"requests": {"cpu": "100m", "memory": "128Mi"}, "limits": {"memory": "384Mi"}}},
            },
            "backgroundController": {"enabled": False},
            "cleanupController": {"enabled": False},
            "reportsController": {"enabled": False},
            "reportsServer": {"enabled": False},
            "features": {
                "admissionReports": {"enabled": False}, "aggregateReports": {"enabled": False},
                "policyReports": {"enabled": False}, "backgroundScan": {"enabled": False},
                "validatingAdmissionPolicyReports": {"enabled": False},
                "generateValidatingAdmissionPolicy": {"enabled": False},
                "generateMutatingAdmissionPolicy": {"enabled": False},
            },
            "config": {"webhooks": {"namespaceSelector": {"matchLabels": {"kubernetes.io/metadata.name": "longhorn-system"}}}},
        },
        "longhorn": {
            "persistence": {"createStorageClass": False, "defaultClass": False},
            "defaultSettings": {
                "defaultDataPath": "/var/lib/longhorn", "defaultReplicaCount": args.replicas,
                "createDefaultDiskLabeledNodes": True,
                "replicaSoftAntiAffinity": False, "allowVolumeCreationWithDegradedAvailability": False,
                "storageOverProvisioningPercentage": 100, "storageMinimalAvailablePercentage": 25,
                "upgradeChecker": False, "v1DataEngine": True, "v2DataEngine": False,
            },
            "csi": {"kubeletRootDir": "/var/lib/kubelet", **{
                key: 3 if redundant else 1 for key in (
                    "attacherReplicaCount", "provisionerReplicaCount", "resizerReplicaCount", "snapshotterReplicaCount"
                )
            }},
            "longhornGlobalManager": {"replicas": 3 if redundant else 1},
            "longhornUI": {"replicas": 1},
            "ingress": {"enabled": False},
        },
    }


def metadata(name, namespace=None):
    result = {"name": name, "labels": {"app.kubernetes.io/managed-by": OWNER}}
    if namespace:
        result["namespace"] = namespace
    return result


def path_policy():
    # Pod admission covers manager-created CSI, engine and share-manager pods,
    # including replacements after upgrades. A Helm post-renderer cannot do this.
    mutations = []
    for field in ("containers", "initContainers"):
        expression = (
            f"has(object.spec.{field}) ? object.spec.{field}.map(c, JSONPatch{{"
            f"op: 'add', path: '/spec/{field}/' + string(object.spec.{field}.indexOf(c)) + '/env', "
            "value: (has(c.env) ? c.env.filter(e, e.name != 'PATH') : []) + "
            f"[{{'name': 'PATH', 'value': {json.dumps(NIXOS_PATH)}}}]"
            "}) : []"
        )
        mutations.append({"patchType": "JSONPatch", "jsonPatch": {"expression": expression}})
    return {
        "apiVersion": "policies.kyverno.io/v1", "kind": "NamespacedMutatingPolicy",
        "metadata": metadata(POLICY, "longhorn-system"),
        "spec": {
            "failurePolicy": "Fail", "reinvocationPolicy": "IfNeeded",
            "evaluation": {"admission": {"enabled": True}, "mutateExisting": {"enabled": False}},
            "matchConditions": [{"name": "longhorn-namespace", "expression": "object.metadata.namespace == 'longhorn-system'"}],
            "matchConstraints": {"resourceRules": [{"apiGroups": [""], "apiVersions": ["v1"], "operations": ["CREATE"], "resources": ["pods"]}]},
            "mutations": mutations,
        },
    }


def storage_class(args):
    return {
        "apiVersion": "storage.k8s.io/v1", "kind": "StorageClass",
        "metadata": metadata(f"longhorn-r{args.replicas}"),
        "provisioner": "driver.longhorn.io", "allowVolumeExpansion": True,
        "reclaimPolicy": "Retain", "volumeBindingMode": "Immediate",
        "parameters": {"numberOfReplicas": str(args.replicas), "fsType": "ext4", "dataLocality": "disabled", "dataEngine": "v1"},
    }


def marker(args):
    return {"apiVersion": "v1", "kind": "ConfigMap", "metadata": metadata(MARKER, "kube-system"),
            "data": {"schema": "1", "podCIDR": args.pod_cidr, "server": args.server}}


def plan(args):
    return {
        "mode": "apply" if args.apply else "plan", "kubeconfig": str(args.kubeconfig),
        "context": args.context, "server": args.server, "podCIDR": args.pod_cidr,
        "storageClass": f"longhorn-r{args.replicas}",
        "steps": ["verify context, TLS, NixOS nodes, runtime and CNI ownership",
                  "download and verify pinned chart checksums; render all charts",
                  "install Cilium; verify node readiness and allow-localhost=policy",
                  "install Kyverno admission controller; verify Longhorn PATH mutation with a server dry run",
                  "install Longhorn; verify CSI, manager readiness and container PATH",
                  "create explicit Retain storage class"],
        "charts": {name: {**chart, "values": values(args)[name]} for name, chart in CHARTS.items()},
        "manifests": [path_policy(), storage_class(args)],
        "limits": ["Prepared NixOS K3s nodes only; no CNI migration or chart version upgrades.",
                   "Replica changes affect new volumes; existing volumes require a separate replication change.",
                   "RuntimeClass validation does not replace a real runsc workload, PVC write/read and reboot test.",
                   "This stage does not install Flow-Like or configure backups."],
    }


class Client:
    def __init__(self, args):
        self.args = args

    def run(self, command, input_value=None):
        try:
            result = subprocess.run(command, input=input_value, text=True, capture_output=True, check=False)
        except OSError:
            raise ValueError(f"Cannot start {command[0]}; install it on the controller") from None
        if result.returncode:
            # Kubeconfig plugins and Helm hooks can print credentials in errors.
            raise ValueError(f"{command[0]} failed (exit {result.returncode}); output withheld to protect credentials")
        return result.stdout

    def kubectl(self, *command, input_value=None):
        return self.run(["kubectl", "--kubeconfig", str(self.args.kubeconfig), "--context", self.args.context,
                         "--request-timeout=30s", *command], input_value)

    def get(self, *command, optional=False):
        flags = ["--ignore-not-found"] if optional else []
        output = self.kubectl("get", *command, *flags, "-o", "json")
        return json.loads(output) if output.strip() else None

    def helm(self, *command):
        return self.run(["helm", *command, "--kubeconfig", str(self.args.kubeconfig), "--kube-context", self.args.context])

    def apply(self, manifest):
        self.kubectl("apply", "-f", "-", input_value=json.dumps(manifest))


def validate_context(config, args):
    if config.get("current-context") != args.context or len(config.get("clusters", [])) != 1:
        raise ValueError("The selected kubeconfig context does not match --context")
    cluster = config["clusters"][0]["cluster"]
    if cluster.get("server", "").rstrip("/") != args.server:
        raise ValueError("The selected context API endpoint does not match --server")
    if cluster.get("insecure-skip-tls-verify"):
        raise ValueError("Kubeconfig must verify the API server TLS certificate")


def validate_nodes(nodes, args):
    items = nodes.get("items", [])
    if len(items) < args.replicas:
        raise ValueError(f"At least {args.replicas} prepared nodes are required for this replica count")
    storage_nodes = [node for node in items if node.get("metadata", {}).get("labels", {}).get("node.longhorn.io/create-default-disk") == "true"]
    if len(storage_nodes) < args.replicas:
        raise ValueError(f"At least {args.replicas} nodes need the NixOS storage role and its dedicated data disk")
    pod_network = ipaddress.ip_network(args.pod_cidr)
    cidrs = []
    for node in items:
        info = node.get("status", {}).get("nodeInfo", {})
        if "nixos" not in info.get("osImage", "").lower() or not re.fullmatch(r"v1\.(34|35|36)\.\d+\+k3s\d+", info.get("kubeletVersion", "")):
            raise ValueError("All nodes must run prepared NixOS with K3s Kubernetes 1.34 through 1.36")
        if any("flannel" in key.lower() for key in node.get("metadata", {}).get("annotations", {})):
            raise ValueError("Flannel node annotations found; this helper does not migrate an existing CNI")
        try:
            network = ipaddress.ip_network(node["spec"]["podCIDR"], strict=True)
        except (KeyError, ValueError):
            raise ValueError("Every node must have a Kubernetes-assigned podCIDR") from None
        if network.version != 4 or not network.subnet_of(pod_network) or any(network.overlaps(other) for other in cidrs):
            raise ValueError("Node podCIDRs must be distinct subnets of --pod-cidr")
        cidrs.append(network)


def validate_existing(existing_marker, daemonsets, releases, args):
    owned = existing_marker is not None
    if owned and (existing_marker.get("data") != marker(args)["data"] or
                  existing_marker.get("metadata", {}).get("labels", {}).get("app.kubernetes.io/managed-by") != OWNER):
        raise ValueError("The bootstrap marker belongs to a different configuration; review the existing cluster")
    for ds in daemonsets.get("items", []):
        name = ds.get("metadata", {}).get("name", "")
        images = " ".join(c.get("image", "") for c in ds.get("spec", {}).get("template", {}).get("spec", {}).get("containers", []))
        if FOREIGN_CNI.search(name + " " + images):
            raise ValueError("Another CNI is present; automatic CNI replacement is refused")
        if not owned and name != "kube-proxy":
            raise ValueError("An existing DaemonSet was found on an unowned cluster; bootstrap requires prepared fresh nodes")
    for release in releases:
        for name, chart in CHARTS.items():
            if release.get("name") == chart["release"] or release.get("chart", "").startswith(name + "-"):
                if not owned:
                    raise ValueError("An existing platform Helm release is not owned by this bootstrap")
                if (release.get("name"), release.get("namespace"), release.get("chart")) != (
                        chart["release"], chart["namespace"], f"{name}-{chart['version']}"):
                    raise ValueError("Existing platform release differs from the pinned version or location; use a reviewed upgrade procedure")


def list_releases(client):
    version = client.helm("version", "--template", "{{.Version}}").strip()
    match = re.fullmatch(r"v?(3|4)\.\d+\.\d+(?:[-+].*)?", version)
    if match is None:
        raise ValueError("Helm 3 or 4 is required; the installed version is unsupported")
    # Helm 4 lists every status by default and removed Helm 3's --all flag.
    status_flags = ["--all"] if match.group(1) == "3" else []
    releases = []
    while True:
        page = json.loads(client.helm("list", *status_flags, "--all-namespaces", "-o", "json",
                                     "--max", "256", "--offset", str(len(releases))))
        if not isinstance(page, list):
            raise ValueError("Helm release listing did not return a JSON list")
        releases.extend(page)
        if len(page) < 256:
            return releases


def preflight(client, args):
    if not args.kubeconfig.is_file():
        raise ValueError("--kubeconfig must point to an existing file for --apply")
    validate_context(json.loads(client.kubectl("config", "view", "--minify", "-o", "json")), args)
    nodes = client.get("nodes")
    validate_nodes(nodes, args)
    runtime = client.get("runtimeclass", "runsc")
    if runtime.get("handler") != "runsc":
        raise ValueError("RuntimeClass runsc must select the NixOS-configured runsc handler")
    if runtime.get("scheduling", {}).get("nodeSelector", {}).get("flow-like.io/execution") != "true":
        raise ValueError("RuntimeClass runsc must select nodes labelled flow-like.io/execution=true")
    if not any(node.get("metadata", {}).get("labels", {}).get("flow-like.io/execution") == "true" for node in nodes["items"]):
        raise ValueError("At least one node must have the NixOS execution role for runsc")
    existing = client.get("configmap", MARKER, "-n", "kube-system", optional=True)
    validate_existing(existing, client.get("daemonsets", "--all-namespaces"),
                      list_releases(client), args)
    storage = client.get("storageclass", f"longhorn-r{args.replicas}", optional=True)
    if storage is not None:
        expected = storage_class(args)
        if (storage.get("metadata", {}).get("labels", {}).get("app.kubernetes.io/managed-by") != OWNER or
                any(storage.get(key) != expected[key] for key in ("provisioner", "parameters", "reclaimPolicy", "volumeBindingMode", "allowVolumeExpansion"))):
            raise ValueError("An existing storage class differs from the intended class; refusing to adopt or rewrite it")


def fetch_chart(chart, destination):
    try:
        with urllib.request.urlopen(chart["url"], timeout=60) as response:
            data = response.read(64 * 1024 * 1024 + 1)
    except (OSError, ValueError):
        raise ValueError("Unable to download a pinned chart; check controlled outbound access") from None
    if hashlib.sha256(data).hexdigest() != chart["sha256"]:
        raise ValueError("Downloaded chart checksum does not match the reviewed pin")
    destination.write_bytes(data)


def validate_cilium(config):
    data = config.get("data", {})
    if data.get("allow-localhost") != "policy" or data.get("enable-policy", "default") not in ("default", "always"):
        raise ValueError("Cilium must enforce allow-localhost=policy and workload policy")
    if any(data.get(key, "true") != "true" for key in ("enable-k8s-networkpolicy", "enable-cilium-network-policy")):
        raise ValueError("Cilium Kubernetes and Cilium network policies must both be enabled")


def verify_path(pod):
    for field in ("containers", "initContainers"):
        for container in pod.get("spec", {}).get(field, []):
            paths = [entry.get("value") for entry in container.get("env", []) if entry.get("name") == "PATH"]
            if paths != [NIXOS_PATH]:
                raise ValueError("Longhorn admission mutation did not set the NixOS PATH on every container")


def check_admission(client):
    probe = {"apiVersion": "v1", "kind": "Pod", "metadata": metadata("flow-like-path-probe", "longhorn-system"),
             "spec": {"restartPolicy": "Never", "containers": [{"name": "probe", "image": "registry.k8s.io/pause:3.10"}],
                      "initContainers": [{"name": "init", "image": "registry.k8s.io/pause:3.10", "env": [{"name": "PATH", "value": "/old"}]}]}}
    # A successful server dry run proves that the webhook is active, including
    # replacement of an existing PATH. It creates no Pod or image pull.
    for attempt in range(15):
        admitted = json.loads(client.kubectl("create", "--dry-run=server", "-f", "-", "-o", "json", input_value=json.dumps(probe)))
        try:
            verify_path(admitted)
            return
        except ValueError:
            if attempt == 14:
                raise
            time.sleep(2)


def bootstrap(client, args):
    preflight(client, args)
    with tempfile.TemporaryDirectory(prefix="flow-like-platform-") as temp:
        directory = Path(temp)
        settings = values(args)
        for name, chart in CHARTS.items():
            fetch_chart(chart, directory / f"{name}.tgz")
            (directory / f"{name}.json").write_text(json.dumps(settings[name]))
            client.helm("template", chart["release"], str(directory / f"{name}.tgz"),
                        "--namespace", chart["namespace"], "--kube-version", "1.35.10", "--values", str(directory / f"{name}.json"))
        client.apply(marker(args))
        for name, chart in CHARTS.items():
            if name == "longhorn":
                namespace = {"apiVersion": "v1", "kind": "Namespace", "metadata": metadata("longhorn-system")}
                namespace["metadata"]["labels"]["pod-security.kubernetes.io/enforce"] = "privileged"
                client.apply(namespace)
                client.apply(path_policy())
                client.kubectl("wait", "--for=jsonpath={.status.conditionStatus.ready}=true", f"namespacedmutatingpolicy/{POLICY}", "-n", "longhorn-system", "--timeout=120s")
                check_admission(client)
            print(f"Installing {name} {chart['version']} in {chart['namespace']}...", flush=True)
            client.helm("upgrade", "--install", chart["release"], str(directory / f"{name}.tgz"),
                        "--namespace", chart["namespace"], "--create-namespace", "--values", str(directory / f"{name}.json"),
                        "--wait", "--timeout", "10m")
            if name == "cilium":
                client.kubectl("rollout", "status", "daemonset/cilium", "-n", "kube-system", "--timeout=300s")
                client.kubectl("wait", "nodes", "--all", "--for=condition=Ready", "--timeout=300s")
                client.get("crd", "ciliumnetworkpolicies.cilium.io")
                validate_cilium(client.get("configmap", "cilium-config", "-n", "kube-system"))
            if name == "kyverno":
                client.kubectl("rollout", "status", "deployment/kyverno-admission-controller", "-n", "kyverno", "--timeout=300s")
        client.kubectl("rollout", "status", "daemonset/longhorn-manager", "-n", "longhorn-system", "--timeout=300s")
        client.kubectl("wait", "--for=create", "daemonset/longhorn-csi-plugin", "-n", "longhorn-system", "--timeout=300s")
        client.kubectl("rollout", "status", "daemonset/longhorn-csi-plugin", "-n", "longhorn-system", "--timeout=300s")
        client.get("csidriver", "driver.longhorn.io")
        for pod in client.get("pods", "-n", "longhorn-system")["items"]:
            verify_path(pod)
        client.apply(storage_class(args))
    print(f"Platform installed; use storageClassName: longhorn-r{args.replicas}. Run the runsc, PVC persistence and reboot checks before deploying Flow-Like.")


def main(argv=None):
    args = arguments(argv)
    if args.apply:
        bootstrap(Client(args), args)
    else:
        print(json.dumps(plan(args), indent=2))


if __name__ == "__main__":
    try:
        main()
    except (ValueError, KeyError, json.JSONDecodeError) as error:
        raise SystemExit(str(error)) from None
