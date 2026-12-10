#!/usr/bin/env python3
"""Plan or install cluster monitoring, logs and administration UIs behind the internal HTTPS ingress."""

import argparse
import base64
import hashlib
import importlib.util
import ipaddress
import json
from pathlib import Path
import re
import secrets
import stat
import subprocess
import sys
import tempfile
import time
from types import SimpleNamespace

SPEC = importlib.util.spec_from_file_location("foundation", Path(__file__).with_name("bootstrap-platform.py"))
foundation = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(foundation)
SPEC = importlib.util.spec_from_file_location("access", Path(__file__).with_name("bootstrap-access.py"))
access = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(access)

OWNER = "flow-like-observability"
NAMESPACE = "monitoring"
HEADLAMP_NAMESPACE = "headlamp"
AUTH = "ui-auth"
AUTH_USER = "admin"
HEADLAMP_ADMIN = "headlamp-admin"
# Checksums come from the upstream Helm indexes; a new pin needs a new review.
CHARTS = {
    "kube-prometheus-stack": {
        "release": "kube-prometheus-stack", "namespace": NAMESPACE, "version": "94.5.0",
        "url": "https://github.com/prometheus-community/helm-charts/releases/download/kube-prometheus-stack-94.5.0/kube-prometheus-stack-94.5.0.tgz",
        "sha256": "e55d5d2b3293cc6724c0a7296e523570c6146ef9b0c93166665b9b52b273f16b",
    },
    "loki": {
        "release": "loki", "namespace": NAMESPACE, "version": "7.7.0",
        "url": "https://github.com/grafana/helm-charts/releases/download/helm-loki-7.7.0/loki-7.7.0.tgz",
        "sha256": "174c803546f65879a5b4dac60d2780621fd69bc790c1e66de936046e43ccbc43",
    },
    "alloy": {
        "release": "alloy", "namespace": NAMESPACE, "version": "1.16.0",
        "url": "https://github.com/grafana/helm-charts/releases/download/alloy-1.16.0/alloy-1.16.0.tgz",
        "sha256": "efb95c875245af3c73a93b50331dfcece7cd573d5f788d934748a741c9c1747a",
    },
    "headlamp": {
        "release": "headlamp", "namespace": HEADLAMP_NAMESPACE, "version": "0.46.0",
        "url": "https://github.com/kubernetes-sigs/headlamp/releases/download/headlamp-helm-0.46.0/headlamp-0.46.0.tgz",
        "sha256": "faa471a8c5c55125b3dceed1cf73000e1ced18f07e2088e5e12e75292fb9ae62",
    },
}
# Grafana and Headlamp have their own sign-in; Longhorn and Hubble have none,
# so Traefik puts basic authentication in front of them.
UIS = {
    "grafana": {"namespace": NAMESPACE, "service": "kube-prometheus-stack-grafana", "port": 80, "auth": False},
    "headlamp": {"namespace": HEADLAMP_NAMESPACE, "service": "headlamp", "port": 80, "auth": False},
    "longhorn": {"namespace": "longhorn-system", "service": "longhorn-frontend", "port": 80, "auth": True},
    "hubble": {"namespace": "kube-system", "service": "hubble-ui", "port": 80, "auth": True},
}
PROMETHEUS_PEER = {"namespaceSelector": {"matchLabels": {"kubernetes.io/metadata.name": NAMESPACE}},
                   "podSelector": {"matchLabels": {"app.kubernetes.io/name": "prometheus"}}}
LOKI_URL = f"http://loki.{NAMESPACE}.svc:3100"
PROMETHEUS_UID = "prometheus"
CNPG_NAMESPACE = "cnpg-system"
PVE_EXPORTER = "pve-exporter"
PVE_EXPORTER_PORT = 9221
PVE_EXPORTER_IMAGE = ("docker.io/prompve/prometheus-pve-exporter:3.12.0"
                      "@sha256:e49466559449074596e762dd09c9a76c9be9b6a1ffacf7bc8ceb827169cb180e")
