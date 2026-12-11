#!/usr/bin/env python3
"""Plan or install internal HTTPS ingress on an explicitly selected Kubernetes cluster."""

import argparse
import base64
import hashlib
import importlib.util
import ipaddress
import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tempfile
from types import SimpleNamespace

SPEC = importlib.util.spec_from_file_location("foundation", Path(__file__).with_name("bootstrap-platform.py"))
foundation = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(foundation)

OWNER = "flow-like-access"
MARKER = "flow-like-access"
DNS_KEY = "flow-like-access.server"
DNS_OWNER = "flow-like.io/access-dns-owner"
POOL = "flow-like-ingress"
ISSUER = "flow-like-lab-ca"
CA_SECRET = "flow-like-lab-ca"
NAME = re.compile(r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?")
PUBLIC_ROOTS = {
    "url": "https://curl.se/ca/cacert-2026-12-03.pem",
    "sha256": "e356a5219f234da64b8589947e3a6f1ed9fc0906358c8d354d804bf3c0ff2f12",
}
CHARTS = {
    "metallb": {
        "release": "metallb", "namespace": "metallb-system", "version": "0.16.2",
        "url": "https://github.com/metallb/metallb/releases/download/metallb-chart-0.16.2/metallb-0.16.2.tgz",
        "sha256": "96667a810bdf9b9d1e6d320af16a4e66c63ba56301bc21005e645cd7a1c298a4",
    },
    "traefik": {
        "release": "traefik", "namespace": "traefik", "version": "43.1.0",
        "url": "https://traefik.github.io/charts/traefik/traefik-43.1.0.tgz",
        "sha256": "301a57a778c4ad7130dfe6bd13a5ed6c546551b9a22df45cc90a3fb206acf53f",
    },
    "cert-manager": {
        "release": "cert-manager", "namespace": "cert-manager", "version": "v1.21.3",
        "oci": "oci://quay.io/jetstack/charts/cert-manager",
        "sha256": "9ec67938b2981d8b333af61b3fcf53e26b4f6f5deb7ccda3de4ea116bb373a17",
    },
}


def fields(value, expected, label):
    if not isinstance(value, dict) or set(value) != set(expected):
        raise ValueError(f"{label} must contain exactly: {', '.join(expected)}")


def validate(config):
    fields(config, ("schemaVersion", "context", "server", "ingress", "dns", "tls"), "Access configuration")
    if type(config["schemaVersion"]) is not int or config["schemaVersion"] != 1:
        raise ValueError("Unsupported access configuration schema")
    if not all(isinstance(config[key], str) for key in ("context", "server")):
        raise ValueError("Context and server must be explicit strings")
    # Reuse the foundation's explicit context, HTTPS and IPv4 validation.
    foundation.arguments(["--kubeconfig", "/unused", "--context", config["context"], "--server", config["server"]])
    ingress = config["ingress"]
    fields(ingress, ("address", "networkCIDR", "interfaces", "nodes", "replicas"), "ingress")
    network = ipaddress.ip_network(ingress["networkCIDR"], strict=True)
    address = ipaddress.ip_address(ingress["address"])
    if (network.version != 4 or address.version != 4 or not 8 <= network.prefixlen <= 30
            or address not in network or address in (network.network_address, network.broadcast_address)
            or not any(network.subnet_of(ipaddress.ip_network(cidr)) for cidr in ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16"))):
        raise ValueError("Ingress needs an unused IPv4 address in a private, canonical LAN subnet")
    for key, pattern in (("nodes", NAME), ("interfaces", re.compile(r"[A-Za-z0-9][A-Za-z0-9_.-]{0,14}"))):
        values = ingress[key]
        if not isinstance(values, list) or not values or any(not isinstance(v, str) or not pattern.fullmatch(v) for v in values) or len(set(values)) != len(values):
            raise ValueError(f"ingress.{key} must contain distinct explicit names")
    if type(ingress["replicas"]) is not int or not 1 <= ingress["replicas"] <= len(ingress["nodes"]):
        raise ValueError("Ingress replicas must fit the selected nodes")
    fields(config["dns"], ("mode", "names"), "dns")
    if config["dns"]["mode"] not in ("external", "coredns-hosts"):
        raise ValueError("DNS mode must be external or coredns-hosts")
    names = config["dns"]["names"]
    if (not isinstance(names, list) or not names or len(names) > 30
            or any(not isinstance(n, str) or len(n) > 253 or "." not in n or any(not NAME.fullmatch(p) for p in n.split(".")) for n in names)
            or len(set(names)) != len(names)):
        raise ValueError("DNS names must be distinct lowercase fully qualified hostnames without wildcards")
    fields(config["tls"], ("mode", "namespace", "secretName"), "tls")
    if config["tls"]["mode"] not in ("private-ca", "existing-secret"):
        raise ValueError("TLS mode must be private-ca or existing-secret")
    for key in ("namespace", "secretName"):
        if not isinstance(config["tls"][key], str) or not NAME.fullmatch(config["tls"][key]):
            raise ValueError(f"tls.{key} must be a Kubernetes name")
    if config["tls"]["namespace"] in ("kube-system", "kube-public", "metallb-system", "traefik", "cert-manager"):
        raise ValueError("TLS credentials must use the application namespace")
    if config["tls"]["secretName"] == CA_SECRET:
        raise ValueError("The leaf certificate and signing CA must use different Secrets")
    return config


def read_config(path):
    def unique(pairs):
        value = {}
        for key, item in pairs:
            if key in value:
                raise ValueError("Access configuration contains duplicate JSON keys")
            value[key] = item
        return value
    return validate(json.loads(path.read_text(), object_pairs_hook=unique))


def identifier(config):
    return hashlib.sha256(json.dumps(config, sort_keys=True).encode()).hexdigest()


def metadata(name, namespace=None):
    result = {"name": name, "labels": {"app.kubernetes.io/managed-by": OWNER}}
    if namespace:
        result["namespace"] = namespace
    return result


def marker(config, ca_fingerprint=None):
    data = {"configuration": json.dumps(config, sort_keys=True), "caSHA256": ca_fingerprint or "",
            "publicRootsSHA256": PUBLIC_ROOTS["sha256"] if ca_fingerprint else ""}
    return {"apiVersion": "v1", "kind": "ConfigMap", "metadata": metadata(MARKER, "kube-system"), "data": data}


def chart_settings(config):
    ingress = config["ingress"]
    return {
        "metallb": {"speaker": {"frr": {"enabled": False}, "image": {"tag": "v0.16.2@sha256:01666518b091a6651d68891c802db84b2219495d7e0e41c2e61c46f9976be231"}}, "frrk8s": {"enabled": False},
                    "controller": {"image": {"tag": "v0.16.2@sha256:34a6f107f29c4fc6e9d084a7f3bdb781aae7b5ee2b534195a2775ab68c09c503"},
                                   "resources": {"requests": {"cpu": "50m", "memory": "64Mi"}, "limits": {"memory": "256Mi"}}}},
        "traefik": {
            "image": {"digest": "sha256:00c9734983e74ae35a1fc18eaee9e9da13f3dde95c4e45b3b8c3b60e0dbd2d17"}, "versionOverride": "v3.8.0",
            "deployment": {"replicas": ingress["replicas"]},
            "ingressClass": {"enabled": True, "isDefaultClass": False, "name": "traefik"},
            # The CRD provider serves the admin UIs' basic-auth Middlewares (bootstrap-observability.py).
            "providers": {"kubernetesCRD": {"enabled": True, "allowCrossNamespace": False, "allowExternalNameServices": False, "allowEmptyServices": False},
                          "kubernetesIngress": {"enabled": True, "ingressClass": "traefik", "allowEmptyServices": False}},
            "api": {"dashboard": False}, "ingressRoute": {"dashboard": {"enabled": False}},
            "core": {"strictTLSOptions": True},
            "service": {"annotations": {"metallb.io/address-pool": POOL, "metallb.io/loadBalancerIPs": ingress["address"]},
                        "spec": {"type": "LoadBalancer", "externalTrafficPolicy": "Cluster"}},
            "ports": {"web": {"http": {"redirections": {"entryPoint": {"to": "websecure", "scheme": "https", "permanent": True}}}},
                      "websecure": {"transport": {"respondingTimeouts": {"readTimeout": "300s", "writeTimeout": "0s", "idleTimeout": "180s"}}}},
            "resources": {"requests": {"cpu": "100m", "memory": "128Mi"}, "limits": {"memory": "512Mi"}},
            "podDisruptionBudget": {"enabled": ingress["replicas"] > 1, "minAvailable": 1},
            "affinity": {"nodeAffinity": {"requiredDuringSchedulingIgnoredDuringExecution": {"nodeSelectorTerms": [
                {"matchExpressions": [{"key": "kubernetes.io/hostname", "operator": "In", "values": ingress["nodes"]}]}]}},
                "podAntiAffinity": {"requiredDuringSchedulingIgnoredDuringExecution": [{"topologyKey": "kubernetes.io/hostname",
                    "labelSelector": {"matchLabels": {"app.kubernetes.io/name": "traefik", "app.kubernetes.io/instance": "traefik-traefik"}}}]}},
        },
        "cert-manager": {"crds": {"enabled": True}, "prometheus": {"enabled": False},
                         "image": {"digest": "sha256:9f4f96a33c7774cef24466fcd85031997531a03a8d117f151126baa8d1290dcc"},
                         "resources": {"requests": {"cpu": "50m", "memory": "128Mi"}, "limits": {"memory": "384Mi"}},
                         "webhook": {"image": {"digest": "sha256:055ac8e9de6a0ba6763794838fe38944acc650f68ebe1b01dd8be079e580f458"},
                                     "resources": {"requests": {"cpu": "25m", "memory": "64Mi"}, "limits": {"memory": "192Mi"}}},
                         "cainjector": {"image": {"digest": "sha256:083d0e906f8eb44e255fe4ff817ae54e49f9ed82e22f1011bb4e9e4f4b8a641f"},
                                        "resources": {"requests": {"cpu": "25m", "memory": "128Mi"}, "limits": {"memory": "384Mi"}}},
                         "startupapicheck": {"image": {"digest": "sha256:1c519d4afca1413d1e4ccd78bdc756184418ab55a34569a3b3de39d32f9974e1"}}},
    }


def selected_charts(config):
    return {key: chart for key, chart in CHARTS.items() if key != "cert-manager" or config["tls"]["mode"] == "private-ca"}


def ingress_resources(config):
    ingress = config["ingress"]
    return [
        {"apiVersion": "metallb.io/v1beta1", "kind": "IPAddressPool", "metadata": metadata(POOL, "metallb-system"),
         "spec": {"addresses": [ingress["address"] + "/32"], "autoAssign": False}},
        {"apiVersion": "metallb.io/v1beta1", "kind": "L2Advertisement", "metadata": metadata(POOL, "metallb-system"),
         "spec": {"ipAddressPools": [POOL], "interfaces": ingress["interfaces"], "nodeSelectors": [
             {"matchLabels": {"kubernetes.io/hostname": name}} for name in ingress["nodes"]]}},
    ]


def certificate_resources(config):
    tls = config["tls"]
    return [
        {"apiVersion": "cert-manager.io/v1", "kind": "ClusterIssuer", "metadata": metadata(ISSUER),
         "spec": {"ca": {"secretName": CA_SECRET}}},
        {"apiVersion": "cert-manager.io/v1", "kind": "Certificate", "metadata": metadata(tls["secretName"], tls["namespace"]),
         "spec": {"secretName": tls["secretName"], "dnsNames": config["dns"]["names"],
                  "duration": "2160h", "renewBefore": "720h", "privateKey": {"algorithm": "ECDSA", "size": 256, "rotationPolicy": "Always"},
                  "issuerRef": {"name": ISSUER, "kind": "ClusterIssuer", "group": "cert-manager.io"}}},
    ]


def dns_server(config):
    names = config["dns"]["names"]
    # K3s already has a hosts plugin in its root server block. A separate exact
    # zone block avoids registering that plugin twice or replacing NodeHosts.
    return " ".join(name + ":53" for name in names) + " {\n  errors\n  cache 30\n  hosts {\n    " + config["ingress"]["address"] + " " + " ".join(names) + "\n    ttl 30\n  }\n}\n"


def validate_dns_hook(corefile, deployment, custom, config):
    if "import /etc/coredns/custom/*.server" not in corefile.get("data", {}).get("Corefile", ""):
        raise ValueError("CoreDNS lacks the K3s *.server import; configure DNS externally or install an operator-reviewed import")
    spec = deployment.get("spec", {}).get("template", {}).get("spec", {})
    volumes = {v["name"] for v in spec.get("volumes", []) if v.get("configMap", {}).get("name") == "coredns-custom"}
    if not any(m.get("name") in volumes and m.get("mountPath") == "/etc/coredns/custom" for c in spec.get("containers", []) for m in c.get("volumeMounts", [])):
        raise ValueError("CoreDNS does not mount coredns-custom at its declared import path")
    if custom is not None:
        if DNS_KEY in custom.get("data", {}) and custom.get("metadata", {}).get("annotations", {}).get(DNS_OWNER) != identifier(config):
            raise ValueError("The existing CoreDNS access key is not owned by this configuration")
        for key, value in custom.get("data", {}).items():
            if key != DNS_KEY and any(name in value for name in config["dns"]["names"]):
                raise ValueError("Another CoreDNS custom key already mentions a selected hostname")


def private_file(path):
    if path.is_symlink() or not path.is_file() or stat.S_IMODE(path.stat().st_mode) & 0o077:
        raise ValueError("CA material must be regular private files with mode 0600")
    return path.read_bytes()


def openssl(*args, input_value=None):
    result = subprocess.run(["openssl", *args], input=input_value, capture_output=True, check=False)
    if result.returncode:
        raise ValueError("OpenSSL validation failed; check the certificate, private key, expiry and hostnames")
    return result.stdout


def load_ca(directory):
    directory = directory.resolve(strict=True)
    nix_source = Path(__file__).resolve().parents[1] / "nix"
    if directory.is_relative_to(nix_source) or stat.S_IMODE(directory.stat().st_mode) & 0o077:
        raise ValueError("Keep the CA outside the Nix flake in a private directory with mode 0700")
    cert, key = private_file(directory / "ca.crt"), private_file(directory / "ca.key")
    details = openssl("x509", "-in", str(directory / "ca.crt"), "-text", "-noout")
    if b"CA:TRUE" not in details or b"Certificate Sign" not in details:
        raise ValueError("The supplied certificate is not a signing CA")
    openssl("x509", "-in", str(directory / "ca.crt"), "-checkend", str(180 * 86400), "-noout")
    openssl("verify", "-CAfile", str(directory / "ca.crt"), str(directory / "ca.crt"))
    if openssl("x509", "-in", str(directory / "ca.crt"), "-pubkey", "-noout") != openssl("pkey", "-in", str(directory / "ca.key"), "-pubout"):
        raise ValueError("The CA certificate and private key do not match")
    return cert, key, hashlib.sha256(openssl("x509", "-in", str(directory / "ca.crt"), "-outform", "DER")).hexdigest()


def init_ca(directory):
    if directory.exists() or directory.is_symlink():
        raise ValueError("CA output must be a new directory; existing trust roots are never replaced")
    if directory.resolve().is_relative_to(Path(__file__).resolve().parents[1] / "nix"):
        raise ValueError("Keep the CA outside the public Nix flake")
    directory.mkdir(mode=0o700, parents=False)
    previous = os.umask(0o077)
    try:
        openssl("req", "-x509", "-newkey", "rsa:3072", "-sha256", "-nodes", "-days", "3650",
                "-subj", "/CN=Flow-Like lab CA", "-addext", "basicConstraints=critical,CA:TRUE,pathlen:0",
                "-addext", "keyUsage=critical,keyCertSign,cRLSign", "-keyout", str(directory / "ca.key"), "-out", str(directory / "ca.crt"))
        _, _, fingerprint = load_ca(directory)
    except BaseException:
        shutil.rmtree(directory)
        raise
    finally:
        os.umask(previous)
    print(f"Created private lab CA in {directory.resolve()}. SHA256: {fingerprint}")
    print("Distribute ca.crt through the site's trusted certificate workflow. Keep ca.key private and include it in recovery.")


def validate_leaf(secret, config):
    if secret is None or secret.get("type") != "kubernetes.io/tls" or not all(secret.get("data", {}).get(key) for key in ("tls.crt", "tls.key")):
        raise ValueError("existing-secret mode requires a complete kubernetes.io/tls Secret in the application namespace")
    with tempfile.TemporaryDirectory(prefix="flow-like-tls-check-") as temporary:
        directory = Path(temporary)
        for key in ("tls.crt", "tls.key"):
            path = directory / key
            path.write_bytes(base64.b64decode(secret["data"][key], validate=True))
            path.chmod(0o600)
        openssl("x509", "-in", str(directory / "tls.crt"), "-checkend", "86400", "-noout")
        if b"CA:TRUE" in openssl("x509", "-in", str(directory / "tls.crt"), "-text", "-noout"):
            raise ValueError("The supplied TLS certificate must be a leaf, not a signing CA")
        for name in config["dns"]["names"]:
            # Some OpenSSL versions return success even when -checkhost reports
            # a mismatch. Inspect the result as well as the process exit code.
            result = openssl("x509", "-in", str(directory / "tls.crt"), "-checkhost", name, "-noout")
            if b"does NOT match certificate" in result or b"does match certificate" not in result:
                raise ValueError("The supplied TLS certificate does not cover every declared hostname")
        if openssl("x509", "-in", str(directory / "tls.crt"), "-pubkey", "-noout") != openssl("pkey", "-in", str(directory / "tls.key"), "-pubout"):
            raise ValueError("The supplied TLS certificate and private key do not match")


def owned(resource):
    if resource is not None and resource.get("metadata", {}).get("labels", {}).get("app.kubernetes.io/managed-by") != OWNER:
        raise ValueError("An existing access resource is not owned by this helper; refusing adoption")


def contains_address(entry, address):
    if "-" in entry:
        start, end = entry.split("-", 1)
        return ipaddress.ip_address(start) <= address <= ipaddress.ip_address(end)
    return address in ipaddress.ip_network(entry, strict=False)


def preflight(client, config, ca_fingerprint):
    foundation.validate_context(json.loads(client.kubectl("config", "view", "--minify", "-o", "json")), client.args)
    version = json.loads(client.kubectl("version", "-o", "json")).get("serverVersion", {}).get("gitVersion", "")
    if not re.fullmatch(r"v1\.(34|35|36)\.\d+(?:\+[A-Za-z0-9.-]+)?", version):
        raise ValueError("Pinned access controllers support this workflow on Kubernetes 1.34 through 1.36")
    current = client.get("configmap", MARKER, "-n", "kube-system", optional=True)
    if current is not None:
        owned(current)
        if current.get("data") != marker(config, ca_fingerprint)["data"]:
            raise ValueError("Existing access identity, DNS, address or CA differs; use an explicit migration instead of overwriting it")
    nodes = client.get("nodes")["items"]
    by_name = {node["metadata"]["name"]: node for node in nodes}
    network = ipaddress.ip_network(config["ingress"]["networkCIDR"])
    address = ipaddress.ip_address(config["ingress"]["address"])
    for name in config["ingress"]["nodes"]:
        node = by_name.get(name)
        if node is None or not any(c.get("type") == "Ready" and c.get("status") == "True" for c in node.get("status", {}).get("conditions", [])):
            raise ValueError("Every explicitly selected ingress node must be Ready")
        if not any(ipaddress.ip_address(a["address"]) in network for a in node["status"].get("addresses", []) if a["type"] == "InternalIP"):
            raise ValueError("Selected ingress nodes must share the declared LAN with the virtual address")
    if any(a.get("address") == str(address) for node in nodes for a in node.get("status", {}).get("addresses", [])):
        raise ValueError("The ingress address is already a node address")
    for service in client.get("services", "-A")["items"]:
        assigned = service.get("spec", {}).get("externalIPs", []) + [a.get("ip") for a in service.get("status", {}).get("loadBalancer", {}).get("ingress", [])]
        if str(address) in assigned and not (current and service["metadata"]["name"] == "traefik" and service["metadata"]["namespace"] == "traefik"):
            raise ValueError("Another Kubernetes Service already uses the ingress address")
    charts = selected_charts(config)
    for release in foundation.list_releases(client):
        for key, chart in charts.items():
            if release.get("name") == chart["release"] or release.get("chart", "").startswith(key + "-"):
                if current is None or (release.get("name"), release.get("namespace"), release.get("chart")) != (chart["release"], chart["namespace"], key + "-" + chart["version"]):
                    raise ValueError("An existing controller release is unowned or differs from the pinned version")
    ingress_class = client.get("ingressclass", "traefik", optional=True)
    if ingress_class and (current is None or ingress_class.get("spec", {}).get("controller") != "traefik.io/ingress-controller"):
        raise ValueError("The traefik IngressClass already belongs to another installation")
    namespace = client.get("namespace", "metallb-system", optional=True)
    if namespace and namespace.get("metadata", {}).get("labels", {}).get("pod-security.kubernetes.io/enforce") not in (None, "privileged"):
        raise ValueError("MetalLB namespace policy does not permit its required speaker privileges")
    if client.get("crd", "ipaddresspools.metallb.io", optional=True):
        for pool in client.get("ipaddresspools.metallb.io", "-A")["items"]:
            if pool["metadata"]["name"] == POOL and pool["metadata"]["namespace"] == "metallb-system":
                owned(pool)
            elif any(contains_address(entry, address) for entry in pool.get("spec", {}).get("addresses", [])):
                raise ValueError("Another MetalLB pool contains the ingress address")
        owned(client.get("l2advertisement", POOL, "-n", "metallb-system", optional=True))
    tls = config["tls"]
    if tls["mode"] == "existing-secret":
        validate_leaf(client.get("secret", tls["secretName"], "-n", tls["namespace"], optional=True), config)
    else:
        ca = client.get("secret", CA_SECRET, "-n", "cert-manager", optional=True)
        owned(ca)
        if ca and ca.get("metadata", {}).get("annotations", {}).get("flow-like.io/ca-sha256") != ca_fingerprint:
            raise ValueError("Existing CA differs; automatic trust-root rotation is refused")
        owned(client.get("configmap", "flow-like-trust", "-n", tls["namespace"], optional=True))
        certificate = None
        if client.get("crd", "certificates.cert-manager.io", optional=True):
            owned(client.get("clusterissuer", ISSUER, optional=True))
            certificate = client.get("certificate", tls["secretName"], "-n", tls["namespace"], optional=True)
            owned(certificate)
        leaf = client.get("secret", tls["secretName"], "-n", tls["namespace"], optional=True)
        if leaf and (not current or not certificate or leaf.get("metadata", {}).get("annotations", {}).get("cert-manager.io/certificate-name") != tls["secretName"]):
            raise ValueError("An unrelated leaf TLS Secret already exists; choose existing-secret mode or another name")
    if config["dns"]["mode"] == "coredns-hosts":
        validate_dns_hook(client.get("configmap", "coredns", "-n", "kube-system"), client.get("deployment", "coredns", "-n", "kube-system"),
                          client.get("configmap", "coredns-custom", "-n", "kube-system", optional=True), config)
    return version.removeprefix("v")


def apply(client, manifest):
    client.kubectl("apply", "--server-side", "--field-manager=" + OWNER, "-f", "-", input_value=json.dumps(manifest))


def configure_dns(client, config):
    if config["dns"]["mode"] == "external":
        return
    current = client.get("configmap", "coredns-custom", "-n", "kube-system", optional=True)
    if current and current.get("data", {}).get(DNS_KEY) == dns_server(config) and current.get("metadata", {}).get("annotations", {}).get(DNS_OWNER) == identifier(config):
        return
    # Merge only our own data key and annotation. Server-side apply leaves keys
    # owned by other field managers intact and reports conflicts instead of forcing them.
    meta = {"name": "coredns-custom", "namespace": "kube-system", "annotations": {DNS_OWNER: identifier(config)}}
    if current is None:
        meta["labels"] = {"app.kubernetes.io/managed-by": OWNER}
    apply(client, {"apiVersion": "v1", "kind": "ConfigMap", "metadata": meta, "data": {DNS_KEY: dns_server(config)}})
    client.kubectl("rollout", "restart", "deployment/coredns", "-n", "kube-system")
    client.kubectl("rollout", "status", "deployment/coredns", "-n", "kube-system", "--timeout=180s")


def fetch(client, name, chart, directory):
    destination = directory / (name + ".tgz")
    if "url" in chart:
        foundation.fetch_chart(chart, destination)
    else:
        client.run(["helm", "pull", chart["oci"], "--version", chart["version"], "--destination", str(directory)])
        source = directory / f"{name}-{chart['version']}.tgz"
        if hashlib.sha256(source.read_bytes()).hexdigest() != chart["sha256"]:
            raise ValueError("OCI chart contents do not match the reviewed checksum")
        source.replace(destination)
    return destination


def install(client, config, ca_directory):
    ca = load_ca(ca_directory) if config["tls"]["mode"] == "private-ca" else None
    kubernetes_version = preflight(client, config, ca[2] if ca else None)
    charts, settings = selected_charts(config), chart_settings(config)
    with tempfile.TemporaryDirectory(prefix="flow-like-access-") as temporary:
        directory = Path(temporary)
        if ca:
            foundation.fetch_chart(PUBLIC_ROOTS, directory / "public-ca.pem")
        for name, chart in charts.items():
            archive = fetch(client, name, chart, directory)
            values = directory / f"{name}.json"
            values.write_text(json.dumps(settings[name]))
            client.helm("template", chart["release"], str(archive), "--namespace", chart["namespace"], "--kube-version", kubernetes_version, "--values", str(values))
        apply(client, marker(config, ca[2] if ca else None))
        for name, chart in charts.items():
            namespace = client.get("namespace", chart["namespace"], optional=True)
            if namespace is None:
                namespace = {"apiVersion": "v1", "kind": "Namespace", "metadata": metadata(chart["namespace"])}
                if name == "metallb":
                    namespace["metadata"]["labels"]["pod-security.kubernetes.io/enforce"] = "privileged"
                apply(client, namespace)
            elif name == "metallb" and namespace.get("metadata", {}).get("labels", {}).get("pod-security.kubernetes.io/enforce") not in (None, "privileged"):
                raise ValueError("MetalLB namespace policy does not permit its required speaker privileges")
            print(f"Installing {name} {chart['version']}...", flush=True)
            client.helm("upgrade", "--install", chart["release"], str(directory / (name + ".tgz")), "--namespace", chart["namespace"],
                        "--values", str(directory / (name + ".json")), "--wait", "--timeout", "10m")
            if name == "metallb":
                for resource in ingress_resources(config):
                    apply(client, resource)
        tls = config["tls"]
        if ca:
            if client.get("namespace", tls["namespace"], optional=True) is None:
                apply(client, {"apiVersion": "v1", "kind": "Namespace", "metadata": metadata(tls["namespace"])})
            # Keep the signing key away from application service accounts, which
            # may legitimately read application Secrets in their own namespace.
            secret = {"apiVersion": "v1", "kind": "Secret", "metadata": metadata(CA_SECRET, "cert-manager"), "type": "kubernetes.io/tls",
                      "data": {"tls.crt": base64.b64encode(ca[0]).decode(), "tls.key": base64.b64encode(ca[1]).decode()}}
            secret["metadata"]["annotations"] = {"flow-like.io/ca-sha256": ca[2]}
            apply(client, secret)
            trust = {"apiVersion": "v1", "kind": "ConfigMap", "metadata": metadata("flow-like-trust", tls["namespace"]),
                     "data": {"ca.crt": ca[0].decode(), "ca-bundle.crt": (directory / "public-ca.pem").read_text().rstrip() + "\n" + ca[0].decode()}}
            trust["metadata"]["annotations"] = {"flow-like.io/public-roots-sha256": PUBLIC_ROOTS["sha256"]}
            owned(client.get("configmap", "flow-like-trust", "-n", tls["namespace"], optional=True))
            apply(client, trust)
            for resource in certificate_resources(config):
                apply(client, resource)
            client.kubectl("wait", "--for=condition=Ready", "certificate/" + tls["secretName"], "-n", tls["namespace"], "--timeout=180s")
        configure_dns(client, config)
        client.kubectl("wait", "--for=jsonpath={.status.loadBalancer.ingress[0].ip}=" + config["ingress"]["address"], "service/traefik", "-n", "traefik", "--timeout=120s")
    print("Internal ingress is installed. Configure client DNS and certificate trust, then verify HTTPS using the application's real hostnames.")


def plan(config):
    settings = chart_settings(config)
    return {"context": config["context"], "server": config["server"], "ingressAddress": config["ingress"]["address"],
            "charts": {name: {**chart, "values": settings[name]} for name, chart in selected_charts(config).items()},
            "publicRoots": PUBLIC_ROOTS if config["tls"]["mode"] == "private-ca" else None,
            "resources": ingress_resources(config) + (certificate_resources(config) if config["tls"]["mode"] == "private-ca" else []),
            "podDNS": dns_server(config) if config["dns"]["mode"] == "coredns-hosts" else "Use existing site DNS",
            "clientHostsLine": config["ingress"]["address"] + " " + " ".join(config["dns"]["names"]),
            "applicationValues": {"ingress": {"enabled": True, "className": "traefik"},
                                  "global": {"trustBundle": {"configMapName": "flow-like-trust" if config["tls"]["mode"] == "private-ca" else ""}},
                                  "networkPolicy": {"ingressNamespaceSelector": {"matchLabels": {"kubernetes.io/metadata.name": "traefik"}}}},
            "manual": ["Reserve the unused LAN address and allow ARP announcements on the selected interfaces.",
                       "Configure client DNS or hosts entries; CoreDNS customization affects Pods only.",
                       "For private-ca, trust ca.crt on clients and enable the flow-like-trust ConfigMap in application values; never copy ca.key into images or Nix flakes.",
                       "Keep administrative dashboards on local port-forwards until authenticated access is configured."],
            "limits": ["Same-L2 private IPv4 networks only; this does not provision an external/cloud load balancer.",
                       "The helper accepts Kubernetes 1.34 through 1.36, matching the foundation workflow.",
                       "No Cilium routing migration, Kubernetes API failover or application deployment.",
                       "Existing-secret certificate renewal remains the certificate provider's responsibility."]}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--config", type=Path)
    parser.add_argument("--kubeconfig", type=Path)
    parser.add_argument("--ca-dir", type=Path)
    action = parser.add_mutually_exclusive_group()
    action.add_argument("--apply", action="store_true")
    action.add_argument("--init-ca", type=Path, help="Create a new private lab root CA; no cluster changes")
    args = parser.parse_args(argv)
    try:
        if args.init_ca:
            init_ca(args.init_ca)
            return 0
        if args.config is None:
            raise ValueError("Provide --config with the public access inventory")
        config = read_config(args.config)
        if args.apply:
            if args.kubeconfig is None or not args.kubeconfig.is_file():
                raise ValueError("Apply requires an existing --kubeconfig")
            if config["tls"]["mode"] == "private-ca" and args.ca_dir is None:
                raise ValueError("Private CA mode requires --ca-dir; generate it separately with --init-ca")
            client = foundation.Client(SimpleNamespace(kubeconfig=args.kubeconfig.resolve(), context=config["context"], server=config["server"].rstrip("/")))
            install(client, config, args.ca_dir)
        else:
            print(json.dumps(plan(config), indent=2))
        return 0
    except (ValueError, KeyError, TypeError, OSError, subprocess.CalledProcessError) as error:
        print("access: " + str(error), file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
