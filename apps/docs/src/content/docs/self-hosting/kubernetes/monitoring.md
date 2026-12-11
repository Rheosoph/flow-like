---
title: Monitoring
description: Operate the Prometheus, Grafana, and Tempo resources in the Helm chart
sidebar:
  order: 35
---

Monitor clean execution capacity, queue retention and data-service health alongside
API request metrics. A ready API does not establish that an initialized execution
slot is available.

The chart enables Prometheus, Grafana and Tempo by default. Set
`monitoring.enabled=false` in your normal values file to disable them, or
`monitoring.tracing.enabled=false` to omit Tempo while keeping metrics.

## Access the monitoring services

Examples assume release and namespace `flow-like`.

| Service | Local access |
| --- | --- |
| Prometheus | `kubectl port-forward -n flow-like svc/flow-like-prometheus 9090:9090` |
| Grafana | `kubectl port-forward -n flow-like svc/flow-like-grafana 3000:80` |
| API metrics | `kubectl port-forward -n flow-like svc/flow-like-api 9091:9090` |
| Manager metrics | `kubectl port-forward -n flow-like svc/flow-like-execution-manager 9000:9000` |

Open Prometheus at `http://localhost:9090/targets` and verify expected targets.
API and manager metrics are available at `/metrics` on their forwarded ports.
Keep these endpoints private.

Grafana's admin user defaults to `admin`. Its password is stored in the
`flow-like-grafana` Secret under `admin-password`. Retrieve it through your
operator credential workflow; do not include it in shared logs or screenshots.

## Access the RustFS console

Set `rustfs.console.enabled: true` in your Helm values and upgrade the release.
The lab values enable it. The console listens on the Pod's loopback interface;
administrators reach it through an authenticated Kubernetes port-forward:

```bash
kubectl --context YOUR_CONTEXT -n flow-like port-forward --address 127.0.0.1 \
  pod/flow-like-rustfs-0 19001:9001
```

Keep the command running and open `http://127.0.0.1:19001/rustfs/console/`.
Restart the command after a RustFS Pod restart. Use the `RUSTFS_ROOT_USER` and
`RUSTFS_ROOT_PASSWORD` values from the Secret named by `rustfs.existingSecret`.
These are storage administrator credentials; Entra login applies to Flow-Like,
not this console. Retrieve them through your operator credential workflow.
The chart does not publish the console through a Service or Ingress.

## Execution-manager metrics

| Metric | Meaning |
| --- | --- |
| `executor_active_jobs` | Active requests held by the supervisor |
| `executor_capacity` | Configured active request capacity |
| `executor_warm_slots` | Clean initialized slots available |
| `executor_warm_target` | Configured warm reserve |
| `executor_warm_initializing` | Slots being prepared |
| `executor_warm_failures_total` | Failed preparations |
| `executor_warm_retiring` | Expired slots awaiting cleanup |
| `executor_assignment_seconds_sum`, `_count` | Time through run binding, gateway configuration and runner acknowledgement |

Assignment counters do not measure browser-to-first-node latency or provide
percentiles. Instrument representative end-to-end runs to establish start-time
p95/p99, queue wait and sustainable refill rate.

Investigate a falling reserve before increasing consumer concurrency. Check
runner scheduling, image availability, gVisor startup, gateway probes, CPU,
memory and Pod creation pressure. A healthy manager with an empty reserve refuses
new immediate work.

## Current scrape coverage

The built-in Prometheus discovers API metrics on the Service's `metrics` port,
the execution manager in `per_run` mode, the trusted executor pool, optional compiler, internal CockroachDB, Kubernetes
API/node/cAdvisor metrics and annotated Pods in the release namespace.

The manager scrape selects its release, component and Service port.

The API, the compiler and the tool executor count every request except the
`/health` probes in `http_requests_total` (labels `method`, `handler`,
`status_code`) and `http_request_duration_seconds`. `handler` is the route
template, such as `/api/v1/apps/{app_id}`, never the raw path. The compiler adds
`compilations_total` and `compilation_duration_seconds` with `status` set to
`success`, `failure` or `timeout`. The trusted executor pool adds
`flow_executions_total`, `flow_execution_duration_seconds` and
`executor_active_jobs`.

### External Prometheus Operator

