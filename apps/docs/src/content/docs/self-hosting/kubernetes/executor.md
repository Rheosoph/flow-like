---
title: Executor
description: Configure single-use gVisor Pods, warm capacity and the Rust execution manager
sidebar:
  order: 70
---

The Rust execution manager assigns each run to a preinitialized gVisor runner
Pod. A separate gateway Pod enforces that run's network permissions. By default
the runner is single-use: it is destroyed after its run and the manager prepares
a replacement in the background. With
[shared slots](#shared-slots), one runner Pod serves several runs of the same
app at once.

The default configuration uses `execution.isolationMode=per_run`. Both
interactive HTTP dispatch and the Redis queue bridge use this manager. The chart
rejects the legacy Kubernetes Job backend for isolated execution.

## Follow one execution

1. The manager creates a runner NetworkPolicy and its paired gateway policy
   before creating either Pod.
2. The gateway starts with no execution grant. The runner checks its gateway
   connection and prohibited cluster/node/metadata endpoints, initializes the
   trusted Rust catalog and JWT verification key, then waits for input.
3. Admission removes a ready slot and atomically claims the run in Redis with
   `SET NX EX`. An existing claim prevents another manager replica from
   assigning the same run.
4. The manager binds both Pods to the run and deadline, checks cancellation
   markers, configures the gateway once and sends a signed dispatch. A shared
   slot outlives its runs, so its Pods are not bound to each run; the Redis
   claim names the slot instead.
5. The runtime verifies the dispatch before fetching executable artifacts.
   It executes once and streams bounded events and terminal acknowledgement.
6. The manager returns the result, then confirms runner termination, removes
   the Pod pair and only then removes the restrictive policies. The run's
   capacity stays reserved until that cleanup finishes.

The slot adapter shares the runner's sandbox. Its HTTP server is a transport
adapter; cancellation, deadlines and egress are enforced externally. With
`runsPerSlot: 1` no sandbox is reused across tenants or executions. Shared slots
reuse a sandbox only for runs of one app.

## Capacity and warm reserve

| Helm value | Default | Effect |
| --- | ---: | --- |
| `executionManager.replicaCount` | 1 | Independent manager partitions |
| `executionManager.maxConcurrentExecutions` | 10 | Active runs per manager, and so its runner Pods; size to node memory |
| `executionManager.warmPoolSize` | 2 | Additional clean slots per manager |
| `executionManager.warmPoolCreationConcurrency` | 2 | Concurrent preparation per manager |
| `executionManager.warmPoolMaxAgeSeconds` | 600 | Unassigned slot lifetime |
| `executionManager.admissionWaitSeconds` | 10 | Time a run may wait for capacity and a ready slot |
| `executionManager.workerThreads` | 2 | Async supervisor workers |
| `executionManager.sandbox.runsPerSlot` | 1 | Concurrent runs of one app per runner Pod |
| `executionManager.sandbox.runMemoryMb` | 512 | Private memory per run in a shared slot |
| `executionManager.sandbox.slotMemoryMb` | 0 | Memory of a shared slot's Pod; 0 means every run's full budget |
| `executionManager.sandbox.cpuTarget` | 0.85 | Share of a shared slot's CPU limit its runs may be expected to use together |
| `executionManager.sandbox.lanceIoThreads` | 16 | Ranges a run of a shared slot reads from the object store at once; 0 keeps Lance's 64 |
| `executionManager.sandbox.affinity` | `{}` | Affinity of runner and gateway Pods |
| `executionManager.nodePressureCpu` | 0.85 | Node CPU use at which no slot is started beyond the warm reserve; 0 turns it off |
| `executionManager.queueBridge.replicaCount` | 1 | Background dispatch consumers |
| `executionManager.queueBridge.concurrency` | 0 | Outstanding jobs per consumer; 0 matches the managers' total capacity |

`maxConcurrentExecutions` is the bound on runner Pods. Each run is its own
Pod with `runsPerSlot: 1`, or a seat in a slot Pod above it. Every runner Pod
requests its full memory. The manager checks node CPU before it starts a slot,
but it does not check node memory. Set the value to what the nodes' free memory
holds: free memory divided by the slot memory plus 32 MiB for the gateway,
times `runsPerSlot`. Higher values leave slot Pods Pending, and the runs waiting
for them get 503 once `admissionWaitSeconds` ends. The value also sizes the
manager's open requests (capacity plus 32) and the queue bridge's concurrency.
The default of 10 fits single-run Pods on a small cluster. Shared slots need
more: three 6.5 GiB nodes and one 11 GiB node, with 1.5 GiB slots of 8 runs,
hold 64.

Set runner CPU, memory and temporary storage under `executionManager.sandbox`.
The default runner requests 1 GiB of memory, has a one-CPU limit and a 256 MiB
memory-backed temporary volume. Include the separate gateway and gVisor overhead
in node sizing.

An idle runner costs its node about 70 MiB. `kubectl top` shows about 820 MiB
because gVisor also counts the executor binary's file pages. Each node keeps
those pages once in its page cache, and every runner on the node shares them.
A runner limited to 384 MiB still starts and can allocate 100 MB; one limited
to 256 MiB cannot.

## Shared slots

Set `executionManager.sandbox.runsPerSlot` above 1 to run that many runs of one
app in one runner Pod:

```yaml
executionManager:
  maxConcurrentExecutions: 8
  sandbox:
    cpus: 2            # shared by the slot's runs
    runsPerSlot: 4
    runMemoryMb: 512   # most one run may use, /tmp excluded
    slotMemoryMb: 1280 # what the four runs share
    tmpMb: 128         # /tmp per run, counted in the slot's memory
```

Without `slotMemoryMb` the runner Pod requests `256 + runsPerSlot × runMemoryMb`,
enough for every run at its full budget with an empty `/tmp`. A lower value
overcommits: runs rarely
peak together, and when they do, the adapter stops the largest one. In this
example four runs share 1280 MiB instead of 4 GiB in four Pods. The runs also
share the Pod's CPU limit, which suits runs that mostly wait for HTTP calls.
The Pod requests 50m of CPU per run, at least 100m.

Each slot prepares executors for the runs waiting plus two spares. Preparing one
takes about 0.2 seconds of CPU, so a burst larger than the spares waits that long.

**Admission by cost.** `runsPerSlot` is the most runs a slot takes; how many it
actually seats depends on what the runs use. The adapter measures each run's CPU
time, across its whole process tree, and its peak private memory. The manager
learns from them what a run of each board and event costs: average cores and
peak memory. It seats a run in a slot only while the estimates of the slot's
runs, or what they use now if that is more, still fit `cpus × cpuTarget` and
the slot's memory without the 256 MiB base. Of the slots that fit, it picks the
busiest, so runs consolidate into fewer Pods.

A board without history starts from its app's average after three runs of the
app, then from the average of all runs after ten, and pays a margin of 50 %
that shrinks with each of its own runs. With nothing learned yet, a run costs
an even share of the slot, so packing starts exactly as `runsPerSlot`
configures. Newer runs always weigh at least a fifth, so a changed board is
relearned within a few runs. The history is kept in memory per manager replica
for up to 4096 boards and starts over when the manager restarts.

Waiting runs ask for as many slots as their app's estimated cost fills. With
`nodePressureCpu` above 0, the manager reads node CPU use from metrics-server
every 15 seconds; the chart grants it a read-only ClusterRole for nodes and node
metrics. While every node that matches the sandbox node selector and
tolerations is above the threshold, it starts no slot beyond `warmPoolSize`:
waiting runs wait for a seat instead of slowing every run on a busy node. New
runner Pods prefer the nodes with the most CPU left, next to the affinity you
set. Without metrics-server, or when the ClusterRole is missing, the manager
logs one warning and starts slots without regard to node CPU.

The manager exports `executor_slot_cpu_load`, `executor_slot_memory_load_bytes`,
`executor_cost_boards` and `executor_node_pressure`. Runners older than the
manager report memory only; their runs are seated by memory and the even share.

**Isolation.** Each run gets its own user, process, mount, IPC, host name and
network namespaces inside the gVisor sandbox. It sees only its own processes,
its own `/tmp` and a loopback network. Its only way out is a socket to the slot
adapter, which forwards the run's connections to the gateway under that run's
own grant. Runs of different apps never share a slot. Runs of one app share the
sandbox kernel, CPU limit and memory limit.

**Memory.** gVisor cannot enforce a memory limit per run, so the adapter checks
each run's private memory every 500 ms. For the whole Pod it reads gVisor's
anonymous memory, which includes every run's `/tmp` and excludes the shared
file pages, and keeps 192 MiB of the Pod's limit for the sandbox kernel and those
pages:

| Situation | Effect | The run's error |
| --- | --- | --- |
| A run uses more than `runMemoryMb` | That run is stopped | It used N MiB, above the per-run limit |
| The Pod comes within 5 % (at least 64 MiB) of its limit | The run using the most memory is stopped | It was stopped to protect the other runs |
| A run allocates faster than the check | Kubernetes kills the Pod and all its runs | Every run names the run that used the most memory at the last check |

The manager logs that last case as `Execution sandbox ran out of memory`, with
the run and board that most likely caused it. If boards regularly need more
memory, raise `runMemoryMb` or `slotMemoryMb`, or set `runsPerSlot: 1` so every
run gets its own Pod limit. Each executor also sizes its Lance caches to its
budget: an eighth for indexes and a sixteenth for metadata.

**Lifecycle.** A slot takes runs for `warmPoolMaxAgeSeconds` minus 30 seconds
after its creation, so that each run can still finish within the Pod's lifetime.
A slot without runs is removed after 60 seconds. `warmPoolSize` counts clean
slots that no app has used yet. Cancelling a run stops only that run. If the
manager cannot reach the slot, it ends the whole slot instead and logs the
cancelled run.

Shared slots need gVisor: the adapter creates the namespaces without privileges,
which the runtime's default seccomp profile blocks elsewhere.

**Egress.** Each run reaches the network only through the slot's gateway, one
connection or tunnel per request. Clients keep idle tunnels pooled until the
gateway closes them after 30 idle seconds, so a slot's gateway holds up to 32
connections per run (at least 64, at most 1024), and a single run up to 64. A
full gateway answers a new tunnel with 503, which object store clients retry.
Object store clients offer HTTP/2, so against an endpoint that speaks it, such
as Traefik or Cloudflare, a run's concurrent requests share one tunnel; AWS S3
and plain-HTTP endpoints stay on HTTP/1.1 with one connection per request.
In shared slots, Lance reads at most `sandbox.lanceIoThreads` ranges at once
per run (16) instead of its cloud default of 64. Over HTTP/1.1, 32 or more
use up a run's gateway connections under load; behind an HTTP/2 endpoint even
64 stays at a few connections per run.

Each gateway requests 32 MiB and is limited to 128 MiB plus 1 MiB per 8
connections it may hold. Set kubelet
`podPidsLimit` on execution nodes to bound process creation; the chart relies on
that node setting for its portable PID limit. Pin
`executionManager.image.digest` and `executionManager.sandbox.image`;
`scripts/resolve-images.py` reads both from the published packages.

Configured concurrency is approximately manager replicas multiplied by the active
limit. Sustainable throughput also depends on run duration and preparation rate:
100 executions per second with a 60-second average duration require about 6,000
concurrent executions. Adding replicas cannot compensate for exhausted nodes.

When no clean slot is ready, a run waits up to `admissionWaitSeconds` for
capacity, then again up to that long for a slot. Waiting runs count as demand:
the manager starts slots for them beyond `warmPoolSize`, up to 32 at once, so a
burst larger than the reserve costs one slot start instead of a refusal. With
shared slots it starts as many slots as the waiting runs of each app fill at
their estimated cost, rounded up per app. Slots started beyond `warmPoolSize` that no run has used
after 60 seconds are removed. A runner and its gateway Pod start together, and a
cold slot is ready after roughly one Pod start. `executor_waiting_runs` reports
runs waiting for a slot.

A run still without capacity at the deadline returns HTTP 429 with
`X-Execution-Admitted: false` before streaming headers are sent; the API answers
503 with the code `EXECUTION_CAPACITY_EXHAUSTED` and releases the run's
reservation. Queue bridges retry that explicitly unstarted work within its
original queue-age budget. Accepted work retains its deadline and admission slot
if the requesting client disconnects.

## Latency and long runs

Warm initialization removes process creation from the admission path. The Rust
manager reuses asynchronous network connections and binds the two Pods in
parallel. Kubernetes API requests, Redis claims, credential issuance and artifact
preparation still contribute to start time. No few-millisecond start guarantee
has been measured.

`executor.timeout` defaults to one hour. Separate startup, terminal and cleanup
allowances cover supervision, and Pod deadlines remain in force if a manager
disappears. Graceful manager shutdown stops new admission and allows accepted
executions to drain.

The default RustFS session request is two hours. Actual credential expiry must
cover queue wait, execution and the supervisor allowances. See
[Configuration](/self-hosting/kubernetes/configuration/#time-budgets) before
changing either the workflow or credential limits.

## Cancellation and replay protection

Cancellation writes a shared ConfigMap marker before looking up assigned Pods:
single-use Pods by their run label, shared slots through the run's Redis claim.
The manager shortens Pod deadlines and waits for kubelet-reported termination.
It does not equate forced deletion of a Pod API object with a stopped sandbox.
If a node or API partition prevents confirmation, cancellation reports failure
and admission closes.

Redis claims survive manager replacement and expire after 24 hours plus the
execution and supervisor allowances. A lost claim reply is not retried. Retain
Redis data across upgrades; restoring a snapshot can remove claims for work that
already ran. External side effects still require application-level idempotency.

Claims use `exec:claims:v1:<namespace>:<release>:<sha256-run-id>` and contain only
a slot identifier. The manager checks Redis before becoming ready and uses
two-second connection/command timeouts. TLS validates the certificate chain and
hostname; connection-URL query overrides that could weaken these checks are
rejected. See [Security](/self-hosting/kubernetes/security/#object-store-and-service-credentials)
for a dedicated Redis ACL.

Budget Redis for retained claims as well as queues: 1,000 executions per second
creates at least 86.4 million claim keys over 24 hours. Bundled Redis fsyncs AOF
every second, so a crash can lose recent claims. Reconcile accepted work before
resuming dispatch after Redis data loss or restoration.

The `exec:jobs:v3` queue retains accepted delivery until trusted terminal
confirmation. Ambiguous delivery and expired queue items are quarantined for
reconciliation. Do not replay them solely because the client lost its connection.

## Runtime settlement

A cloud run holds its runtime allowance against the payer's budget until it
settles. The run reports its measured runtime with its final progress update.
If that fails, it retries for 45 seconds and also leaves a receipt in object
storage. Callbacks to the API have their own small connection budget in the
gateway, so data reads cannot crowd them out.

The manager also reports each finished run's runtime straight to the API, 10
seconds after the run ends. It authenticates with the manager token, and the
`api-access` network policy admits it. Whichever report arrives first settles
the run; later ones change nothing. The API's recovery pass settles any run
that is left without a report:

- A realtime run that never started releases its reservation after 10 minutes.
- A run that started settles from its run record once the record shows an end.
- A run without either keeps its full allowance until the period ends.

## Inspect execution

```bash
kubectl get pods -n flow-like -l app.kubernetes.io/component=execution-sandbox -o wide
kubectl get pods -n flow-like -l app.kubernetes.io/component=execution-egress -o wide
kubectl logs deployment/flow-like-execution-manager -n flow-like --tail=100
kubectl logs deployment/flow-like-queue-bridge -n flow-like --tail=100
kubectl port-forward service/flow-like-execution-manager 9000:9000 -n flow-like
```

Manager `/ready` reports supervisor availability. Inspect `/metrics` to establish
whether warm capacity is actually available. Runtime dispatch and cancellation
endpoints require the manager token and should remain private.

`executor_warm_slots` reports the ready reserve; metrics also show active jobs,
admission capacity, slot preparation/retirement and assignment durations. Measure
queue-to-first-node p50/p95/p99, completion throughput and slot replacement rate
on the actual cluster, including cancellation and hour-long executions. Raising
the reserve or preparation concurrency also increases Kubernetes API, CNI and
node load.

For local protocol and controller tests, run from the repository root:

```sh
cargo test --locked -p flow-like-execution-manager
```

The suite uses fake APIs, Redis wire fixtures and harmless child processes for
admission, cancellation, replay, transport and cleanup. It does not replace live
gVisor, Cilium, storage or load qualification.

## Bot tools

Bot tool calls, such as file reads, document parsing or running code, are short
and frequent, so they do not get single-use Pods. Set `toolExecutor.enabled=true`
to run them on a shared, autoscaled Deployment. Without it, bots in `per_run` mode
answer every tool call with "The configured executor does not support bot tools".

```yaml
toolExecutor:
  enabled: true
  maxConcurrentJobs: 4
  autoscaling: {minReplicas: 1, maxReplicas: 4, targetCPUUtilization: 70}
```

The tool executor runs the image from `executionManager.sandbox.image` under the
`runtimeClass.name` runtime (gVisor) and uses the execution node placement from
`executionManager.sandbox`. The API sends tool calls to it through `EXECUTOR_TOOL_URL`.

| Boundary | Enforcement |
|---|---|
| Who can call it | Ingress from API Pods only |
| What one call may touch | A token bound to the job text, owner, bot, turn and workspace, plus storage credentials scoped to the apps the bot may use |
| Code | Runs inside the WASIX sandbox, with no network unless the call names hosts |
| Network | The API, the object gateway, public HTTPS and `networkPolicy.executionGatewayExtraEgress`. Cilium denies node, Kubernetes API and metadata addresses |

Calls from different bots share one process. That's acceptable for code, because
it runs inside WASIX, but native document parsers and connectors run in the
process itself. If one tenant must never share memory with another, keep
`toolExecutor.enabled=false`.

An idle Pod holds about 820 MiB, so the HorizontalPodAutoscaler scales on CPU
only. A Pod at `maxConcurrentJobs` returns HTTP 429, and the bot reports that
the executor is busy.

## Trusted local workflows

`execution.isolationMode=trusted_shared` with
`execution.asyncBackend=http` enables the existing reusable executor pool.
Configure its replicas and bounded concurrency under `executorPool`. It shares
a process between executions and does not meet the multi-tenant isolation
requirement.

The source entry points are
`apps/backend/execution-manager/src/kubernetes/`,
`apps/backend/kubernetes/executor/src/main.rs` and
`packages/executor/`. The Kubernetes runner uses `/app/execution-slot` to
deliver one `--once warm` dispatch to the Rust executor.