PVE_TOKEN = re.compile(r"([a-z][a-z0-9._-]*@[a-z][a-z0-9.-]*)!([A-Za-z][A-Za-z0-9._-]*)=([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})")
PVE_TOKEN_STEPS = """On the Proxmox host, as root, create a read-only API token for the exporter:
  pveum user add flowlike-monitor@pve --comment "Flow-Like lab metrics (read-only)"
  pveum acl modify / --users flowlike-monitor@pve --roles PVEAuditor
  pveum user token add flowlike-monitor@pve exporter --privsep 1 --comment "pve-exporter in the lab cluster"
  pveum acl modify / --tokens 'flowlike-monitor@pve!exporter' --roles PVEAuditor
Save "<full-tokenid>=<value>" as one line in {directory}/proxmox-exporter-token (mode 0600) and,
unless it is there, the host's /etc/pve/local/pve-ssl.pem as {directory}/proxmox-api.pem.
Then run --apply again."""
# Pinned like the charts. `placeholder` names a data source input that Grafana
# resolves only on manual import, so the helper fills in the Prometheus UID.
DASHBOARDS = {
    "cloudnative-pg": {
        "needs": "database", "folder": "Platform",
        "url": "https://raw.githubusercontent.com/cloudnative-pg/grafana-dashboards/47e4c51219fdbb3c7ef2c4d91a2d8855e9ca1880/charts/cluster/grafana-dashboard.json",
        "sha256": "89290731e516104f57673746fff65916ba2e749c4b942144a03eb53ff9dae7a8",
    },
    "proxmox": {
        "needs": "proxmox", "folder": "Platform", "placeholder": "${DS_PROMETHEUS}",
        "url": "https://grafana.com/api/dashboards/10347/revisions/5/download",
        "sha256": "ac7b52531baf0fd6563b8419742d80b738439ad5db6819aa2cbb7b11c6858eff",
    },
}
SIZE = re.compile(r"[1-9][0-9]{0,3}Gi")
DAYS = re.compile(r"[1-9][0-9]{0,2}d")
ALLOY_CONFIG = """
discovery.kubernetes "pods" {
  role = "pod"
  selectors {
    role  = "pod"
    field = "spec.nodeName=" + sys.env("NODE_NAME")
  }
}

discovery.relabel "pods" {
  targets = discovery.kubernetes.pods.targets
  // Sandbox runs carry tenant flow data; their logs stay with the run.
  rule {
    source_labels = ["__meta_kubernetes_pod_label_app_kubernetes_io_component"]
    regex         = "execution-sandbox"
    action        = "drop"
  }
  rule {
    source_labels = ["__meta_kubernetes_namespace"]
    target_label  = "namespace"
  }
  rule {
    source_labels = ["__meta_kubernetes_pod_name"]
    target_label  = "pod"
  }
  rule {
    source_labels = ["__meta_kubernetes_pod_container_name"]
    target_label  = "container"
  }
  rule {
    source_labels = ["__meta_kubernetes_pod_label_app_kubernetes_io_name"]
    target_label  = "app"
  }
  rule {
    source_labels = ["__meta_kubernetes_pod_label_app_kubernetes_io_component"]
    target_label  = "component"
  }
  rule {
    source_labels = ["__meta_kubernetes_pod_node_name"]
    target_label  = "node"
  }
}

loki.source.kubernetes "pods" {
  targets    = discovery.relabel.pods.output
  forward_to = [loki.write.default.receiver]
}

loki.relabel "journal" {
  forward_to = []
  rule {
    source_labels = ["__journal__systemd_unit"]
    target_label  = "unit"
  }
  rule {
    source_labels = ["__journal_priority_keyword"]
    target_label  = "level"
  }
}

loki.source.journal "node" {
  path          = "/var/log/journal"
  max_age       = "12h"
  relabel_rules = loki.relabel.journal.rules
  labels        = {job = "node-journal", node = sys.env("NODE_NAME")}
  forward_to    = [loki.write.default.receiver]
}

loki.write "default" {
  endpoint {
    url = "LOKI_URL/loki/api/v1/push"
  }
}
""".replace("LOKI_URL", LOKI_URL).lstrip()


def hostname(value):
    return isinstance(value, str) and len(value) <= 253 and "." in value and all(access.NAME.fullmatch(p) for p in value.split("."))


def validate(config):
    optional = tuple(key for key in ("database", "proxmox") if isinstance(config, dict) and key in config)
    access.fields(config, ("schemaVersion", "context", "server", "hosts", "storage", "retention", *optional), "Observability configuration")
    if type(config["schemaVersion"]) is not int or config["schemaVersion"] != 1:
        raise ValueError("Unsupported observability configuration schema")
    if not all(isinstance(config[key], str) for key in ("context", "server")):
        raise ValueError("Context and server must be explicit strings")
    foundation.arguments(["--kubeconfig", "/unused", "--context", config["context"], "--server", config["server"]])
    access.fields(config["hosts"], tuple(UIS), "hosts")
    hosts = list(config["hosts"].values())
    if not all(hostname(h) for h in hosts) or len(set(hosts)) != len(hosts):
        raise ValueError("hosts must be distinct lowercase fully qualified hostnames without wildcards")
    if "database" in config:
        access.fields(config["database"], ("namespace", "cluster"), "database")
        if not all(isinstance(v, str) and access.NAME.fullmatch(v) for v in config["database"].values()):
            raise ValueError("database namespace and cluster must be Kubernetes names")
    if "proxmox" in config:
        access.fields(config["proxmox"], ("host", "address"), "proxmox")
        try:
            address = ipaddress.ip_address(config["proxmox"]["address"])
        except (TypeError, ValueError):
            raise ValueError("proxmox.address must be the IP address the cluster reaches the Proxmox API on") from None
        if not hostname(config["proxmox"]["host"]) or address.is_loopback or address.is_unspecified:
            raise ValueError("proxmox.host must be the API certificate's hostname and proxmox.address a routable IP")
    access.fields(config["storage"], ("metrics", "logs", "state"), "storage")
    for key, volume in config["storage"].items():
        access.fields(volume, ("storageClass", "size"), "storage." + key)
        if not isinstance(volume["storageClass"], str) or not access.NAME.fullmatch(volume["storageClass"]):
            raise ValueError(f"storage.{key}.storageClass must be a Kubernetes name")
        if not isinstance(volume["size"], str) or not SIZE.fullmatch(volume["size"]):
            raise ValueError(f"storage.{key}.size must be whole gibibytes such as 20Gi")
    access.fields(config["retention"], ("metrics", "logs"), "retention")
    if any(not isinstance(v, str) or not DAYS.fullmatch(v) for v in config["retention"].values()):
        raise ValueError("retention values must be whole days such as 7d")
    return config


def read_config(path):
    def unique(pairs):
        value = {}
        for key, item in pairs:
            if key in value:
                raise ValueError("Observability configuration contains duplicate JSON keys")
            value[key] = item
        return value
    return validate(json.loads(path.read_text(), object_pairs_hook=unique))


def metadata(name, namespace=None):
    result = {"name": name, "labels": {"app.kubernetes.io/managed-by": OWNER}}
    if namespace:
        result["namespace"] = namespace
    return result


def claim(volume):
    return {"spec": {"storageClassName": volume["storageClass"], "accessModes": ["ReadWriteOnce"],
                     "resources": {"requests": {"storage": volume["size"]}}}}


def resources(requests_cpu, requests_memory, limit_memory):
    return {"requests": {"cpu": requests_cpu, "memory": requests_memory}, "limits": {"memory": limit_memory}}


