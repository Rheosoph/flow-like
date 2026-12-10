---
title: Scripts
description: Current behavior and limitations of the Kubernetes helper scripts
sidebar:
  order: 80
---

Run Kubernetes helpers from `apps/backend/kubernetes/`. Configuration generation,
image publication and deployment are separate steps so their results can be
reviewed before cluster changes.

| Script | Current behavior |
| --- | --- |
| `nixos.py` | Create and validate a site inventory, then render a separate NixOS configuration bundle |
| `machines.py` | Render a Proxmox OpenTofu workspace, inspect fresh machines, or explicitly install one selected managed-disk node |
| `update-nixos.py` | Build and review one installed node, then activate with a five-minute rollback timer and cluster health checks |
| `bootstrap-platform.py` | Plan or apply the pinned Cilium, Kyverno and Longhorn foundation to an explicitly selected NixOS cluster |
| `verify-foundation.py` | Exercise gVisor and Longhorn persistence, verify a node reboot, and clean up its recorded test resources |
| `bootstrap-access.py` | Plan or install internal MetalLB ingress, Traefik, DNS overrides and optional private-CA certificates |
| `bootstrap-database.py` | Plan or provision a separate CloudNativePG PostgreSQL cluster inside Kubernetes |
| `prepare-application.py` | Combine Entra, access and PostgreSQL settings into a private application configuration, preserving credentials on repeat runs |
| `prepare-workstation.py` | Generate a review package for workstation hostname mappings and certificate trust |
| `bootstrap-admin.py` | Review and grant the first administrator role to one existing account in the managed PostgreSQL database |
| `catalog-models.py` | Prepare Azure model catalog requests from definitions and a complete catalog snapshot; no network calls or writes to the API |
| `backup-control-plane.py` | Prepare server-side credentials, initialize encrypted backups and verify a recovery archive without resetting etcd |
| `backup-application.py` | Derive a public allowlist, stream a hot or cold application backup and rehearse recovery in an isolated namespace |
| `setup-config.sh` / `setup-config.py` | Generate private Secrets and matching values locally |
| `resolve-images.py` | Pin the published images of one tag to digests through the registry API |
| `build-images.sh` | Build the application images and record image values; optionally push |
| `load-images.py` | Verify OCI image exports and load their exact digests onto selected K3s workers over verified SSH |
| `bundle-images.py` | Prepare a new portable OCI recovery bundle locally or stream it to a configured backup host |
| `deploy.sh` | Lint, render, check Cilium, deploy and wait for workloads and Jobs |
| `check-cilium.py` | Read the installed Cilium configuration and rollout status |
| `k3d-setup.sh` | Explicit trusted-mode local setup, rebuild, status or deletion |
| `dev-bootstrap.sh` | Forward to configuration generation |
| `dev.sh` | Forward to the k3d workflow |
| `migrate-db.sh` | Legacy development schema-push helper; prefer the Helm migration Job |

## catalog-models.py

Export the complete model catalog through authenticated `POST /api/v1/bit`,
using `bit_types: ["Llm", "Vlm", "SystemOne", "ImageGeneration"]` and
successive pages of 100.
Keep the combined JSON array in a private file. Define each intended model with
`deployment`, `name`, `type`, `api_surface`, `context_length` and `tier`:

```json
[{"deployment":"company-chat","name":"Company chat","type":"Llm","api_surface":"Responses","context_length":128000,"tier":"FREE","icon":"https://cdn.example.com/company-chat.webp"}]
```

`context_length` is the model's total context window per request, as Azure
lists it for the deployed model version (input and output together). Bots size
their memory, history and tool-result budgets from it. A value far below the
real window makes them summarize on almost every turn and cut tool results
short, so do not use it as a cost limit. Optional `icon` is an https image URL
that the model picker and catalog show.

```bash
python3 scripts/catalog-models.py --definitions /private/models.json \
  --catalog /private/catalog.json --namespace company-azure-resource \
  --hub api.example.com --output /private/catalog-plan.json
```

This command creates a new plan file and refuses to replace an existing file.
It keeps matching deployments and stops on conflicting or duplicate entries.
Credentials and resource endpoints stay in the API's Secret. `FREE` is a
Flow-Like access tier; Azure still charges for provider usage. Classification
fields use the schema's zero defaults without claiming benchmark results.

Optional `pricing` contains nonnegative integer
`input_micro_usd_per_million_tokens`, `output_micro_usd_per_million_tokens` and
`request_micro_usd` rates. These are the rates Flow-Like meters, so review them
before import. `pricing_reference` records the deployment, region, sources,
verification date and billing caveats. Its displayed rates must match `pricing`.
Variable-price routers must omit the fixed tariff; an unlisted price does not
mean free usage.