A cluster-wide Prometheus Operator, such as the stack in
[Cluster observability and admin UIs](#cluster-observability-and-admin-uis),
scrapes the release with these values:

```yaml
monitoring:
  serviceMonitor:
    enabled: true
  prometheusRule:
    enabled: true
  prometheus:
    enabled: false
  grafana:
    enabled: false
networkPolicy:
  metricsScrapers:
    - namespaceSelector:
        matchLabels:
          kubernetes.io/metadata.name: monitoring
      podSelector:
        matchLabels:
          app.kubernetes.io/name: prometheus
```

`monitoring.serviceMonitor.enabled` renders one ServiceMonitor for each running
component: the API, the compiler, the execution manager, the tool executor and
the trusted executor pool. Each sets the same `job` label as the built-in scrape,
so the chart's rules and dashboards work against either Prometheus.
`monitoring.prometheusRule.enabled` renders the built-in recording and alerting
rules as a PrometheusRule. Entries in `monitoring.prometheusRule.rules` are added
as a `flow-like-custom` group. `networkPolicy.metricsScrapers` admits the listed
peers to the metrics listeners on ports 9090, 9000 and 8080.

`monitoring.prometheus.enabled: false` and `monitoring.grafana.enabled: false`
remove the chart's own Prometheus and Grafana. The dashboard ConfigMaps stay:
they carry the `grafana_dashboard: "1"` label and a `grafana_folder` annotation,
so an external Grafana sidecar loads them. Grafana cannot stay on without
Prometheus, because it reads only the bundled one.

The Operator CRDs must exist before you upgrade with these values. The
Prometheus instance must select ServiceMonitors and PrometheusRules from the
release namespace.

:::caution[Application backups]
The application backup allowlist names the bundled Prometheus and Grafana
ConfigMaps and Secret, and a backup fails on any name it cannot read. Before you
remove them, regenerate the allowlist from the new render with
`backup-application.py configure` and update the backup node. Then upgrade the
release straight away: until both steps are done, a backup fails.
:::

## Dashboard and alert boundaries

Grafana provisions Prometheus and, when enabled, Tempo data sources and
dashboards. Inspect their queries against the series present in your installation.
The trusted pool exhaustion alert uses `flow_executor_pool_available`. In
`per_run` mode, the warm reserve alert uses `executor_warm_slots` when the reserve
target is positive. API and manager availability alerts also detect missing
scrape targets, without requiring kube-state-metrics.

The chart does not deploy Redis exporter or kube-state-metrics. Rules requiring
their metrics need separately installed and scraped exporters.
`monitoring.alertmanager.enabled` configures a target without deploying
Alertmanager. Provide Alertmanager and its receivers explicitly before relying
on notification delivery.

Every dashboard ConfigMap carries the `grafana_dashboard: "1"` label and a
`grafana_folder: Flow-Like` annotation. A Grafana dashboard sidecar that searches
all namespaces loads them into a Flow-Like folder.

Track Redis memory, queue age, quarantined jobs and retained replay claims.
Bundled Redis uses `noeviction`; a full instance rejects writes rather than
silently discarding execution records.

## Persistence and tracing

```yaml
monitoring:
  prometheus:
    scrapeInterval: 15s
    evaluationInterval: 15s
    retention: 15d
    persistence:
      enabled: true
      size: 50Gi
  grafana:
    persistence:
      enabled: true
      size: 10Gi
  tracing:
    enabled: true
    retention: 72h
  tempo:
    persistence:
      enabled: false
      size: 10Gi
```

Tempo receives OTLP on ports 4317 and 4318. With persistence disabled, traces
are lost when its Pod is replaced. Size monitoring storage and retention
independently of application object storage.

## Cluster observability and admin UIs

The chart's monitoring covers the Flow-Like release. On the NixOS lab,
[`bootstrap-observability.py`](/self-hosting/kubernetes/scripts/#bootstrap-observabilitypy)
adds cluster-wide monitoring, logs and administration UIs. It installs:

| Component | Namespace | Purpose |
| --- | --- | --- |
| kube-prometheus-stack | `monitoring` | Prometheus, Alertmanager, Grafana, kube-state-metrics, node-exporter and the default Kubernetes dashboards and alerts |
| Loki (single binary) | `monitoring` | Log storage with a configurable retention |
| Alloy (DaemonSet) | `monitoring` | Ships Pod logs and each node's systemd journal to Loki |
| Headlamp | `headlamp` | Kubernetes administration UI |

It also publishes Longhorn's UI and the Hubble UI, which come from the platform
charts. Every UI gets a certificate from the lab CA and an Ingress on the
internal Traefik address:

| UI | Sign-in |
| --- | --- |
| Grafana | Grafana user `admin`, password generated by the helper |
| Headlamp | Service-account token written by the helper |
| Longhorn | Traefik basic authentication |
| Hubble | Traefik basic authentication |

Longhorn and Hubble have no sign-in of their own. Traefik's basic-auth
Middleware requires its Kubernetes CRD provider, which
[`bootstrap-access.py`](/self-hosting/kubernetes/scripts/#bootstrap-accesspy)
enables. The Headlamp Pod's own service account has no cluster role. The
`headlamp-admin` service account behind the login token is bound to
`cluster-admin`, so store the token like an administrator kubeconfig.

Grafana has Prometheus, Alertmanager and Loki data sources. It loads the
Flow-Like dashboards from the release namespace. Prometheus also scrapes Traefik,
the Cilium operator and the Longhorn manager. A NetworkPolicy in
`longhorn-system` admits Prometheus to the manager's metrics port.

Two optional sections of the configuration add more:

- `database` names the CloudNativePG cluster from
  [`bootstrap-database.py`](/self-hosting/kubernetes/scripts/#bootstrap-databasepy).
  Prometheus scrapes its instances on port 9187 and the operator in
  `cnpg-system`. A `<cluster>-metrics` NetworkPolicy admits only Prometheus to the
  instances' metrics port. The CloudNativePG dashboard goes into the Grafana
  folder `Platform`.
- `proxmox` names the Proxmox VE host (`host`, the name in its API certificate)
  and the IP address the cluster reaches it on (`address`). The helper runs
  prometheus-pve-exporter with a read-only `PVEAuditor` API token. The Pod maps
  the hostname to the address, so TLS still checks the certificate against the
  Proxmox CA. Host, VM and storage views come from the "Proxmox via Prometheus"
  dashboard in `Platform`. The helper cannot create the token: until you save
  it, an apply installs everything else and prints the `pveum` commands.

The `lab-operations` PrometheusRule adds these alerts:

| Alert | Fires when |
| --- | --- |
| `BackupUnitFailed` | A `flow-like-*-backup` or `-backup-check` systemd service is in the failed state |
| `BackupOverdue` | A backup timer last ran more than 26 hours ago |
| `LonghornVolumeDegraded`, `LonghornVolumeFaulted` | A Longhorn volume loses replicas or becomes unusable |
| `LonghornDiskFilling` | A Longhorn disk is more than 80% used |
| `IngressCertificateExpiring` | A certificate served by Traefik expires within 14 days |
| `PostgresInstanceDown`, `PostgresMetricsMissing` | An instance stops answering its exporter, or no instance reports at all (with `database`) |
| `PostgresConnectionsHigh` | An instance uses more than 80% of `max_connections` |
| `PostgresTransactionIdAgeHigh` | The oldest transaction ID is more than 300 million transactions old, so autovacuum is falling behind |
| `ProxmoxScrapeFailing` | The exporter cannot read the Proxmox API, for example with a revoked token (with `proxmox`) |
| `ProxmoxHostMemoryHigh`, `ProxmoxStorageFilling` | The host uses more than 92% of its memory, or a storage is more than 85% full |

node-exporter reads systemd unit state over the host's D-Bus socket, limited to
`flow-like-*` units. Search a failed backup's journal in Grafana Explore with
`{job="node-journal", unit="flow-like-application-backup.service"}`.

Known limits:

- Alertmanager starts with no receiver. Alerts appear in Grafana and
  Alertmanager, but nothing is sent until you configure a receiver.
- K3s runs the controller manager, scheduler and etcd without separate metrics
  listeners, so their scrapes and rules are disabled.
- Logs from `execution-sandbox` Pods are not collected, because they can contain
  tenant flow data.
- The plan's `applicationValues` turn off the chart's own Prometheus and Grafana.
  With application backups, follow the order in
  [External Prometheus Operator](#external-prometheus-operator).

## Troubleshoot a missing signal

```bash
kubectl logs deployment/flow-like-prometheus -n flow-like --tail=100
kubectl logs deployment/flow-like-grafana -n flow-like --tail=100
kubectl logs deployment/flow-like-execution-manager -n flow-like --tail=100
kubectl get endpointslice -n flow-like
kubectl get networkpolicy -n flow-like
```

First confirm that the endpoint emits the metric, then check Service port
selection, discovery labels and network access from the scraper. For missing
traces, verify Tempo readiness and the workload's configured OTLP endpoint.