def chart_values(config):
    storage, retention = config["storage"], config["retention"]
    metrics_gb = int(storage["metrics"]["size"].removesuffix("Gi"))
    return {
        "kube-prometheus-stack": {
            "crds": {"enabled": True},
            # K3s runs these components inside its own process without metrics listeners.
            "kubeControllerManager": {"enabled": False}, "kubeScheduler": {"enabled": False},
            "kubeProxy": {"enabled": False}, "kubeEtcd": {"enabled": False},
            "defaultRules": {"rules": {"etcd": False, "kubeControllerManager": False, "kubeProxy": False,
                                       "kubeSchedulerAlerting": False, "kubeSchedulerRecording": False}},
            "prometheusOperator": {"resources": resources("50m", "64Mi", "256Mi")},
            "kube-state-metrics": {"resources": resources("10m", "64Mi", "256Mi")},
            "prometheus-node-exporter": {
                "resources": resources("10m", "32Mi", "96Mi"),
                # Backups run as NixOS systemd timers; the systemd collector reports failed units and last runs.
                "extraArgs": ["--collector.systemd", r"--collector.systemd.unit-include=^flow-like-.+\.(service|timer)$"],
                "extraHostVolumeMounts": [{"name": "dbus", "hostPath": "/run/dbus/system_bus_socket",
                                           "mountPath": "/var/run/dbus/system_bus_socket", "readOnly": True}],
            },
            "alertmanager": {"alertmanagerSpec": {"replicas": 1, "retention": "120h", "resources": resources("10m", "48Mi", "128Mi"),
                                                  "storage": {"volumeClaimTemplate": claim(storage["state"])}}},
            "prometheus": {"prometheusSpec": {
                "replicas": 1, "scrapeInterval": "30s", "evaluationInterval": "30s",
                "retention": retention["metrics"], "retentionSize": f"{metrics_gb * 8 // 10}GB",
                "resources": resources("200m", "768Mi", "2Gi"),
                "storageSpec": {"volumeClaimTemplate": claim(storage["metrics"])},
                **{f"{kind}SelectorNilUsesHelmValues": False for kind in ("serviceMonitor", "podMonitor", "rule", "probe", "scrapeConfig")},
            }},
            "grafana": {
                "admin": {"existingSecret": "grafana-admin", "userKey": "admin-user", "passwordKey": "admin-password"},
                "deploymentStrategy": {"type": "Recreate"},
                "persistence": {"enabled": True, "type": "pvc", "storageClassName": storage["state"]["storageClass"], "size": storage["state"]["size"]},
                "resources": resources("50m", "192Mi", "512Mi"),
                "grafana.ini": {"server": {"root_url": "https://" + config["hosts"]["grafana"]},
                                "analytics": {"check_for_updates": False, "reporting_enabled": False},
                                "users": {"allow_sign_up": False}, "auth.anonymous": {"enabled": False}},
                "sidecar": {"dashboards": {"folderAnnotation": "grafana_folder", "provider": {"foldersFromFilesStructure": True}}},
                "additionalDataSources": [{"name": "Loki", "uid": "loki", "type": "loki", "access": "proxy", "url": LOKI_URL,
                                           "jsonData": {"maxLines": 2000}}],
            },
        },
        "loki": {
            "deploymentMode": "SingleBinary",
            "loki": {
                "auth_enabled": False,
                "commonConfig": {"replication_factor": 1},
                "storage": {"type": "filesystem"},
                "schemaConfig": {"configs": [{"from": "2026-12-01", "store": "tsdb", "object_store": "filesystem", "schema": "v13",
                                              "index": {"prefix": "loki_index_", "period": "24h"}}]},
                "limits_config": {"retention_period": retention["logs"]},
                "compactor": {"retention_enabled": True, "delete_request_store": "filesystem"},
            },
            "singleBinary": {"replicas": 1, "resources": resources("100m", "256Mi", "1Gi"),
                             "persistence": {"storageClass": storage["logs"]["storageClass"], "size": storage["logs"]["size"]}},
            **{name: {"replicas": 0} for name in ("read", "write", "backend")},
            **{name: {"enabled": False} for name in ("gateway", "chunksCache", "resultsCache", "lokiCanary", "test", "minio")},
            "sidecar": {"rules": {"enabled": False}},
            "monitoring": {"serviceMonitor": {"enabled": True}},
        },
        "alloy": {
            "alloy": {
                "configMap": {"content": ALLOY_CONFIG},
                "extraEnv": [{"name": "NODE_NAME", "valueFrom": {"fieldRef": {"fieldPath": "spec.nodeName"}}}],
                # Reading the host journal needs root; the mounts are read-only.
                "securityContext": {"runAsUser": 0},
                "mounts": {"extra": [{"name": "journal", "mountPath": "/var/log/journal", "readOnly": True},
                                     {"name": "machine-id", "mountPath": "/etc/machine-id", "readOnly": True}]},
                "resources": resources("20m", "96Mi", "384Mi"),
            },
            "controller": {"type": "daemonset", "tolerations": [{"operator": "Exists", "effect": "NoSchedule"}],
                           "volumes": {"extra": [{"name": "journal", "hostPath": {"path": "/var/log/journal"}},
                                                 {"name": "machine-id", "hostPath": {"path": "/etc/machine-id", "type": "File"}}]}},
            "serviceMonitor": {"enabled": True},
        },
        "headlamp": {
            # Users sign in with their own token; the pod's account gets no cluster role.
            "clusterRoleBinding": {"create": False},
            "config": {"inCluster": True},
            "resources": resources("10m", "64Mi", "256Mi"),
        },
    }