Image deployments use `"type": "ImageGeneration"` with `deployment`, `name`,
`flavor`, `tier` and the required `pricing` of that flavor, and no
`api_surface` or `context_length`. `flavor` is `openai`, `mai` or `bfl`; `bfl`
also needs `route`, and `mai` and `bfl` accept `max_pixels`. See
[Azure image flavors](/self-hosting/docker-compose/configuration/#azure-image-flavors)
for the price units and limits:

```json
[{"deployment":"FLUX.2-pro","name":"FLUX.2 [pro]","type":"ImageGeneration","flavor":"bfl","route":"flux-2-pro","tier":"PRO","pricing":{"request_micro_usd":30000,"additional_megapixel_micro_usd":15000}}]
```

A listed `pricing_reference` for an image shows one amount as
`{"kind":"image","perImage":0.03}`. Token-metered images vary with size and
quality, so their reference may use the `variable` status next to the fixed
token rates.

`azure-models.example.json` contains six definitions checked on 7 December 2026
for EU Data Zone Standard deployments in Sweden Central. Change deployment
names and recheck rates before using them elsewhere. Their context windows
come from Microsoft's model tables and catalog pages: 1,050,000 tokens for the
GPT-6.x models, 32,768 for Decision 1.1, 128,000 for Mistral Large 4,
1,000,000 for DeepSeek V4 Flash and 200,000 for the router, whose smallest
underlying model sets that limit. GPT-6.2 Sol, GPT-6.1 Terra
and Mistral Large 4 include published Artificial Analysis v5.0.2 ratings with
their reasoning settings. Decision 1.1 uses an explicitly labeled editorial
estimate. The April DeepSeek deployment has no current comparable index, and a
router has no fixed model score. Those entries explain the missing rating
instead of substituting a different model's result.

Optional `model_evaluation` carries a stable `slug`, model/creator names and
benchmark metadata. The helper also sets `model_slug`. Evidence participates in
the content identity, so changing it creates a different plan. The API image
must include model-evaluation persistence before importing these definitions.
After import, read the Bit back through the normal catalog and verify its joined
evaluation as well as its pricing.

The plan does not import models. Before applying its requests, refresh the full
catalog and stop on drift. The admin `PUT /api/v1/admin/bit/{id}` route is an
upsert without an atomic create-only condition. Use an absent random route ID
only for a missing deployment; never submit an existing model for replacement.
The response is SSE: require exactly one complete `done` event, reject any
`error` event or truncated stream, and save the server-assigned Bit ID. The
module's `upsert_result` helper validates this response against the planned
configuration. On an uncertain result, reconcile the catalog and receipt before
retrying. Use the stable content identity to locate a prior insert in the catalog;
a repeated write with evaluation metadata can return a conflict after the first
write succeeded.

A Bit import may include `model_evaluation` when its `slug` exactly matches
`model_slug`. The API saves the Bit and new shared model metadata in one database
transaction. It accepts identical existing metadata and rejects conflicts, so an
import cannot silently replace ratings used by other Bits. Change shared ratings
through explicit model administration. Release dates accept `YYYY-MM-DD` or
RFC3339; evaluation and pricing values must be bounded JSON objects. Omitting
`model_evaluation` preserves the previous import behavior.

English metadata uses a separate `PUT /api/v1/admin/bit/{returned-id}/en`.
Check it is absent before the first write to your newly created record. Existing
model metadata stays unchanged, including on retries. Serialize catalog imports
with other administrators because the API does not provide a conditional
metadata create. Review the [Azure image and connection prerequisites](/self-hosting/kubernetes/configuration/#azure-hosted-model-bits)
before executing model smoke tests.

For a scripted import, use the operator's own short-lived PAT and verify its
account ID and catalog permission through `GET /api/v1/user/info`. Read the PAT
from an owner-only file into memory. Keep it out of command arguments, output
and plan files. Use the configured HTTPS origin with its CA and hostname checks;
do not follow redirects with the credential. Bound each request, response size
and total operation time.

Record the reviewed API and executor image digests, successful provider tests,
API-only Secret reference and current catalog fingerprint before writes. Verify
those deployment identities and health again before model calls. Write and
flush an intent journal before each catalog or metadata request, then retain
the returned ID and verification result. Refuse to restart an operation with an
unfinished journal. A timeout can leave a completed server-side insert, so
reconcile its identity and creation time before deciding what remains to do.
Never delete or replace another model as automatic rollback.

Use only a fixed synthetic prompt for qualification, with one controller request
per selected model. Count any provider-adapter and HTTP-client retries separately
when bounding upstream requests. A single qualification request can produce more
than one upstream attempt; inspect the deployed versions' retry policies and
retain the returned usage instead of assuming those counts are equal.
For Responses, ask for the digit `4` from `2 + 2`, set a small
output budget and require terminal `completed` status. Read REST text from
`output[].content[]` entries of type `output_text`. The SDK's top-level
`output_text` convenience property is not the REST contract. For SystemOne,
submit one typed choice question and validate its answer keys, choice and
probability distribution. Azure may return its underlying model name instead
of the deployment alias; compare it with the resource's observed deployment
metadata. For Chat Completions, require one assistant text choice containing
`4`, a `stop` finish reason, and no tool calls or refusal. The public helper's
`smoke_result` validates these synthetic cases.

Model-router reports the model selected for each request. Its response name can
change between calls. For that deployment, the helper's explicit
`routed_model=True` policy accepts a bounded model identifier and records it;
fixed-model checks still require an exact allowed name. This policy supports
Chat Completions and requires an empty allowed-name list. It does not configure
Azure routing or establish the price of the selected model. See Microsoft's
[model-router response fields](https://learn.microsoft.com/en-us/azure/foundry/openai/concepts/model-router-reference#response-fields).

Keep numeric usage, HTTP status and validation outcomes in the receipt, without
provider response bodies or credentials. Revoke the temporary PAT after the
operator completes qualification.

## nixos.py

```bash
python3 scripts/nixos.py init --profile single --hardware-profile generic \
  --storage-mode managed --output /absolute/path/site.json
python3 scripts/nixos.py validate --config /absolute/path/site.json
python3 scripts/nixos.py render --config /absolute/path/site.json \
  --hardware-dir /absolute/path/hardware --output /absolute/path/nixos-bundle
```

`init` writes an example inventory. Use `single` for the first node, or `ha-lab`
for three combined control-plane, worker and storage nodes plus a separate backup
host. Fill in the site's network and public SSH keys. Managed storage requires
whole-disk `/dev/disk/by-id/` paths and omits filesystem UUIDs; the explicit
installation creates the filesystems. `--storage-mode existing`, the compatibility
default, instead requires prepared root, EFI and data UUIDs.

The default hardware profile is `generic`. Supply a reviewed `<node-name>.nix`
hardware capture for each generic node in `--hardware-dir`. Use
`--hardware-profile proxmox` for the supplied QEMU profile and guest agent.
The Proxmox managed example uses the `drive-scsi0` and `drive-scsi1` by-id paths.
Installation separately verifies the configured `<node-name>-os` and
`<node-name>-data` serials; the serial is not part of those observed device paths.

`render` validates the inventory and writes a self-contained flake bundle for
the named hosts. It performs no SSH, disk-formatting or installation operations.
Use `--installer-only` to render boot-media inputs before capturing generic
hardware; the inventory must still contain valid network, key and disk fields.
The flake exposes `packages.x86_64-linux.installer-<node-name>`, a per-node ISO
with static networking and public-key SSH. Building it requires an x86_64 Linux
builder. It contains no cluster token and performs no automatic installation.
Keep its output outside the checkout and keep runtime credentials outside the
bundle. The NixOS modules read the join token from a root-owned runtime file.
The backup host profile supplies a data mount and backup tools. Optional
`controlPlaneBackup` settings select an SFTP, S3 or Azure repository and source-node
timer described under [control-plane backup](#backup-control-planepy).
Optional `applicationBackup` settings add a separate repository and, with an
embedded allowlist, a nightly hot timer for the
[application backup helper](#backup-applicationpy). Independent exports
remain an operator procedure.

Follow the [NixOS cluster bootstrap](/self-hosting/kubernetes/nixos/) for the
installer, static networking, token placement and node verification steps.

The rendered flake also exposes `install-node` for use inside the NixOS
installer. Its default mode checks the mounted target and prints a plan;
`--apply` saves the source, installs runtime credentials and runs `nixos-install`.
It requires prepared filesystems and never formats disks or reboots. Existing
nodes use `nixos-rebuild`; this helper refuses to overwrite an installed target.

## machines.py

```bash
python3 scripts/machines.py provision --config /absolute/path/site.json \
  --provider-config /absolute/path/proxmox.json --output /absolute/path/tofu-workspace
python3 scripts/machines.py inspect --config /absolute/path/site.json \
  --node flow-lab-01 --identity /absolute/path/ssh-key \
  --known-hosts /absolute/path/verified-known-hosts --hardware-dir /absolute/path/hardware
python3 scripts/machines.py install --bundle /absolute/path/nixos-bundle \
  --node flow-lab-01 --identity /absolute/path/ssh-key \
  --known-hosts /absolute/path/verified-known-hosts --token-file /private/path/k3s-token
```

`provision` writes an owned OpenTofu workspace without provider calls. It selects
only machines named in the separate Proxmox configuration and excludes UUID
hosts. The workspace contains the public inventory, provider settings, pinned
module and provider lock. Re-rendering preserves state; keep previously managed
machines in the provider selection when adding nodes.

The printed `tofu init`, `plan` and `apply` commands are separate operator steps.
Authentication uses `PROXMOX_VE_API_TOKEN`; `TF_VAR_state_passphrase` must contain
at least 32 characters and encrypts local state and saved plans. Keep the
workspace and passphrase recoverable independently. Existing bridges and
datastores are required. TLS verification remains enabled, and VM and uploaded
ISO resources prevent destruction. Replacement maintenance and existing-VM
import are outside this helper's workflow. Review in-place disk and hardware
changes separately; `prevent_destroy` does not block them. The initial adapter
targets Proxmox VE 9.x with provider 0.125.1.
Use a dedicated privilege-separated API token with permissions on the selected
VM IDs, storage, node and bridge. Both its service user and token need those ACLs;
follow the [provider access and TLS checks](/self-hosting/kubernetes/nixos/#proxmox-create-the-vm-with-opentofu)
before the first plan.

`inspect` checks a live x86_64 UEFI NixOS installer, configured static IP and
blank whole disks, then optionally saves its hardware description locally. It
does not modify the target. SSH defaults to `root`; use `--ssh-user nixos` for
the stock minimal ISO. Verify the host fingerprint through the console first
and provide that trusted `known_hosts` file. Host-key checking is mandatory.

`install` evaluates the host configuration and prints a disk plan and hash by default. Only
`--apply --confirm-plan HASH` invokes the pinned nixos-anywhere and Disko
installation. It partitions the selected blank disks, builds on the target,
preserves SSH host keys and saves the source at `/etc/nixos`. The token is copied
as a root-owned runtime file outside the Nix store. Keep it outside the bundle;
joining nodes require the existing full secure K3s server token. Omit it for a
backup-only node.

The controller needs Nix on x86_64 Linux, ARM64 Linux or Apple Silicon macOS.
Installation does not reboot and refuses existing or partially formatted disks.
The full OS build happens after formatting; a build failure requires inspecting
and recovering that partial installation. Installed nodes use rebuilds. Follow the
[bootstrap guide](/self-hosting/kubernetes/nixos/) for the complete sequence,
including supplied machines and the prepared-filesystem fallback.

## update-nixos.py

Use this helper for an installed node after rendering a fresh public bundle.
Take a current control-plane backup and check application recovery coverage
before changing services. The target needs verified SSH access, passwordless
sudo and its accepted configuration at `/etc/nixos/site.json`.

```bash
python3 scripts/update-nixos.py plan \
  --bundle /absolute/path/bundle-002 --node flow-lab-02 \
  --identity ~/.ssh/id_ed25519 --known-hosts /absolute/path/known_hosts \
  --plan /absolute/path/node02-plan.json
```

The plan builds only the selected host and records the old and new system
closures, the source hash and differences under `/etc`. It leaves running
services unchanged. Review that file before repeating the command with `apply`
in place of `plan`. A changed bundle, running system or accepted source requires
a new plan. Keep updates sequential so the remaining control-plane nodes retain
quorum.

The evaluator runs with a 2 GiB memory limit and a 15-minute timeout. Nix daemon
builders run outside that evaluator limit; builds use one job and one core.
Run the full flake configuration suite on a controller or CI runner with enough
memory, rather than a running lab node.

Apply arms a five-minute systemd rollback timer before testing the configuration.
It checks SSH, each control-plane API's readiness and every cluster node's Ready
condition. After those checks, it saves the new boot default and source, checks
health again, and cancels the timer. A failed check attempts rollback immediately;
if the connection is lost, the server's timer restores its previous system and
source. The previous source remains under `/var/lib/flow-like/nixos-updates/`.
Rebooting during the initial test also returns to the previous boot default.

This path never invokes disk formatting or first installation. Changes to disk
identity, network settings, roles or the cluster's immutable identifiers require
a separate migration with console access. OS rollback does not restore databases
or persistent volumes. Application-specific checks remain part of the rollout.

## bootstrap-platform.py

```bash
python3 scripts/bootstrap-platform.py \
  --kubeconfig /absolute/path/kubeconfig --context flow-lab \
  --server https://10.50.0.71:6443 --pod-cidr 172.20.0.0/16 --replicas 1
```

The default invocation prints the platform plan. `--apply` performs cluster
changes after checking the selected cluster. Supply all three target selectors:
the kubeconfig path, context and expected API server URL. The URL must match the
kubeconfig, and TLS verification remains enabled.
`--pod-cidr` must match the site inventory; it defaults to `172.20.0.0/16`.

The helper installs Cilium, Kyverno admission handling for Longhorn's NixOS host
paths, and Longhorn. The NixOS node configuration must already provide K3s,
gVisor, its `runsc` RuntimeClass and the data mounts. The helper does not replace
an unmanaged container network or install the Flow-Like application. Cilium
runs with the Hubble relay and UI, which `bootstrap-observability.py` publishes.

`--replicas 1` creates `longhorn-r1`; `--replicas 3` creates `longhorn-r3` after
additional storage nodes are ready. These are explicit StorageClasses with a
`Retain` reclaim policy. Select the intended class in application PVC values.
Increasing the number for future volumes does not change existing volumes.

## verify-foundation.py

```bash
python3 scripts/verify-foundation.py \
  --kubeconfig /absolute/path/kubeconfig --context flow-lab \
  --server https://10.50.0.71:6443 --state /absolute/path/foundation-001.json prepare
```

All target and state options precede the subcommand. `prepare` creates a unique
test namespace with a 1 GiB Longhorn volume and gVisor Deployment, writes a
random marker, replaces the Pod and checks persistence. Its state file is
created with mode `0600`; the parent directory must exist and the filename must
be unused. Keep this file outside the Nix bundle.

Use the same options with `verify` to read the marker again, or
`verify --after-reboot` to also require a changed boot ID on the original node.
The helper does not cordon, reboot or uncordon nodes. Follow the planned reboot
sequence in the [bootstrap guide](/self-hosting/kubernetes/nixos/#6-install-and-verify-the-cluster-foundation).

`cleanup` removes only the resources recorded in that state, including the
retained Longhorn volume, and leaves the state file as a record. Ownership and
UID checks protect other resources; a failed check preserves evidence for
inspection. Use `--storage-class longhorn-r3` when testing a three-replica
volume on prepared storage nodes; the default is `longhorn-r1`.

## bootstrap-access.py

```bash
python3 scripts/bootstrap-access.py --config /absolute/path/access.json
python3 scripts/bootstrap-access.py --init-ca /private/path/new-lab-ca
python3 scripts/bootstrap-access.py --config /absolute/path/access.json \
  --kubeconfig /private/path/kubeconfig --ca-dir /private/path/new-lab-ca --apply
```

The default prints an offline plan. The configuration names the kubeconfig
context, exact API URL, unused private ingress address, LAN subnet, advertising
interfaces and nodes, DNS names, and TLS mode. See the
[access configuration example](/self-hosting/kubernetes/nixos/#7-configure-internal-access).
`--apply` checks the cluster and existing resources before installing the pinned
charts. It refuses to adopt unrelated releases, address pools or certificates.

`--init-ca` creates a lab signing CA in a new private directory without contacting
Kubernetes. `private-ca` mode installs cert-manager and issues a leaf certificate
for the declared names. `existing-secret` mode instead requires the site's TLS
Secret in the application namespace and leaves renewal to its owner.

The MetalLB adapter requires IPv4 and a shared LAN segment that permits ARP
announcements. `coredns-hosts` changes DNS inside Pods only; clients still need
site DNS or hosts entries. Private CA trust must reach browsers and application
containers. The plan prints the matching Helm values. This helper neither
deploys the application nor configures Kubernetes API failover.

The Traefik settings enable its Kubernetes CRD provider. It serves the basic-auth
Middlewares that `bootstrap-observability.py` puts in front of Longhorn and Hubble.

## bootstrap-observability.py

```bash
python3 scripts/bootstrap-observability.py --config /absolute/path/observability.json
python3 scripts/bootstrap-observability.py --config /absolute/path/observability.json \
  --kubeconfig /private/path/kubeconfig --credentials-dir /private/path/observability \
  --apply
```

The configuration names the kubeconfig context, the exact API URL, the four UI
hostnames, storage classes and sizes for metrics, logs and UI state, and metric
and log retention. Start from `apps/backend/kubernetes/observability.example.json`.
The default prints an offline plan, with generated credentials redacted.

`--apply` requires the internal ingress from `bootstrap-access.py`, its Ready
ClusterIssuer, Traefik's CRD provider and the Hubble UI from
`bootstrap-platform.py`. It refuses existing releases at another version or
namespace, and resources it does not own. It installs pinned, checksum-verified
kube-prometheus-stack, Loki, Alloy and Headlamp charts. Then it creates the
certificates, Ingresses, basic-auth Middlewares, extra scrape targets, the
`lab-operations` alert rules and the `headlamp-admin` service account.

`--credentials-dir` must be a private directory with mode `0700`; it is created if
missing. The helper writes these files there, and reuses any that exist:

- `grafana-admin-password`
- `ui-basic-auth-password` and its bcrypt `ui-basic-auth.htpasswd` entry
- `headlamp-token`

With the optional `database` section the helper also monitors that
CloudNativePG cluster, and it refuses to run if the cluster does not exist. With
`proxmox`, you create two files in the same directory yourself:

- `proxmox-exporter-token`: one line `<user>@<realm>!<token-name>=<uuid>`, from
  the `pveum` commands that the plan lists. The token has the `PVEAuditor` role
  only.
- `proxmox-api.pem`: the host's own certificate, `/etc/pve/local/pve-ssl.pem`.
  The exporter trusts exactly this certificate, not the Proxmox root CA: that CA
  has no key-usage extension, so Python's strict certificate checks reject it.
  After Proxmox renews its certificate, save the new one and run `--apply`
  again. Until then the `ProxmoxScrapeFailing` alert fires.

Until the token exists, `--apply` skips the exporter and prints the commands.
Dashboards for both come from pinned, checksum-verified downloads.

It prints the client hosts line for the UI hostnames. It does not change the
Flow-Like release. Merge the plan's `applicationValues` into the release values
and upgrade, so the new Prometheus scrapes the application and loads its rules.
These values also remove the release's own Prometheus and Grafana. If the
application backup runs, update its allowlist first; see
[Monitoring](/self-hosting/kubernetes/monitoring/#external-prometheus-operator).

## bootstrap-database.py

```bash
python3 scripts/bootstrap-database.py --config /absolute/path/database.json \
  --private-dir /private/path/new-database --kubeconfig /private/path/kubeconfig \
  --context flow-lab --server https://10.50.0.71:6443
```

Repeat with `--initialize` to create local credentials in a new directory, then
with `--apply` to provision the database. Those flags cannot be combined. The
private directory must have mode `0700`; its credential files use `0600`.
Keep it across reruns so scaling does not rotate passwords.

The public JSON requires `schemaVersion: 1`, `namespace`, `cluster`, `instances`
(`1` or `3`), `storageClass` and `storageSizeGiB` (at least `10`). Optional
`release` defaults to `flow-like` and must match the application's Helm release
for client network rules. The database and application use the same namespace.
The helper pins the operator and PostgreSQL images, enables verified TLS and
waits for readiness. It exports private `setup-environment.json` and
`database-ca.pem` for configuration generation. Migration, API and audit database
credentials are distinct; the application migration creates the restricted roles.

A single instance has no PostgreSQL failover. Three instances require distinct
Ready nodes and sufficient memory and storage. The helper does not perform
database upgrades, credential rotation, backup or restore. Select PostgreSQL
as the application's database provider and disable its bundled CockroachDB.
The database remains inside Kubernetes even though the application chart treats
it as an external database.

## backup-control-plane.py

```bash
python3 scripts/backup-control-plane.py plan --config /absolute/path/site.json
python3 scripts/backup-control-plane.py prepare --config /absolute/path/site.json \
  --identity /private/path/operator-key --known-hosts /private/path/known_hosts --apply
```

`prepare` generates a dedicated SSH key and Restic password on the bootstrap
node. It prints only the public key. Configure and rebuild the backup target,
then the source, using the [backup setup procedure](/self-hosting/kubernetes/nixos/#8-enable-control-plane-backups).
For an [external S3 or Azure repository](/self-hosting/kubernetes/nixos/#use-an-external-s3-or-azure-backup-repository),
rebuild only the source and provision its private credential file locally.
Use the same SSH options for `init --apply`, `backup --apply`, `check --apply` and
`restore-check --apply`. Without `--apply`, each operation only prints its plan.

The source sends an encrypted archive directly to the configured repository. It contains
one etcd snapshot, its matching K3s server token, a checksum manifest and the
public Nix source. The Restic password has an age-encrypted recovery copy addressed
to the configured operator public key. SFTP copies this envelope to the backup
host; S3 and Azure keep it local, so retain an independent offline copy. No snapshot,
server token or backup password passes through the controller.

`restore-check` restores the latest matching archive to a fresh root-only
directory on the source and verifies its contents. `--snapshot` can select a
full 64-character snapshot ID. It leaves the verified directory for inspection;
it never resets etcd, writes live Kubernetes state or restores application data.
The timer defaults to 03:30 UTC with up to five minutes of jitter and retains
seven daily, four weekly and six monthly backups. `check` reads a random
`checkDataPercent` share of the stored data; a timer runs it every Sunday at
05:00 UTC. Failed jobs need operator monitoring. Source credentials permit
repository pruning, so this is not immutable storage.

## backup-application.py

Use this helper for the isolated execution chart with CloudNativePG PostgreSQL,
one RustFS data PVC and one Redis data PVC. Configure the separate encrypted
repository through [application backup setup](/self-hosting/kubernetes/nixos/#10-prepare-application-backup-and-an-isolated-restore-rehearsal).
The optional S3 or Azure destination uses the same complete-set checks and isolated
restore path. It stores encrypted bytes off-cluster without uploading the recovery
password. The source is the site's bootstrap node. Backups are `--mode hot` by
default and keep the platform running; `--mode cold` pauses writers for a fully
consistent set and needs a maintenance window. Restore rehearsals need enough free
storage for temporary restore volumes.

Save the exact Helm render used for deployment in a private file, using the same
values files in the same order. Rendered Secrets may contain credentials. The
`configure` command requires PyYAML and `kubectl`; it reads the selected cluster
identity and PostgreSQL resource, then writes a new public allowlist. It never
reads live Secret values or changes Kubernetes resources:

```bash
python3 scripts/backup-application.py configure \
  --config /absolute/path/site.json \
  --manifest /private/path/reviewed-render.yaml \
  --kubeconfig /private/path/kubeconfig --context flow-lab \
  --namespace flow-like --database flow-like-db \
  --restore-storage-class longhorn-r1 \
  --exclude-component prometheus --exclude-component grafana \
  --output /absolute/path/application-backup.json
```

Only select monitoring exclusions that match the deployment: `prometheus`,
`grafana` and `tempo`. Keeping an exclusion for a component the release no
longer renders is harmless. Their controller
identities and referenced configuration are recorded, but they stay running and
their PVC contents are excluded. The helper rejects an excluded controller that
mounts an application data PVC. Unknown controllers and missing resource
references block every backup, so a new chart component must join the runtime's
`WRITERS` or `EXCLUDABLE` list in `nix/modules/application-backup.py` before it
is deployed; active execution Jobs, running workflows and
autoscalers block only cold maintenance. Copy the reviewed allowlist into
`applicationBackup.application` to enable the nightly hot timer; commands then
use it when `--application-config` is omitted.

Review the generated names, then inspect the live inventory:

```bash
python3 scripts/backup-application.py plan \
  --config /absolute/path/site.json \
  --application-config /absolute/path/application-backup.json \
  --identity /private/path/operator-key --known-hosts /private/path/known_hosts --apply
```

For `plan`, `--apply` performs live read checks only. All other server commands
also default to a printed plan. Use the same options with `backup --apply`. Both
modes stream a PostgreSQL dump taken from the same exported snapshot as the
recorded table row counts, plus RustFS and Redis archives, into Restic. They
encrypt the explicit resource allowlist and Helm values separately. A hot backup
copies RustFS files live from a read-only Pod on the RustFS node and takes Redis
from a fresh `BGSAVE`. A cold backup (`--mode cold`) first records controller UIDs,
replicas and CronJob states, pauses writers, and resumes them afterwards. A final
completion manifest references every component; interrupted sets cannot pass the
restore preflight. After each committed set, retention removes whole expired sets
according to `keepDaily`, `keepWeekly` and `keepMonthly`, keeping the newest
committed and newest cold set. `check --apply` reads a random share of the data.

A failed cold backup leaves a private maintenance journal on the source under
`/var/lib/flow-like/application-backup/operations/OPERATION_ID/journal.json`.
Inspect the cause and workload state before running `resume --operation
OPERATION_ID --apply` with the same configuration. Resume checks the recorded
resource identities before changing replicas. It refuses to overwrite a replaced
controller or external replica change. Hot journals need no resume; an unresolved
cold journal blocks both modes.

Run the isolated restore rehearsal using the successful backup-set ID:

```bash
python3 scripts/backup-application.py restore-check \
  --config /absolute/path/site.json \
  --application-config /absolute/path/application-backup.json \
  --identity /private/path/operator-key --known-hosts /private/path/known_hosts \
  --operation BACKUP_SET_ID --apply
```

The command creates a new namespace with deny policies and new single-replica
volumes. It recreates only the three application database roles, preserves dump
ownership and grants, compares table row counts and checks restored file contents.
Redis and application services never start, so restored queues cannot dispatch
integrations. Inspect the result, then use `cleanup-restore --operation
RESTORE_OPERATION_ID --apply` with the same options. The restore-operation ID
differs from the backup-set ID. Cleanup checks recorded UIDs before removing the
namespace, PVCs and retained Longhorn volumes.

If cleanup stops, inspect the journal and remaining resources before retrying
the same restore-operation ID. The helper accepts already removed resources
and refuses changed UIDs. Keep the journal until cleanup finishes.

The repository is `/var/lib/flow-like-backup/application/repository` on the backup
server. Its password recovery envelope is in the adjacent
`escrow/restic-password.age`, encrypted to the configured operator SSH public key.
Keep the matching private key independently recoverable. There is no point-in-time
recovery between backups. This rehearsal uses the existing cluster; promoting a
replacement site and reconciling queued external effects remain separate operator
procedures.

## prepare-application.py

Copy `identity.example.json` and fill in the tenant ID, API and web application
IDs, delegated scope name and four HTTPS origins. These are public identifiers.
The origins must be covered by the access configuration's DNS and certificate
names. Finish the [Entra registration steps](/self-hosting/entra-id/)
and provision PostgreSQL first.

```bash
python3 scripts/prepare-application.py \
  --identity-config /absolute/path/identity.json \
  --access-config /absolute/path/access.json \
  --database-config /absolute/path/database.json \
  --database-environment /private/path/database/setup-environment.json \
  --output-dir /private/path/application
```

The default prints a plan. Repeat with `--initialize` to create the private Hub
configuration, Kubernetes Secrets and Helm values. Repeating identical inputs
reuses the files and credentials. Changed site settings or database passwords
stop generation and require a reviewed configuration migration. No command in
this helper writes to Kubernetes.

For the resource-limited lab, apply values in this order: `helm/values-lab.yaml`,
the generated `values-generated.yaml`, `values-site.json`, then immutable image
pins. `--query-enabled` requires a built and pinned query image; otherwise remote
table queries remain disabled. Add each approved workflow destination with
`--allowed-https-host api.example.com`. No external workflow HTTPS host is
approved by default. Hosted AI credentials still need the separate configuration
or secret-provider workflow.

When query execution is enabled, the lab profile limits its container to 2 GiB,
with a 1 GiB query memory budget, 1 GiB spill space and a 512 MiB model cache.
Larger forecasting checkpoints need a larger cache. Private-network data sources
are disabled in this profile. Enabling them requires a reviewed
`query.allowPrivateNetworks` setting and network-policy rules for the intended
destinations.

The generated Entra configuration requires a custom API audience and delegated
scope. It disables unauthenticated reads and generates no administrator account.
PostgreSQL uses the operator-managed CA Secret, projecting only `ca.crt`; its
signing key is excluded from application mounts. The lab profile has one
database instance, one object-store instance and private Prometheus/Grafana services.
Monitoring claims another 6 GiB of logical storage. Set the site's
contact and legal URLs and review resource, availability and recovery requirements
before adapting this profile for customers.

## bootstrap-admin.py

Sign in to the application first. Select the account ID returned by its
authenticated `GET /user/info` request. In a browser, inspect that request's
response in the Network panel and copy only `id`; do not copy the access token.
Entra's SPA ID-token subject can differ from this API account ID. An email address
is display data and does not select the account for this operation.

Run the helper against the database prepared by `bootstrap-database.py`:

```bash
python3 scripts/bootstrap-admin.py \
  --database-config /absolute/path/database.json \
  --kubeconfig /private/path/kubeconfig --context flow-lab \
  --server https://API_ADDRESS:6443 --user-id EXACT_API_ACCOUNT_ID \
  --plan /private/path/first-admin.json
```

Inspect the account, cluster and database identity in the private plan, then
repeat the same command with `--apply`. The helper requires an active existing
account and refuses to act once any administrator exists. It preserves other
permission bits and refuses a changed plan, account or database. Concurrent
first-admin grants serialize through a database lock.

Refresh the signed-in session and open `/admin`. This initial grant uses the
operator's Kubernetes database access; retain the reviewed plan as its operator
record. Manage further grants through the application's administrator controls.
The helper does not generate an account or map Entra groups to application roles.

## prepare-workstation.py

```bash
python3 scripts/prepare-workstation.py --config /absolute/path/access.json \
  --ca-cert /private/path/lab-ca/ca.crt --output /absolute/path/new-workstation-package
```

This creates a review package containing the public certificate and workstation
scripts. It does not change hosts files or trust stores. On macOS, review and run
`setup-macos.sh` as your normal login user. It refuses conflicting hosts mappings,
backs up `/etc/hosts`, adds missing mappings and asks Keychain to trust the CA for
the exact SSL hostnames. Administrator and Keychain authentication happen in
your own terminal.

After deploying the application, run `verify-macos.sh`. It uses actual hostname
resolution and Apple curl's Keychain trust, with no certificate bypass. An HTTP
403 or 404 can still demonstrate successful TLS; verify each application's
expected response separately. These checks cover Apple Keychain TLS trust.
They do not prove Chrome trust: Chrome ignores the hostname restrictions used
by this Keychain configuration. `review.json` describes removal and Linux trust
options. Keep the CA signing key out of every workstation package.

For Chrome in a private-CA lab, export the deployed server certificate after
ingress TLS is available. Use a new output directory:

```bash
python3 scripts/prepare-workstation.py --config /absolute/path/access.json \
  --ca-cert /private/path/lab-ca/ca.crt --fetch-server-cert \
  --output /absolute/path/new-browser-package
```

The opt-in fetch connects directly to the configured ingress IP on port 443,
using each declared hostname for TLS verification. It requires a CA-verified
server-auth connection, the same certificate for every hostname, explicit
`CA:FALSE`, exactly the declared DNS names with no additional SAN entries, and
at least 24 hours before expiry. A failed check produces no package. The helper
writes only the public leaf to `flow-lab-server.crt` and records its SHA-256
certificate fingerprint and expiry in `review.json`. It changes no trust stores
or cluster resources. Without `--fetch-server-cert`, the original CA-only package
remains available before ingress deployment.

In the Chrome profile that will access the lab:

1. Open `chrome://certificate-manager/localcerts/usercerts`.
2. Under **Trusted Certificates**, choose **Import** and select
   `flow-lab-server.crt` from the new package.
3. Compare the imported certificate's SHA-256 fingerprint with
   `serverCertificate.certificateSHA256` in `review.json`.
4. Reload the application and API pages. Restart Chrome if it retains the
   previous TLS error.

This trusts that exact server certificate in that Chrome profile. Chrome still
checks its hostname and validity; the certificate cannot sign other trusted
certificates because it explicitly declares `CA:FALSE`. After renewal or
reissue, fetch a new package and import its replacement, then remove the old
entry. Managed browser policy can prohibit manual imports. Use the customer's
approved enterprise CA and managed browser trust for production deployments.
Chrome's [certificate manager documentation](https://chromium.googlesource.com/chromium/src/+/HEAD/net/data/ssl/chrome_root_store/faq.md)
describes the browser-managed trust store.

## setup-config.sh

```bash
export PUBLIC_API_URL=https://api.example.com
export PUBLIC_WEB_URL=https://app.example.com
export S3_PUBLIC_ENDPOINT=https://s3.example.com
./scripts/setup-config.sh
```

The helper reads exported environment values, generates missing credentials and
writes `.generated/secrets.yaml` and `.generated/values-generated.yaml` with
mode `0600`. It makes no cluster changes and refuses to overwrite either file.

Options are `--namespace`, `--release` and `--output-dir`. Existing generated
files are the upgrade input; generating a new directory is an explicit credential
rotation workflow, not an automatic replacement.

`--image-pull-secret NAME` (repeatable) writes `global.imagePullSecrets` for
forks and private mirrors and prints the matching
`kubectl create secret docker-registry` command. Setup stores only the name;
create the Secret yourself with a `read:packages` token.

Export `DATABASE_URL` for external SQL and `REDIS_URL` for external Redis.
Bundled RustFS is the default. External storage requires
`RUSTFS_ENABLED=false` and its endpoint and credential variables. See
[Storage](/self-hosting/kubernetes/storage/#external-s3-compatible-storage).

Supply `FLOW_LIKE_CONFIG_FILE` for the host-side Hub JSON or
`FLOW_LIKE_CONFIG_JSON` for raw JSON. Setup keeps that document in a separate
generated Secret, outside values files. `FLOW_LIKE_CONFIG_SECRET_REF` stores a
reference instead; make its value available to the API's SecretStore separately.
See [runtime configuration](/self-hosting/kubernetes/configuration/#runtime-api-and-web-configuration)
for compatibility inputs and restart requirements.

## resolve-images.py

```bash
./scripts/resolve-images.py --tag 1.2.3
./scripts/resolve-images.py --tag dev --arch arm64
GHCR_TOKEN=... ./scripts/resolve-images.py --registry ghcr.io/my-fork --pull-secret ghcr-pull
```

The resolver needs only Python; it never pulls images. For each first-party
repository it requests an anonymous pull token from the registry and reads the
`Docker-Content-Digest` of `<repository>:<tag>`, accepting OCI and Docker
indexes and single manifests. It writes `.generated/values-images.yaml` (or
`--output`) with `repository`, `tag`, `digest` and `pullPolicy: IfNotPresent`
for every image, `executionManager.image.digest`, the full
`executionManager.sandbox.image` executor reference and the sink-trigger image.
Existing unrelated entries in the output file are preserved.

Resolving digests does not establish API/executor catalog compatibility. Follow
the [compatibility and execution checks](/self-hosting/kubernetes/installation/#keep-the-api-and-executor-compatible)
when selecting a release or mixing published and locally built images.

| Option | Purpose |
| --- | --- |
| `--tag` | `dev` (default), `main`, `alpha`, `beta`, `<version>`, `<version>-beta` or an immutable `sha-...-run-...` tag |
| `--registry` | `ghcr.io/rheosoph` (default) or a mirror holding the same repository names |
| `--pull-secret NAME` | Adds the Secret to `global.imagePullSecrets`; repeatable |
| `--arch amd64` or `--arch arm64` | Adds `kubernetes.io/arch` to every workload node selector |

Private packages and forks require `GHCR_TOKEN` (and optionally `GHCR_USER`)
in the environment; the script accepts no token argument and prints none. The
credentials are only sent to a token endpoint on the `--registry` host itself,
so a mirror advertising a foreign authentication realm is queried anonymously.
An HTTP 401, 403 or 404 names the repository and tag that failed.

## build-images.sh

```bash
REGISTRY=registry.example.com/team TAG=release-2026-09 PUSH=true \
  ./scripts/build-images.sh
```

The script builds API, executor, execution-manager, sink-trigger, migration and
web images as `flow-like-kubernetes-<component>`, and the runtime queue bridge,
compiler, signaling and object-store-init images as
`flow-like-docker-compose-<component>`, matching the published repository names.
It writes `.generated/values-images.yaml`; `IMAGE_VALUES_FILE` changes the
output path. With `PUSH=true` every component records its pushed digest.

Set `COMPONENTS="api executor execution-manager"` for a partial build. Existing
image entries are retained. The manager and executor require immutable image
digests for isolated execution. A registry push or a verified OCI export produces
those digests. Rebuild both when changing the assignment protocol.
When rebuilding the API or executor separately, also qualify their
[workflow registry compatibility](/self-hosting/kubernetes/installation/#keep-the-api-and-executor-compatible)
before serving users.

For a cluster without a private registry, export OCI image archives and import
them on each worker before deployment:

```bash
REGISTRY=images.internal/flow-like TAG=lab-review \
  COMPONENTS="api executor execution-manager migration object-store-init web" \
  OCI_EXPORT_DIR="$PWD/.generated/images/lab-review" \
  BUILD_PLATFORM=linux/amd64 CARGO_BUILD_JOBS=1 \
  ./scripts/build-images.sh
```

This mode uses Docker Buildx and publishes nothing. `DOCKER_CONTEXT` selects an
existing Docker context; `BUILDX_BUILDER` optionally selects an existing Buildx
builder. `BUILD_PLATFORM` accepts one of `linux/amd64` or `linux/arm64`. Set
`NODE_MAX_OLD_SPACE_SIZE` to change the web build's Node.js heap limit in MiB.
`FLOW_LIKE_BUILD_PARALLELISM` limits the web build's native bundler concurrency
and static-page workers. It defaults to `2`; use `1` when builder memory is
limited. This reduces concurrent work but does not impose a total memory limit.
`FLOW_LIKE_WEB_BUNDLER=webpack` selects Webpack with separate, sequential
compilation workers that exit before TypeScript checking. The default is
`turbopack`; both modes keep type checks and static export enabled.
Use the Webpack option if Turbopack exhausts the builder's memory: the Node.js
heap limit does not cap Turbopack's native memory.
Buildx exports omit attestations so each archive contains one image manifest.
`PUSH=true` and `OCI_EXPORT_DIR` cannot be combined.

The export directory contains each component's `.oci.tar` archive and Buildx
metadata, plus `artifacts.json`. Before recording an image, the script verifies
the archive checksum, image name, manifest digest, platform, config and every
referenced layer. The manifest uses relative archive paths so the directory can
be copied to another operator's machine. `IMAGE_SOURCE_SHA256` optionally records
a previously computed source-bundle checksum. The script does not compute or
attest the source of a dirty working tree.

Both export and push modes write digest pins to `IMAGE_VALUES_FILE`. An export
does not install images in Kubernetes. Import the archives with `load-images.py`
on every eligible worker, including new workers added later. Keep the archives
available for node replacement. Use a new export directory and tag for each
reviewed build.

`FLOW_LIKE_BUILD_CONFIG` optionally selects a repository-relative public JSON
document to embed in the API and the audit worker. For the API it is only a
fallback; the worker compiles its `audit` section as its
[audit policy](/self-hosting/audit-trail/#audit-policy) and reads no runtime
config, so set audit policy there. Runtime API settings belong in the
setup-generated Secret; public web URLs belong in Helm runtime configuration.
Generated secret files are excluded from root build contexts.

## load-images.py

Use the OCI artifact manifest from `build-images.sh` when the cluster cannot pull
from a registry. Keep the archives with their manifest. Review the selected
workers and image digests before applying:

```bash
python3 scripts/load-images.py --config /absolute/path/site.json \
  --artifacts /absolute/path/oci/artifacts.json --pin
python3 scripts/load-images.py --config /absolute/path/site.json \
  --artifacts /absolute/path/oci/artifacts.json \
  --identity /private/path/operator-key --known-hosts /private/path/known_hosts \
  --values-output /absolute/path/values-images.json --pin --apply
```

The default verifies local archives and prints a plan without contacting nodes.
Apply verifies every target's SSH identity, hostname and containerd availability
before importing. It streams each archive into K3s containerd and checks that
the Kubernetes runtime resolves its repository and manifest digest. Existing
images still receive that runtime check. Exported values use immutable digests
and `IfNotPresent`, so no registry publication is needed.

Use `--pin` for images that cannot be pulled from a registry. Imports receive
the pin label when containerd creates their references. Existing selected digest
references are also pinned; a matching tag is pinned only when its target digest
matches the artifact. The helper requires the Kubernetes runtime to confirm
`status.pinned=true`. The dry-run plan reports this choice; omitting `--pin`
leaves the existing pin behavior unchanged.

Pinning keeps kubelet image garbage collection from removing these images. It
does not protect against explicit image deletion or `ctr images prune`, as
[the containerd maintainer explains](https://github.com/containerd/containerd/discussions/12156).
The helper never prunes images or removes pins. Retain the OCI archives for
recovery and account for pinned images when sizing node disks.

By default all inventory workers receive all listed images. Repeat `--node` or
`--component` to select a subset. Run it for new workers before scheduling these
images there. Node-local image caches are disposable; retain the OCI archives or
copy the same digests into the customer's registry for replacement machines.
This command supports the current Linux AMD64 K3s inventory. It neither changes
the application release nor removes existing images.

## bundle-images.py

Keep the local image archives on backup storage so replacement workers can start
without rebuilding them. Application backups retain deployed image references
and Helm values; they do not contain OCI image bytes. This helper packages the
verified archives separately, with relative paths, public image values and
checksums. It copies no site inventory, SSH key, Kubernetes Secret or general
application configuration.

Use the accepted deployment's final image values and Helm revision. Repeat
`--artifacts` when its images came from separate builds. Historical records whose
digests no longer match the final values are skipped. Every final image under
`flow-like.local/` must have a matching archive; use `--local-prefix
registry.example/internal/` for a different local repository prefix. Matching
archives supplied for other repositories are included too. Images without a
bundled archive are listed in `bundle.json` and still require registry access.

The default verifies source files without writing output or contacting a host.
For a remote destination, first check its identity, backup mount, free space and
unused bundle name:

```bash
python3 scripts/bundle-images.py \
  --artifacts /private/path/api/artifacts.json \
  --artifacts /private/path/other-images/artifacts.json \
  --values-images /private/path/values-images.json \
  --name flow-like-r6 --release flow-like --helm-revision 6 \
  --backup-node flow-backup-01 --config /absolute/path/site.json \
  --identity /private/path/operator-key --known-hosts /private/path/known_hosts \
  --check-remote
```

After reviewing the final pins and revision, replace `--check-remote` with
`--apply`. Archives stream directly to
`/var/lib/flow-like-backup/images/flow-like-r6` on the backup host, without a
second local copy. The host must be a backup-role node in the inventory, with
the backup data disk mounted. Its image directory must be root-owned with mode
`0700`; the helper creates that directory if absent. For a local bundle, replace
`--backup-node flow-backup-01` with `--output /absolute/path/new-bundle` and omit
the SSH options. The destination's parent directory must already exist.

Existing destinations are always refused. The helper writes `COMPLETE` only
after the copied files pass checksum verification. A failed transfer leaves an
incomplete directory for inspection; use a new name for a retry. The helper
does not prune bundles, modify image pins or change workloads. It records the
Helm revision you supply and does not independently approve that deployment.

To recover, use a controller with Python, SSH and GNU coreutils. Retrieve the
complete directory over verified SSH, or copy it from independently held backup
media. For a backup host, run this from `apps/backend/kubernetes/`, substituting
its address, bundle name and local paths:

```bash
set -euo pipefail
mkdir -m 700 /private/path/recovered-bundle
ssh -o BatchMode=yes -o StrictHostKeyChecking=yes -o IdentitiesOnly=yes \
  -o GlobalKnownHostsFile=/dev/null \
  -o UserKnownHostsFile=/private/path/known_hosts \
  -i /private/path/operator-key operator@backup.example.internal \
  'sudo -n tar -C /var/lib/flow-like-backup/images/flow-like-r6 -cf - .' \
  | tar -C /private/path/recovered-bundle -xf -
(
  cd /private/path/recovered-bundle
  test -f COMPLETE
  printf '%s  SHA256SUMS\n' "$(cat COMPLETE)" | sha256sum --strict --check -
  sha256sum --strict --check SHA256SUMS
)
python3 scripts/load-images.py --config /absolute/path/replacement-site.json \
  --artifacts /private/path/recovered-bundle/artifacts.json --pin
python3 scripts/load-images.py --config /absolute/path/replacement-site.json \
  --artifacts /private/path/recovered-bundle/artifacts.json --pin \
  --identity /private/path/operator-key --known-hosts /private/path/known_hosts --apply
```

The replacement workers must already run K3s. Import the images on every eligible
worker before restoring the Helm release, using the bundle's `values-images.json`
as the final image overlay. Restore application data and credentials through the
separate application recovery procedure. A bundle held only on another VM on the
same physical host still needs an independent copy to cover loss of that host.

## deploy.sh

The default inputs are the generated values and image files:

```bash
./scripts/deploy.sh -f values-operator.yaml
```

Apply the namespace and Secrets first. The helper checks the exact rendered
configuration and the target cluster's Cilium prerequisites before running
`helm upgrade --install --wait --wait-for-jobs`.

| Environment variable | Default or purpose |
| --- | --- |
| `K8S_NAMESPACE` | `flow-like` |
| `RELEASE` | `flow-like` |
| `VALUES` | `.generated/values-generated.yaml` |
| `IMAGE_VALUES_FILE` | `.generated/values-images.yaml` |
| `HELM_TIMEOUT` | `20m` |
| `KUBECONFIG` | Cluster and identity shared by Helm and prerequisite checks |

Additional values files are passed in order after the generated values file.
The image values file is appended after all arguments, so resolved or pushed
digests override image placeholders in operator files. Per-command namespace
and cluster overrides are rejected so preflight and Helm use the same target.

## Local development helpers

```bash
export K3D_EXECUTION_MODE=trusted_shared
export S3_PUBLIC_ENDPOINT=https://s3.dev.example.com
./scripts/dev-bootstrap.sh
./scripts/dev.sh setup
./scripts/dev.sh status
./scripts/dev.sh rebuild
```

Setup and rebuild require the explicit trusted-mode selection. Status is
read-only. The helper builds the images locally, imports the tag-referenced
entries into k3d and deploys the chart; it does not install gVisor. The object
endpoint must be reachable from both the browser and the cluster.

`./scripts/dev.sh delete` deletes the local cluster and its workloads.
See [Local Development](/self-hosting/kubernetes/local-development/) for access,
configuration and persistence boundaries.

## Validate chart changes locally

Run the chart and helper tests from `apps/backend/kubernetes/` without a cluster:

```sh
python3 -m venv /tmp/flow-like-chart-tests
/tmp/flow-like-chart-tests/bin/pip install PyYAML==6.0.2
/tmp/flow-like-chart-tests/bin/python -m unittest discover -s scripts/tests -v
```

The chart rendering tests need `helm` on `PATH` and PyYAML; without PyYAML
they are skipped rather than failing, so the helper tests still run on a stock
`python3`. These tests validate rendered configuration and helper behavior. Use the live
storage test, isolation probes and recovery procedure in
[Installation](/self-hosting/kubernetes/installation/#verify-the-installation)
for deployment qualification.

## Database schema helper

Chart deployments should use the release migration Job described in
[Database](/self-hosting/kubernetes/database/#schema-application).

The older `migrate-db.sh` sources the backend `.env` file and runs Prisma schema
push with `--accept-data-loss`. Its `--docker` branch expects a Compose service
that is absent from this Kubernetes directory. It is not the installation path
for the Helm chart; use it only when maintaining a separate, reviewed development
database workflow.