def ingress(name, host):
    ui = UIS[name]
    result = {"apiVersion": "networking.k8s.io/v1", "kind": "Ingress", "metadata": metadata(name + "-ui", ui["namespace"]),
              "spec": {"ingressClassName": "traefik", "tls": [{"hosts": [host], "secretName": name + "-ui-tls"}],
                       "rules": [{"host": host, "http": {"paths": [{"path": "/", "pathType": "Prefix", "backend": {
                           "service": {"name": ui["service"], "port": {"number": ui["port"]}}}}]}}]}}
    if ui["auth"]:
        result["metadata"]["annotations"] = {"traefik.ingress.kubernetes.io/router.middlewares": f"{ui['namespace']}-{AUTH}@kubernetescrd"}
    return result


def certificate(name, host):
    return {"apiVersion": "cert-manager.io/v1", "kind": "Certificate", "metadata": metadata(name + "-ui", UIS[name]["namespace"]),
            "spec": {"secretName": name + "-ui-tls", "dnsNames": [host], "duration": "2160h", "renewBefore": "720h",
                     "privateKey": {"algorithm": "ECDSA", "size": 256, "rotationPolicy": "Always"},
                     "issuerRef": {"name": access.ISSUER, "kind": "ClusterIssuer", "group": "cert-manager.io"}}}


def secret(name, namespace, data):
    return {"apiVersion": "v1", "kind": "Secret", "metadata": metadata(name, namespace), "type": "Opaque",
            "data": {key: base64.b64encode(value.encode()).decode() for key, value in data.items()}}


def auth_resources(htpasswd):
    result = []
    for namespace in sorted({ui["namespace"] for ui in UIS.values() if ui["auth"]}):
        result.append(secret(AUTH, namespace, {"users": htpasswd}))
        result.append({"apiVersion": "traefik.io/v1alpha1", "kind": "Middleware", "metadata": metadata(AUTH, namespace),
                       "spec": {"basicAuth": {"secret": AUTH, "removeHeader": True}}})
    return result


def pod_monitor(name, namespace, selector, port):
    return {"apiVersion": "monitoring.coreos.com/v1", "kind": "PodMonitor", "metadata": metadata(name, NAMESPACE),
            "spec": {"namespaceSelector": {"matchNames": [namespace]}, "selector": {"matchLabels": selector},
                     "podMetricsEndpoints": [{"port": port, "path": "/metrics"}]}}


def scrape_policy(name, namespace, selector, port):
    """Admits only Prometheus to a metrics port that another policy already isolates."""
    return {"apiVersion": "networking.k8s.io/v1", "kind": "NetworkPolicy", "metadata": metadata(name, namespace),
            "spec": {"podSelector": {"matchLabels": selector}, "policyTypes": ["Ingress"],
                     "ingress": [{"from": [PROMETHEUS_PEER], "ports": [{"protocol": "TCP", "port": port}]}]}}


def monitors():
    return [
        pod_monitor("traefik", "traefik", {"app.kubernetes.io/name": "traefik"}, "metrics"),
        pod_monitor("cilium-operator", "kube-system", {"io.cilium/app": "operator"}, "prometheus"),
        {"apiVersion": "monitoring.coreos.com/v1", "kind": "ServiceMonitor", "metadata": metadata("longhorn", NAMESPACE),
         "spec": {"namespaceSelector": {"matchNames": ["longhorn-system"]}, "selector": {"matchLabels": {"app": "longhorn-manager"}},
                  "endpoints": [{"port": "manager", "path": "/metrics"}]}},
        scrape_policy("longhorn-metrics", "longhorn-system", {"app": "longhorn-manager"}, 9500),
    ]


def database_monitors(database):
    namespace, cluster = database["namespace"], database["cluster"]
    return [
        pod_monitor("postgres-" + cluster, namespace, {"cnpg.io/cluster": cluster, "cnpg.io/podRole": "instance"}, "metrics"),
        pod_monitor("cloudnative-pg", CNPG_NAMESPACE, {"app.kubernetes.io/name": "cloudnative-pg"}, "metrics"),
        # The database helper's client policy admits only the application and the operator.
        scrape_policy(cluster + "-metrics", namespace, {"cnpg.io/cluster": cluster}, 9187),
    ]


def pve_exporter_config(token):
    match = PVE_TOKEN.fullmatch(token)
    user, name, value = match.groups() if match else ("<user>", "<token>", token)
    return json.dumps({"default": {"user": user, "token_name": name, "token_value": value, "verify_ssl": True}})


def proxmox_exporter(proxmox, credentials):
    labels = {"app.kubernetes.io/name": PVE_EXPORTER}
    named = {**metadata(PVE_EXPORTER, NAMESPACE)}
    named["labels"] = {**named["labels"], **labels}
    data = {"pve.yml": pve_exporter_config(credentials["token"]), "api.pem": credentials["certificate"]}
    config = secret(PVE_EXPORTER, NAMESPACE, data)
    checksum = hashlib.sha256(json.dumps(config["data"], sort_keys=True).encode()).hexdigest()
    container = {
        "name": "exporter", "image": PVE_EXPORTER_IMAGE,
        "args": ["--config.file=/etc/pve-exporter/pve.yml", f"--web.listen-address=0.0.0.0:{PVE_EXPORTER_PORT}"],
        # The host certificate is pinned, not the PVE root CA: that CA has no keyUsage, so Python's
        # strict X.509 checks reject it. A renewed host certificate must be saved again; until then
        # ProxmoxScrapeFailing fires.
        "env": [{"name": "REQUESTS_CA_BUNDLE", "value": "/etc/pve-exporter/api.pem"}],
        "ports": [{"name": "metrics", "containerPort": PVE_EXPORTER_PORT}],
        "readinessProbe": {"tcpSocket": {"port": "metrics"}, "periodSeconds": 10},
        "resources": resources("10m", "64Mi", "160Mi"),
        "securityContext": {"allowPrivilegeEscalation": False, "readOnlyRootFilesystem": True, "capabilities": {"drop": ["ALL"]}},
        "volumeMounts": [{"name": "config", "mountPath": "/etc/pve-exporter", "readOnly": True},
                         {"name": "tmp", "mountPath": "/tmp"}],
    }
    deployment = {"apiVersion": "apps/v1", "kind": "Deployment", "metadata": named, "spec": {
        "replicas": 1, "selector": {"matchLabels": labels}, "template": {
            "metadata": {"labels": labels, "annotations": {"checksum/config": checksum}},
            "spec": {"automountServiceAccountToken": False, "enableServiceLinks": False,
                     # The cluster DNS cannot resolve the host; TLS still checks the certificate's name.
                     "hostAliases": [{"ip": proxmox["address"], "hostnames": [proxmox["host"]]}],
                     "securityContext": {"runAsNonRoot": True, "runAsUser": 65534, "runAsGroup": 65534, "fsGroup": 65534,
                                         "seccompProfile": {"type": "RuntimeDefault"}},
                     "containers": [container],
                     "volumes": [{"name": "config", "secret": {"secretName": PVE_EXPORTER, "defaultMode": 0o440}},
                                 {"name": "tmp", "emptyDir": {"medium": "Memory", "sizeLimit": "16Mi"}}]}}}}
    service = {"apiVersion": "v1", "kind": "Service", "metadata": named,
               "spec": {"selector": labels, "ports": [{"name": "metrics", "port": PVE_EXPORTER_PORT, "targetPort": "metrics"}]}}
    monitor = {"apiVersion": "monitoring.coreos.com/v1", "kind": "ServiceMonitor", "metadata": metadata(PVE_EXPORTER, NAMESPACE),
               "spec": {"selector": {"matchLabels": labels}, "endpoints": [{
                   "port": "metrics", "path": "/pve", "interval": "60s", "scrapeTimeout": "30s",
                   "params": {"target": [proxmox["host"]], "cluster": ["1"], "node": ["1"]},
                   "relabelings": [{"targetLabel": "instance", "replacement": proxmox["host"]}]}]}}
    return [config, deployment, service, monitor]


def dashboard(name, text):
    result = {"apiVersion": "v1", "kind": "ConfigMap", "metadata": metadata(name + "-dashboard", NAMESPACE),
              "data": {name + ".json": text}}
    result["metadata"]["labels"]["grafana_dashboard"] = "1"
    result["metadata"]["annotations"] = {"grafana_folder": DASHBOARDS[name]["folder"]}
    return result


def features(config, credentials):
    """`database` when configured; `proxmox` only once its API token exists."""
    return {key for key in ("database", "proxmox") if key in config and (key != "proxmox" or credentials.get("proxmox"))}


def alert(name, expr, duration, severity, summary):
    return {"alert": name, "expr": expr, "for": duration, "labels": {"severity": severity}, "annotations": {"summary": summary}}


BACKUP_SERVICES = r"flow-like-(application|control-plane)-backup(-check)?\.service"
BACKUP_TIMERS = r"flow-like-(application|control-plane)-backup\.timer"


def matches(label, regex):
    return f'{label}=~"' + regex.replace("\\", "\\\\") + '"'


def database_rules(database):
    instance = f'namespace="{database["namespace"]}",pod=~"{database["cluster"]}-[0-9]+"'
    return {"name": "database", "rules": [
        alert("PostgresInstanceDown", f"cnpg_collector_up{{{instance}}} == 0", "5m", "critical",
              "PostgreSQL in {{ $labels.pod }} does not answer its own exporter."),
        alert("PostgresMetricsMissing", f"absent(cnpg_collector_up{{{instance}}})", "15m", "warning",
              f"No PostgreSQL metrics from {database['namespace']}/{database['cluster']}; check the Pod and the PodMonitor."),
        alert("PostgresConnectionsHigh", f"sum by (pod) (cnpg_backends_total{{{instance}}})"
              f' / on (pod) max by (pod) (cnpg_pg_settings_setting{{{instance},name="max_connections"}}) > 0.8', "10m", "warning",
              "{{ $labels.pod }} uses {{ $value | humanizePercentage }} of max_connections."),
        alert("PostgresTransactionIdAgeHigh", f"max by (pod) (cnpg_pg_database_xid_age{{{instance}}}) > 300000000", "30m", "warning",
              "The oldest transaction ID in {{ $labels.pod }} is {{ $value }} old; autovacuum is falling behind wraparound protection."),
    ]}


def proxmox_rules():
    return {"name": "proxmox", "rules": [
        alert("ProxmoxScrapeFailing", f'up{{job="{PVE_EXPORTER}"}} == 0', "10m", "warning",
              "The Proxmox exporter cannot read the API; check the token in its Secret and the host."),
        alert("ProxmoxHostMemoryHigh", 'pve_memory_usage_bytes{id=~"node/.+"} / pve_memory_size_bytes{id=~"node/.+"} > 0.92', "15m", "warning",
              "Proxmox {{ $labels.id }} uses {{ $value | humanizePercentage }} of its memory; new or growing VMs may not fit."),
        alert("ProxmoxStorageFilling", 'pve_disk_usage_bytes{id=~"storage/.+"} / (pve_disk_size_bytes{id=~"storage/.+"} > 0) > 0.85', "30m", "warning",
              "Proxmox storage {{ $labels.id }} is {{ $value | humanizePercentage }} full."),
    ]}


def rules(config, credentials):
    backup, timer = matches("name", BACKUP_SERVICES), matches("name", BACKUP_TIMERS)
    active = features(config, credentials)
    extra = ([database_rules(config["database"])] if "database" in active else []) + ([proxmox_rules()] if "proxmox" in active else [])
    return {"apiVersion": "monitoring.coreos.com/v1", "kind": "PrometheusRule", "metadata": metadata("lab-operations", NAMESPACE),
            "spec": {"groups": [
                {"name": "backups", "rules": [
                    alert("BackupUnitFailed", f'node_systemd_unit_state{{{backup},state="failed"}} == 1', "5m", "critical",
                          "{{ $labels.name }} failed on {{ $labels.instance }}; read its journal in Grafana (unit label)."),
                    alert("BackupOverdue", f"time() - node_systemd_timer_last_trigger_seconds{{{timer}}} > 26 * 3600"
                          f" and node_systemd_timer_last_trigger_seconds{{{timer}}} > 0", "30m", "warning",
                          "{{ $labels.name }} has not run for more than 26 hours."),
                ]},
                {"name": "storage", "rules": [
                    alert("LonghornVolumeDegraded", "longhorn_volume_robustness == 2", "15m", "warning",
                          "Longhorn volume {{ $labels.volume }} ({{ $labels.pvc_namespace }}/{{ $labels.pvc }}) is degraded."),
                    alert("LonghornVolumeFaulted", "longhorn_volume_robustness == 3", "2m", "critical",
                          "Longhorn volume {{ $labels.volume }} ({{ $labels.pvc_namespace }}/{{ $labels.pvc }}) is faulted."),
                    alert("LonghornDiskFilling", "longhorn_disk_usage_bytes / longhorn_disk_capacity_bytes > 0.8", "30m", "warning",
                          "Longhorn disk on {{ $labels.node }} is {{ $value | humanizePercentage }} full."),
                ]},
                {"name": "certificates", "rules": [
                    alert("IngressCertificateExpiring", "min by (cn) (traefik_tls_certs_not_after) - time() < 14 * 86400", "1h", "warning",
                          "The certificate for {{ $labels.cn }} expires within 14 days; check cert-manager."),
                ]},
                *extra,
            ]}}


def headlamp_admin():
    return [
        {"apiVersion": "v1", "kind": "ServiceAccount", "metadata": metadata(HEADLAMP_ADMIN, HEADLAMP_NAMESPACE)},
        {"apiVersion": "rbac.authorization.k8s.io/v1", "kind": "ClusterRoleBinding", "metadata": metadata(HEADLAMP_ADMIN),
         "roleRef": {"apiGroup": "rbac.authorization.k8s.io", "kind": "ClusterRole", "name": "cluster-admin"},
         "subjects": [{"kind": "ServiceAccount", "name": HEADLAMP_ADMIN, "namespace": HEADLAMP_NAMESPACE}]},
        {"apiVersion": "v1", "kind": "Secret", "type": "kubernetes.io/service-account-token",
         "metadata": {**metadata(HEADLAMP_ADMIN + "-token", HEADLAMP_NAMESPACE), "annotations": {"kubernetes.io/service-account.name": HEADLAMP_ADMIN}}},
    ]


def namespaces():
    monitoring = {"apiVersion": "v1", "kind": "Namespace", "metadata": metadata(NAMESPACE)}
    # node-exporter uses the host network and PID namespace; Alloy reads the host journal.
    monitoring["metadata"]["labels"]["pod-security.kubernetes.io/enforce"] = "privileged"
    return [monitoring, {"apiVersion": "v1", "kind": "Namespace", "metadata": metadata(HEADLAMP_NAMESPACE)}]


PLACEHOLDER_CREDENTIALS = {"grafana": "<generated>", "htpasswd": "<generated>",
                           "proxmox": {"token": "<proxmox-exporter-token>", "certificate": "<proxmox-api.pem>"}}


def chart_prerequisites(credentials):
    return namespaces() + [secret("grafana-admin", NAMESPACE, {"admin-user": AUTH_USER, "admin-password": credentials["grafana"]})]


def active_dashboards(config, credentials):
    active = features(config, credentials)
    return [name for name, pin in DASHBOARDS.items() if pin["needs"] in active]


def chart_dependents(config, credentials, dashboards=None):
    hosts, active = config["hosts"], features(config, credentials)
    texts = dashboards or {name: "<downloaded from the pinned URL>" for name in active_dashboards(config, credentials)}
    return (auth_resources(credentials["htpasswd"])
            + [certificate(name, hosts[name]) for name in UIS] + [ingress(name, hosts[name]) for name in UIS]
            + monitors() + [rules(config, credentials)] + headlamp_admin()
            + (database_monitors(config["database"]) if "database" in active else [])
            + (proxmox_exporter(config["proxmox"], credentials["proxmox"]) if "proxmox" in active else [])
            + [dashboard(name, texts[name]) for name in active_dashboards(config, credentials)])


def manifests(config, credentials=PLACEHOLDER_CREDENTIALS):
    return chart_prerequisites(credentials) + chart_dependents(config, credentials)


def application_values():
    """Values for the Flow-Like release. Turning its own Prometheus and Grafana off removes
    ConfigMaps and a Secret that the application backup allowlist may name: regenerate the
    allowlist and update its node first (see docs: Cluster observability)."""
    return {"monitoring": {"serviceMonitor": {"enabled": True}, "prometheusRule": {"enabled": True},
                           "prometheus": {"enabled": False}, "grafana": {"enabled": False}},
            "networkPolicy": {"metricsScrapers": [PROMETHEUS_PEER]}}


def plan(config):
    settings = chart_values(config)
    shown = [m if m["kind"] != "Secret" else {**m, "data": {k: "<redacted>" for k in m.get("data", {})}} for m in manifests(config)]
    return {"context": config["context"], "server": config["server"],
            "charts": {name: {**chart, "values": settings[name]} for name, chart in CHARTS.items()},
            "resources": shown, "hosts": config["hosts"],
            "applicationValues": application_values(),
            "prerequisites": ["bootstrap-access.py with Traefik's Kubernetes CRD provider enabled (basic-auth Middlewares).",
                              "bootstrap-platform.py with Hubble relay and UI enabled.",
                              "The private lab CA ClusterIssuer from bootstrap-access.py."],
            "manual": ["Point client DNS or hosts entries for every host at the ingress address; the apply step prints the line.",
                       ("Merge applicationValues into the Flow-Like release so the new Prometheus scrapes it and loads its rules. "
                        "It removes the release's own Prometheus and Grafana: when the application backup runs, regenerate its "
                        "allowlist from the new render (backup-application.py configure) and update its node before the upgrade."),
                       "Sign in to Headlamp with the token file the apply step writes; replace it with OIDC when an identity provider app exists.",
                       *([PVE_TOKEN_STEPS.format(directory="<credentials-dir>")] if "proxmox" in config else [])],
            "limits": ["Alertmanager starts with no receiver: alerts show in Grafana and Alertmanager only.",
                       "Controller manager, scheduler and etcd metrics stay off until K3s exposes their listeners.",
                       "Sandbox run logs are not collected."]}


class Credentials:
    def __init__(self, directory):
        self.directory = directory.resolve()
        if self.directory.is_relative_to(Path(__file__).resolve().parents[1] / "nix"):
            raise ValueError("Keep credentials outside the public Nix flake")
        if not self.directory.exists():
            self.directory.mkdir(mode=0o700)
        if self.directory.is_symlink() or not self.directory.is_dir() or stat.S_IMODE(self.directory.stat().st_mode) & 0o077:
            raise ValueError("The credentials directory must be a private directory with mode 0700")

    def get(self, name, make):
        path = self.directory / name
        if path.exists() or path.is_symlink():
            return access.private_file(path).decode().strip()
        value = make()
        self.write(name, value)
        return value

    def write(self, name, value):
        path = self.directory / name
        path.touch(mode=0o600, exist_ok=True)
        path.write_text(value + "\n")


def htpasswd(password):
    result = subprocess.run(["htpasswd", "-niB", AUTH_USER], input=password + "\n", capture_output=True, text=True, check=False)
    if result.returncode or not result.stdout.startswith(AUTH_USER + ":$2"):
        raise ValueError("htpasswd could not create a bcrypt entry; install apache2-utils or httpd tools")
    return result.stdout.strip()


def proxmox_credentials(store):
    """The operator-created read-only token and the API's host certificate, or None until the token exists."""
    token_path, certificate_path = store.directory / "proxmox-exporter-token", store.directory / "proxmox-api.pem"
    if not token_path.exists():
        return None
    token = access.private_file(token_path).decode().strip()
    if not PVE_TOKEN.fullmatch(token):
        raise ValueError(f"{token_path} must hold one line <user>@<realm>!<token-name>=<uuid> as pveum printed it")
    certificate = certificate_path.read_text() if certificate_path.is_file() and not certificate_path.is_symlink() else ""
    if "-----BEGIN CERTIFICATE-----" not in certificate:
        raise ValueError(f"{certificate_path} must hold the Proxmox API certificate (/etc/pve/local/pve-ssl.pem on the host)")
    return {"token": token, "certificate": certificate}


def load_credentials(store):
    password = store.get("ui-basic-auth-password", lambda: secrets.token_urlsafe(24))
    return {"grafana": store.get("grafana-admin-password", lambda: secrets.token_urlsafe(24)),
            "htpasswd": store.get("ui-basic-auth.htpasswd", lambda: htpasswd(password)),
            "proxmox": proxmox_credentials(store)}


def fetch_dashboards(names, directory):
    texts = {}
    for name in names:
        pin = DASHBOARDS[name]
        foundation.fetch_chart(pin, directory / f"{name}-dashboard.json")
        text = (directory / f"{name}-dashboard.json").read_text()
        json.loads(text)
        texts[name] = text.replace(pin["placeholder"], PROMETHEUS_UID) if "placeholder" in pin else text
    return texts


def owned(resource):
    if resource is not None and resource.get("metadata", {}).get("labels", {}).get("app.kubernetes.io/managed-by") != OWNER:
        raise ValueError(f"{resource.get('kind', 'Resource')} {resource['metadata'].get('name')} exists but is not owned by this helper; refusing adoption")


def preflight(client, config):
    foundation.validate_context(json.loads(client.kubectl("config", "view", "--minify", "-o", "json")), client.args)
    version = json.loads(client.kubectl("version", "-o", "json")).get("serverVersion", {}).get("gitVersion", "")
    if not re.fullmatch(r"v1\.(34|35|36)\.\d+(?:\+[A-Za-z0-9.-]+)?", version):
        raise ValueError("Pinned observability charts are reviewed for Kubernetes 1.34 through 1.36")
    marker = client.get("configmap", access.MARKER, "-n", "kube-system", optional=True)
    if marker is None or marker.get("metadata", {}).get("labels", {}).get("app.kubernetes.io/managed-by") != access.OWNER:
        raise ValueError("Install the internal ingress with bootstrap-access.py first")
    issuer = client.get("clusterissuer", access.ISSUER, optional=True)
    if issuer is None or not any(c.get("type") == "Ready" and c.get("status") == "True" for c in issuer.get("status", {}).get("conditions", [])):
        raise ValueError("The private lab CA ClusterIssuer is missing or not Ready")
    traefik = client.get("deployment", "traefik", "-n", "traefik")
    if not any(arg.startswith("--providers.kubernetescrd") for c in traefik["spec"]["template"]["spec"]["containers"] for arg in c.get("args", [])):
        raise ValueError("Traefik lacks its Kubernetes CRD provider; re-apply bootstrap-access.py before adding basic-auth Middlewares")
    for name, ui in UIS.items():
        if ui["namespace"] not in (NAMESPACE, HEADLAMP_NAMESPACE) and client.get("service", ui["service"], "-n", ui["namespace"], optional=True) is None:
            raise ValueError(f"The {name} UI Service {ui['namespace']}/{ui['service']} is missing; enable it in its platform chart first")
    for volume in config["storage"].values():
        if client.get("storageclass", volume["storageClass"], optional=True) is None:
            raise ValueError(f"Storage class {volume['storageClass']} does not exist")
    database = config.get("database")
    if database and client.get("clusters.postgresql.cnpg.io", database["cluster"], "-n", database["namespace"], optional=True) is None:
        raise ValueError(f"CloudNativePG cluster {database['namespace']}/{database['cluster']} does not exist; install it with bootstrap-database.py first")
    for release in foundation.list_releases(client):
        for name, chart in CHARTS.items():
            if release.get("name") == chart["release"] or release.get("chart", "").startswith(name + "-"):
                if (release.get("name"), release.get("namespace"), release.get("chart")) != (chart["release"], chart["namespace"], f"{name}-{chart['version']}"):
                    raise ValueError(f"An existing {name} release differs from the pinned release, namespace or version")
    for manifest in manifests(config):
        namespace = manifest["metadata"].get("namespace")
        scope = ["-n", namespace] if namespace else []
        if manifest["kind"] in ("PodMonitor", "ServiceMonitor", "PrometheusRule", "Middleware", "Certificate") and not client.get(
                "crd", {"PodMonitor": "podmonitors.monitoring.coreos.com", "ServiceMonitor": "servicemonitors.monitoring.coreos.com",
                        "PrometheusRule": "prometheusrules.monitoring.coreos.com", "Middleware": "middlewares.traefik.io",
                        "Certificate": "certificates.cert-manager.io"}[manifest["kind"]], optional=True):
            continue
        owned(client.get(manifest["kind"].lower(), manifest["metadata"]["name"], *scope, optional=True))
    return version.removeprefix("v"), json.loads(marker["data"]["configuration"])["ingress"]["address"]


def apply(client, manifest):
    client.kubectl("apply", "--server-side", "--field-manager=" + OWNER, "-f", "-", input_value=json.dumps(manifest))


def headlamp_token(client, store):
    for _ in range(30):
        token = client.get("secret", HEADLAMP_ADMIN + "-token", "-n", HEADLAMP_NAMESPACE).get("data", {}).get("token")
        if token:
            store.write("headlamp-token", base64.b64decode(token).decode())
            return store.directory / "headlamp-token"
        time.sleep(2)
    raise ValueError("Kubernetes did not issue the Headlamp admin token")


def install(client, config, credentials_dir):
    kubernetes_version, address = preflight(client, config)
    store = Credentials(credentials_dir)
    credentials = load_credentials(store)
    settings = chart_values(config)
    with tempfile.TemporaryDirectory(prefix="flow-like-observability-") as temporary:
        directory = Path(temporary)
        for name, chart in CHARTS.items():
            foundation.fetch_chart(chart, directory / f"{name}.tgz")
            (directory / f"{name}.json").write_text(json.dumps(settings[name]))
            client.helm("template", chart["release"], str(directory / f"{name}.tgz"), "--namespace", chart["namespace"],
                        "--kube-version", kubernetes_version, "--values", str(directory / f"{name}.json"))
        for manifest in chart_prerequisites(credentials):
            apply(client, manifest)
        for name, chart in CHARTS.items():
            print(f"Installing {name} {chart['version']}...", flush=True)
            client.helm("upgrade", "--install", chart["release"], str(directory / f"{name}.tgz"), "--namespace", chart["namespace"],
                        "--values", str(directory / f"{name}.json"), "--wait", "--timeout", "15m")
        dashboards = fetch_dashboards(active_dashboards(config, credentials), directory)
        for manifest in chart_dependents(config, credentials, dashboards):
            apply(client, manifest)
        for name, ui in UIS.items():
            client.kubectl("wait", "--for=condition=Ready", f"certificate/{name}-ui", "-n", ui["namespace"], "--timeout=180s")
        if "proxmox" in features(config, credentials):
            client.kubectl("rollout", "status", f"deployment/{PVE_EXPORTER}", "-n", NAMESPACE, "--timeout=180s")
    token = headlamp_token(client, store)
    if "proxmox" in config and not credentials["proxmox"]:
        print("Proxmox monitoring is configured but skipped: no API token yet.")
        print(PVE_TOKEN_STEPS.format(directory=store.directory))
    print("Observability is installed. Add this client hosts line, then open the UIs:")
    print(address + " " + " ".join(config["hosts"].values()) + " # Flow-Like admin UIs")
    print(f"Grafana user {AUTH_USER}, password in {store.directory / 'grafana-admin-password'}; "
          f"Longhorn and Hubble basic auth user {AUTH_USER}, password in {store.directory / 'ui-basic-auth-password'}; "
          f"Headlamp token in {token}.")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--config", type=Path, required=True, help="Public observability inventory")
    parser.add_argument("--kubeconfig", type=Path)
    parser.add_argument("--credentials-dir", type=Path, help="Private 0700 directory for generated UI credentials")
    parser.add_argument("--apply", action="store_true")
    args = parser.parse_args(argv)
    try:
        config = read_config(args.config)
        if not args.apply:
            print(json.dumps(plan(config), indent=2))
            return 0
        if args.kubeconfig is None or not args.kubeconfig.is_file() or args.credentials_dir is None:
            raise ValueError("Apply requires an existing --kubeconfig and a private --credentials-dir")
        client = foundation.Client(SimpleNamespace(kubeconfig=args.kubeconfig.resolve(), context=config["context"], server=config["server"].rstrip("/")))
        install(client, config, args.credentials_dir)
        return 0
    except (ValueError, KeyError, TypeError, OSError, subprocess.CalledProcessError) as error:
        print("observability: " + str(error), file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
