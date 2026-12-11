---
title: Configuration
description: How Helm values become runtime configuration for the Kubernetes backend.
sidebar:
  order: 20
---

Helm values configure workloads and select the API's complete runtime hub/OIDC
document. Installation-specific API and web settings can change without rebuilding
the images.

| Source | Purpose |
| --- | --- |
| `helm/values.yaml` | Chart defaults |
| `helm/values-production.yaml` | Example operator overrides |
| `.generated/values-generated.yaml` | Setup-generated endpoint settings and Secret references |
| `.generated/values-images.yaml` | Image digests resolved from the published packages or recorded by a local build |
| `.generated/secrets.yaml` | Private credentials, applied separately |
| `FLOW_LIKE_CONFIG_FILE` | Host-side JSON file read by setup into a generated Kubernetes Secret |

Paths above are relative to `apps/backend/kubernetes/`. Setup reads exported
environment variables as data; it does not source a `.env` file.

## Images

Each first-party `*.image` map has `repository`, `tag`, `digest` and
`pullPolicy`. Defaults point at the public `ghcr.io/rheosoph` packages at the
`dev` tag; a digest pins one manifest and wins over the tag. Run
`scripts/resolve-images.py --tag <release>` to pin all images, or
`scripts/build-images.sh` to build them, and let `deploy.sh` apply the
resulting file. `global.imageRegistry` prefixes every repository for mirrors;
`global.imagePullSecrets` lists the `docker-registry` Secrets for private
packages and reaches the API-created execution Jobs and sink CronJobs as well.
See [Helm chart images](/self-hosting/kubernetes/helm/#images).

## Runtime API and web configuration

`setup-config.sh` stores the selected JSON in a separate `hub-config` Secret
inside its private output and points generated Helm values at it. The API mounts
the Secret read-only at `/etc/flow-like/flow-like.config.json`. Setup also accepts
`FLOW_LIKE_RUNTIME_CONFIG_FILE`, the older repository-relative
`FLOW_LIKE_CONFIG`, or raw `FLOW_LIKE_CONFIG_JSON`. With no input it uses the
self-hosting example; replace its OIDC placeholders before deployment.

Select at most one source under `api.runtimeConfig`:

| Value | Source |
| --- | --- |
| `existingSecret` | Read-only Secret volume |
| `existingConfigMap` | Read-only ConfigMap volume for public settings |
| `secretKeyRef.name` and `.key` | JSON from an existing Secret key in `FLOW_LIKE_CONFIG_JSON` |
| `secretRef` | Reference resolved by the API's configured SecretStore |

Volume sources use `api.runtimeConfig.key`, which defaults to
`flow-like.config.json`. Create and maintain external Secrets/ConfigMaps through
the installation's normal configuration process. Do not put credential-bearing
JSON in values files or duplicate `FLOW_LIKE_CONFIG_*` through `api.env` or
`api.envFrom`. Setup accepts `FLOW_LIKE_CONFIG_SECRET_REF` and stores only the
reference; its target must be available to the API separately.

The API reads the whole document once. After changing an external Secret,
ConfigMap or SecretStore value, restart the API Deployment. Updating the resource
alone does not roll out Pods. Changing the selected reference through Helm does.
Empty source values leave the embedded fallback available; conflicting nonempty
sources stop startup. See the [runtime API contract](/self-hosting/containers/#runtime-api-configuration)
for validation, limits and secret handling.

For an explicit custom fallback build, `build-images.sh` accepts the
repository-relative `FLOW_LIKE_BUILD_CONFIG`. Use only public settings because
the document is embedded in the executable. The audit worker is built from the
same document and takes its `audit` section as its
[audit policy](/self-hosting/audit-trail/#audit-policy). The runtime config
above does not reach the worker, so audit policy changes need this build input
and a rebuilt worker image.

The web image reads `web.runtimeConfig.apiUrl`, falling back to `api.publicUrl`,
and optional `redirectUrl`/`logoutUrl` at container startup. Omitted redirect and
logout settings use the browser origin with `/callback` and `/`. Helm changes
roll out the same web image. Supply public HTTP(S) URLs without credentials,
queries or fragments. See [Runtime web configuration](/self-hosting/containers/#runtime-web-configuration)
for the separate static-metadata and third-party OAuth relay limits.

`api.frontendBaseUrl` points hosted App links (`/a/<app-id>/<route>`) to the
same web deployment. Setup derives it from `PUBLIC_WEB_URL`, defaulting to
`http://localhost:3001`. When API and web share an origin, route `/a` to web and
`/frontend` to API. See [Hosted frontends](/self-hosting/containers/#host-chat-form-and-page-frontends)
for the static rewrites and existing login callback.

### Web branding and transactional email appearance

Self-hosted deployments can inject custom platform branding into the web container without rebuilding the image. Set fields under `web.branding` (`name`, `title`, `description`, `siteUrl`, `logoUrl`, `logoLightUrl`, `faviconUrl`, `ogImageUrl`, and `themeColor`), or pass the corresponding `FLOW_LIKE_WEB_BRAND_*` environment variables when running Docker Compose. At container startup, `runtime-config.py` rewrites page titles, canonical links, Open Graph and Twitter meta tags, favicons, and `site.webmanifest`.

To replace the bundled logo and icon files in Kubernetes, set `web.branding.assetsConfigMapName` to a ConfigMap. It is mounted at `/etc/flow-like/branding`, and keys with these names are served from the web root in place of the bundled files: `app-logo.webp`, `app-logo-light.webp`, `app-logo.png`, `favicon.svg`, `favicon-32x32.png`, `favicon-16x16.png`, `apple-touch-icon.png`, `og.png`, `android-chrome-192x192.png`, and `android-chrome-512x512.png`. Other keys are ignored. Docker Compose does not mount this directory, so point the `FLOW_LIKE_WEB_BRAND_*_URL` variables at hosted files instead.

Transactional emails read an optional `branding` object (`company_name`, `logo_url`, `primary_color`, and `accent_color`) from `flow-like.config.json`. Any omitted field keeps the default Flow-Like email styling.

## Run reply channels

The generated deployment uses NATS for interactive run replies. The API issues
short-lived credentials scoped to each run. Browser clients publish over
WebSockets, and the executor acknowledges delivery after accepting the reply.
Per-run executors connect through their execution gateway, so they retain their
network isolation.

Setup requires OpenSSL with Ed25519 support and generates two Secrets:
`<release>-nats-issuer` contains the account signing
seed for the API, and `<release>-nats-server` contains `nats.conf` with public
operator/account tokens and the allowed HTTP(S) browser origins. The broker
never receives the signing seed.

```yaml
channels:
  transport: nats
  nats:
    enabled: true
    publicWebsocketUrl: wss://api.example.com/nats
    issuerSecret: flow-like-nats-issuer
    serverSecret: flow-like-nats-server
```

When the chart's ingress is enabled, it adds `/nats` on each configured host and
routes it to the broker's WebSocket Service port. Use TLS at the ingress. With
an external ingress, route the same path to `<release>-nats:8080`. The native
port 4222 is available only inside the cluster. For local port forwarding, use
the broker Service and set `publicWebsocketUrl` to that forwarded address.

The broker's origin list comes from `PUBLIC_WEB_URL` at setup time. Update the
`nats.conf` Secret and restart NATS when changing it. Desktop clients using a
`tauri://` origin use the API's HTTP forwarding fallback because NATS accepts
only HTTP(S) browser origins. Collaboration signaling remains independent.

The bundled broker deliberately runs one replica with a recreate strategy.
Increasing `replicaCount` without NATS cluster routes would split subscriptions
between independent brokers, so the chart rejects it. For broker high
availability, use an existing NATS cluster:

```yaml
channels:
  nats:
    enabled: false
    url: nats://nats.internal.example.com:4222
    publicWebsocketUrl: wss://nats.example.com
    issuerSecret: existing-nats-account
```

That Secret must contain `CHANNEL_NATS_ACCOUNT_SEED` for an account trusted by
the external cluster. Use a stable Service or load-balancer DNS name; channel
clients reconnect through the configured endpoint instead of broker-discovered
addresses. The isolated execution gateway currently accepts `nats://` inside
the trusted private network. Native `tls://` endpoints are supported in
`trusted_shared` mode, where executors connect directly. Permit the native endpoint in
`networkPolicy.controlPlaneExtraEgress` and
`networkPolicy.executionGatewayExtraEgress`; the bundled broker's automatic
rules do not authorize arbitrary private endpoints.

Core NATS does not persist replies while the receiver is disconnected.
Acknowledgements and retries detect failed delivery; HTTP forwarding also
depends on the broker. Use `channels.transport: http` to select the
database-backed polling transport. No NATS workload is rendered in that mode.

The [channel end-to-end suite](/self-hosting/docker-compose/configuration/#test-the-channel-transport)
can also target a forwarded Kubernetes NATS Service. It runs the browser sender
against the Rust executor adapter with real broker authentication.

## Execution capacity

The default mode prepares clean, single-use Pod pairs:

```yaml
execution:
  isolationMode: per_run
  backend: http
  asyncBackend: redis
  queueName: exec:jobs:v3
  queueMaxWaitSeconds: 300
  credentialMarginSeconds: 120

executionManager:
  replicaCount: 2
  workerThreads: 2
  maxConcurrentExecutions: 20
  warmPoolSize: 4
  warmPoolCreationConcurrency: 2
  warmPoolMaxAgeSeconds: 600
  sandbox:
    memoryMb: 1024
    cpus: 1
    tmpMb: 256
    nodeSelector:
      flow-like.io/execution: "true"
  queueBridge:
    replicaCount: 2
    concurrency: 20
```

This example configures up to 40 active executions and eight additional clean
slots across the two managers, subject to resources and slot availability. Each
slot also has a separate gateway Pod. Provision execution nodes before raising
these values.

`workerThreads` sets each manager's Tokio worker count; it does not set workflow
concurrency. `queueBridge.concurrency` limits jobs a bridge can hold while waiting
or executing; the default 0 divides the managers' total capacity among the bridge
replicas. A large queue-consumer count does not create runner capacity.

## Time budgets

| Helm value | Default | Runtime variable |
| --- | ---: | --- |
| `executor.timeout` | 3600 s | `EXECUTION_TIMEOUT_SECONDS` |
| `executionManager.startupGraceSeconds` | 30 s | `EXECUTION_STARTUP_GRACE_SECONDS` |
| `executionManager.terminalGraceSeconds` | 60 s | `EXECUTION_TERMINAL_GRACE_SECONDS` |
| `executionManager.cleanupTimeoutSeconds` | 30 s | `EXECUTION_CLEANUP_TIMEOUT_SECONDS` |
| `execution.queueMaxWaitSeconds` | 300 s | `EXECUTION_QUEUE_MAX_WAIT_SECONDS` |
| `execution.credentialMarginSeconds` | 120 s | `EXECUTION_CREDENTIAL_MARGIN_SECONDS` |
| `storage.s3.stsSessionTtlSeconds` | 7200 s | `STS_SESSION_TTL_SECONDS` |

The API checks actual remaining credential lifetime against the execution, queue,
supervisor and safety budgets. The defaults require 4,140 seconds at checkout.
Requesting a longer STS session does not help if the provider returns a shorter
one. Adjust ingress and load-balancer timeouts when changing execution duration.

## Storage and Secrets

`storage.provider=s3` and `rustfs.enabled=true` select the bundled RustFS setup.
Public, internal and STS origins are distinct settings:

- `storage.s3.publicEndpoint`: signed object URLs used by browsers and runtimes.
- `storage.s3.internalEndpoint`: API LanceDB access; ordinary signed object requests use the public origin.
- `storage.s3.stsEndpoint`: private temporary-credential issuance.

Setup generates separate root, API and STS identities. Keep Secret values out of
ordinary values files and command-line `--set` arguments. See
[Storage](/self-hosting/kubernetes/storage/) and
[Secret contracts](/self-hosting/kubernetes/helm/#existing-secret-contracts).

Bundled Redis requires both `REDIS_PASSWORD` and a complete, URL-encoded
`REDIS_URL` in `redis.auth.existingSecret`. External Redis uses
`redis.enabled=false` with `redis.externalExistingSecret`; that Secret contains
`REDIS_URL`. Use `rediss://` and a trusted certificate chain for TLS.

For storage or API endpoints signed by a private certificate authority, configure
`global.trustBundle.configMapName`. The chart mounts the bundle and sets
`SSL_CERT_FILE`. Compiler images must contain the shared CA-loading HTTP client:
it adds that PEM bundle to public roots for storage, callbacks, key discovery
and staged-job downloads. Empty, unreadable, malformed or oversized bundles
(over 4 MiB) fail client construction. Certificate hostname checks, storage-origin
allowlists and network rules still apply. Updating the ConfigMap alone cannot
add this client behavior to an older compiler image.

## API, database and integrations

Configure API replicas with `api.replicaCount`, or enable `api.autoscaling` and
let the HPA own the count. With more than one replica, the chart spreads them
over nodes where it can and adds a PodDisruptionBudget that keeps all but one
running while nodes are drained. Background jobs coordinate through database
leases, so each runs once across replicas. Size `database.pool.maxConnections` and
`database.pool.minConnections` per API process; include maximum replicas and
rollout surge in the database's total connection budget.

Add extra configuration through `api.env` and `api.envFrom`. Avoid duplicating
chart-owned names such as `DATABASE_URL`, `REDIS_URL` or `BACKEND_KEY`.

The public hub configuration describes available features, but does not prove
that each integration has its credentials, workers or network routes. Review
those dependencies before advertising a capability to users:

| Capability | Additional setup |
| --- | --- |
| Microsoft Outlook and other Graph nodes | A connector OAuth registration, delegated Graph permissions and an API-side client secret. Application sign-in is separate. Follow [Microsoft Entra ID](/self-hosting/entra-id/). |
| Scheduled and external event sources | The source's worker or scheduler, credentials and delivery route. A sink listed in hub configuration does not deploy its worker. See [event sinks](/dev/sinks/). |
| Hosted models | Provider credentials and model catalog Bits with an access tier allowed by the user's plan. |
| Device hosting | Enrollment policy, trusted agent releases and connectivity, plus compatible storage for online project access. |
| Email events | A receiving domain and mail ingress, in addition to outbound notification delivery. |

Hosted-model provider credentials belong to the API's authenticated model proxy.
The chart's `llm.*` Secret references configure that proxy. Speech uses
`llm.openrouter`, `llm.openai`, `llm.groq`, `llm.mistral`, `llm.together`,
`llm.xai` or `llm.gemini`; hosted images use `llm.openrouter`,
`llm.cloudflare` or `llm.azure`. Set `enabled: true` and `existingSecret` for each provider
you use. The setup script creates these Secrets and references when the
corresponding provider variables are present in its environment. See the
[required Secret keys](/self-hosting/kubernetes/helm/#existing-secret-contracts)
and [speech and image catalog setup](/self-hosting/docker-compose/configuration/#hosted-speech-providers).

### Uploaded profile and app images

The API converts uploaded artwork during authenticated completion. The bundled
web and desktop clients use this path for account avatars, profile images, app
and suite artwork, course covers and registry package images. Kubernetes and
Docker Compose need no bucket notifications or separate media worker for these
uploads. Deploy the matching API and client updates together.

Completion accepts images up to 20 MiB, 8,192 pixels per edge and 16,777,216 pixels.
All completion routes support PNG, JPEG, WebP and GIF. App, course and package
artwork also supports BMP; account and profile upload preparation does not accept
BMP. Convert TIFF, ICO and raw AVIF to a supported format before upload. Account
and profile completion can still accept WebP already produced by a cloud worker.
The API decodes one image at a time per replica, applies orientation, and writes
WebP before changing the published metadata. Animated inputs become a still
image. Invalid images and failed uploads leave the previous artwork in place.
A metadata conflict requires reloading and selecting the image again.

Custom clients uploading app, template, widget, suite, course or package metadata
artwork must request the existing media upload URL with `completion=true`, PUT
the image to `signed_url`, then POST to that media route's
`/{upload_id}/complete` endpoint. Preserve the language and target query from
preparation. Completion checks the current user's write permission and the
pending upload's owner, metadata target and revision. Uploads expire after one
hour. Calling completion again is safe while its published image remains in use.

New artwork stages under `artwork-uploads/` in the private metadata bucket. The
API removes the staged source after publication; pending records and abandoned
uploads remain until storage cleanup. Previous published artwork is retained
because translations or templates can share it. Include that retention in
storage sizing and do not remove published objects without checking references.

Legacy clients that omit `completion=true` keep the previous direct-upload
contract. Non-WebP artwork from those clients still needs the separately
configured [AWS](/self-hosting/containers/),
[GCP](/self-hosting/gcp/workers/#workload-specific-settings) or
[Azure](/self-hosting/azure/workers/#file-and-media-workloads) media worker.
Administrator profile-template and Explore editors upload prepared images at
URLs that preserve their format. Course assets retain their explicit optimize
operation. Ordinary project-storage files are stored as uploaded.

### WASM compilation requests

The bundled compiler finishes its work before answering the API's HTTP request.
Package publication waits for that response. `COMPILER_HTTP_TIMEOUT_SECS` on the
API defaults to 660 seconds and accepts values from 10 to 3,600 seconds; invalid
values use the default. The separate connection timeout is 10 seconds.

Keep the API timeout above `compiler.timeoutSecs` plus the compiler's callback
retry budget. The defaults allow 600 seconds for compilation and about 42 seconds
for callbacks. This client setting does not extend the publication route's current
120-second API deadline or the browser's 135-second deadline. Synchronous
publication must finish within 120 seconds, and a shorter proxy timeout can reduce
that window further. Supporting larger packages requires a separate publication
deadline change or a supported queue backend with a deployed compilation consumer.
An HTTP 200 response that reports a failed compilation is an error, so the version
can leave the pending state.

Set an override through `api.env`:

```yaml
api:
  env:
    - name: COMPILER_HTTP_TIMEOUT_SECS
      value: "660"
```

### Internal embeddings with EmbeddingGemma 2

The optional `embeddings` chart component runs an **any-embedding** gateway and
one model worker inside Kubernetes. Workflow executors call the authenticated
Flow-Like API; only that API and the gateway receive the embedding service key.
The worker loads weights baked into its container image. It needs no external
object store, model download at startup, or GPU for the CPU configuration.

Use an execution-manager image that includes the exact authenticated
`POST /api/v1/embeddings/embed` callback route. Older manager images deny that
request before it reaches the API. Updating Helm values alone does not add
the route to an already built manager image.

The supplied model configuration is **`google/embeddinggemma-2`**, served under
the gateway alias `embeddinggemma-2`. It pins model revision
`914f7f89142e33e77833254d9c9b90c3cef7303b`. This is Google's Apache-2.0
multimodal embedding model with an 8,192-token context and 768-dimensional output.
See the [model card](https://huggingface.co/google/embeddinggemma-2) and
[pinned files](https://huggingface.co/google/embeddinggemma-2/tree/914f7f89142e33e77833254d9c9b90c3cef7303b).

**Plan capacity before enabling it.** The current any-embedding worker loads all
740 million parameters, including the image and audio encoders. Its CPU baseline
uses float32, about 3 GB for weights alone, plus Python, PyTorch, decoded inputs
and inference allocations. Chart defaults request 4 CPUs and 8 GiB RAM and cap
memory at 16 GiB, with batch size and encode parallelism both set to one. These
are trial allocations, not measured capacity for a customer workload. Leave
headroom on the selected node and measure peak memory and latency with realistic
documents before raising concurrency or using large media inputs.

Google supports loading only the text encoder at 270 million parameters, but
the current any-embedding worker does not expose that option. Sending only text
does not reduce its loaded weights. A smaller text-only runtime would require a
worker change; the chart does not substitute a different model. GPU execution
requires a separately built GPU image, an installed device plugin, a node with
available GPU capacity, and explicit resource settings. EmbeddingGemma 2 accepts
float32 or bfloat16; float16 overflows this model.

1. Prepare and review the **any-embedding** source checkout. Its CPU worker
   Dockerfile bakes the pinned model into `/app/model`. For an amd64 cluster,
   these commands build the gateway and worker on a builder with sufficient
   disk space. They do not deploy anything:

   ```sh
   docker buildx build --platform linux/amd64 --load \
     --file Dockerfile.gateway --tag any-embedding-gateway:reviewed .
   docker buildx build --platform linux/amd64 --load \
     --file Dockerfile.worker --tag embeddinggemma-2:reviewed \
     --build-arg MODEL_NAME=google/embeddinggemma-2 \
     --build-arg MODEL_REVISION=914f7f89142e33e77833254d9c9b90c3cef7303b \
     --build-arg MODEL_TYPE=multimodal \
     --build-arg SENTENCE_TRANSFORMERS_VERSION=6.1.0 \
     --build-arg TRANSFORMERS_VERSION=5.19.0 .
   ```

   Use the image architecture of your nodes. The model revision contains about
   1.53 GB of files; the finished image also includes the inference and media
   libraries. Record the source revision, build arguments and resulting OCI
   digests. Publish the verified images to your internal registry or preload
   them onto the selected nodes. No public image names or digests are assumed
   by this chart.

2. Create an existing Kubernetes Secret containing a random
   `INTERNAL_EMBEDDING_SECRET` value through your normal Secret-management
   process. Reference its name in values. Credentials do not belong in model
   Bits or public values files.

3. Add an installation-specific values file. Replace the image placeholders
   with the verified repositories and manifest digests:

   ```yaml
   embeddings:
     enabled: true
     existingSecret: internal-embedding-auth
     gateway:
       image:
         repository: registry.company.example/any-embedding-gateway
         digest: sha256:<GATEWAY_MANIFEST_DIGEST>
     worker:
       image:
         repository: registry.company.example/embeddinggemma-2
         digest: sha256:<WORKER_MANIFEST_DIGEST>
       nodeSelector:
         flow-like.io/embedding-capacity: "true"
   ```

   Label only a node with the required capacity, or omit `nodeSelector` after
   reviewing available resources. Render this file together with your existing
   site and image values before applying it through the normal deployment
   process. Enabling embeddings adds two Deployments, two ClusterIP Services,
   a model ConfigMap and network policies, and updates the API environment.
   The gateway and worker remain internal; no Ingress is created. Model workers
   use `Recreate` updates to avoid temporarily loading two full model copies.

4. Wait for both Deployments to become ready. Worker startup includes loading
   the model and a warm-up, with a 15-minute startup-probe budget. Inspect its
   logs and memory usage if it does not become ready. A gateway health response
   alone does not establish that inference works.

5. In **Admin → Bits**, create an **Embedding** Bit. Enable **Hosted embeddings**,
   select **Internal gateway**, and set its deployed model ID to
   `embeddinggemma-2`. Set the legacy **Model Provider** field to **Premium** so
   clients select server execution; that label does not select an external paid
   provider. Configure 768 vector dimensions, input length 8192, mean pooling,
   query prefix `task: search result | query: ` and document prefix
   `title: none | text: `. Keep the trailing spaces. Supply English catalog
   metadata and leave downloadable model files empty. The API resolves the
   endpoint and key from its server settings; do not enter either in the Bit.

6. Refresh **Settings → AI** and add the Bit to the active profile. Connect
   **Load Bit → Load Embedding Model → Embed Query** to test a short query,
   and use **Embed Document** for a document. Keep the same Bit and dimension
   for indexing and retrieval. Check that returned vectors have
   768 finite values and that the deployment reports successful requests.
   These checks qualify the deployed service; rendering the chart alone does
   not. Changing model, prefixes or vector dimension requires checking the
   compatibility of existing indexes.

The current worker returns normalized, full-width vectors. It does not expose
Matryoshka truncation through this gateway, so keep the Bit at 768 dimensions.
Text and inline media can stay entirely within the cluster. Worker network
policy permits no outgoing data connections; remote media URLs therefore fail.
Use the [embedding media preparation node](/nodes/ai/embedding/prepare-embedding-media/)
to supply supported inline media, and validate each needed modality separately.

The current any-embedding gateway also attempts a Google metadata token lookup
before falling back to an unauthenticated internal worker connection. Kubernetes
network policy blocks that metadata connection. The gateway still functions,
but its five-second lookup timeout and ten-second failure backoff can add latency
until the gateway provides an explicit local-worker authentication mode. No
Google credentials or metadata access are required. Rotating the shared Secret
requires restarting the API and gateway; changing its reference in Helm rolls
out both. Preserve the verified model images and their revision records for
recovery; these Deployments have no persistent model volume.
When generating an application-backup allowlist, include
`--exclude-component embedding-gateway --exclude-component embedding-worker`.
These inference services hold no application data. The helper still collects
their referenced ConfigMap and Secret names from the reviewed manifests.

### Azure-hosted model Bits

An Azure-hosted Bit is a catalog entry for an existing Azure model deployment.
The API sends model requests to Azure; Kubernetes runs the workflow and stores
its results. This does not deploy model weights into the cluster.

1. Copy the resource base endpoint and deployment name from Azure. Use a base
   URL such as `https://company.openai.azure.com` or
   `https://company.services.ai.azure.com`, without a project, deployment or
   operation path. Confirm that the deployment supports the intended Chat
   Completions, Responses or native SystemOne API. Chat and Responses use
   [Azure's v1 API](https://learn.microsoft.com/en-us/azure/foundry/openai/api-version-lifecycle),
   which does not require a dated `api-version` parameter.
2. Provide `HOSTED_AZURE_ENDPOINT` and `HOSTED_AZURE_API_KEY` through an
   API-only Kubernetes Secret. For a new installation, exporting both before
   `setup-config.sh` generates the Secret and its Helm reference. For an
   existing installation, create the provider Secret through your normal
   secret-management process and add this values override:

   ```yaml
   llm:
     azure:
       enabled: true
       existingSecret: flow-like-azure
   ```

   The referenced Secret must contain both keys. Keep the Azure key out of Bit
   parameters, hub JSON and ordinary values files. Reuse the installation's
   existing generated credentials; rerunning initial setup into a new directory
   also generates unrelated credentials and is not a provider-update procedure.
3. Use API images that contain Azure's `api-key` authentication and disabled
   redirects. Native workflows require executor support for the Bit's selected
   API surface, including hosted Azure Chat Completions and Responses. Decision
   models require Azure SystemOne support in both images. Isolated runners also
   need matching API and execution-manager images that support hosted-model callbacks. The gateway
   admits only the signed run's requests to the configured API origin; the API
   checks that the run is live and still has permission to execute in its app
   before reserving quota or calling the model. A source change or Secret update
   alone does not add that support to existing images. Apply the reviewed Helm change
   with the installation's existing values and qualified image pins. Permit the
   API to resolve and reach the Azure resource over
   HTTPS. A private Azure endpoint also needs network connectivity and private
   DNS from the cluster. Workflow runners use the Flow-Like proxy, so this
   hosted route does not need the Azure hostname in the runner's direct
   integration allowlist.
4. As an administrator with catalog write permission, create an **Llm** Bit,
   or **Vlm** for a vision-capable deployment. Select **Hosted: Azure**
   (`hosted:azure`), set the model ID to the **deployment name**, and choose the
   supported API surface. For `Decision-1.1`, use a **SystemOne** Bit with
   `api_surface: "SystemOne"`. It accepts typed `state` and `questions` requests
   through Flow-Like's `/api/v1/systemone`; the API forwards them to the resource's
   `/providers/microsoft/v1/systemone` endpoint. Chat and Responses use the
   resource's `/openai/v1` prefix.

   Choose a context budget within the verified deployment limit. A conservative
   lab setting such as 4096 tokens describes your configuration, not the vendor's
   maximum. Omit pricing when it is unknown. The access tier must appear in the
   intended user plan's `llm_tiers`; `params.tier: "FREE"` permits the example
   lab plan to use the model and does not make Azure usage free. See
   [first administrator setup](/self-hosting/kubernetes/scripts/#bootstrap-adminpy).

   The repository's `apps/backend/kubernetes/azure-models.example.json` includes
   dated prices and rating evidence for six example deployments. On 7 December
   2026, their EU Data Zone Standard base rates were:

   | Deployment | Input USD / million tokens | Output USD / million tokens |
   | --- | ---: | ---: |
   | GPT-6.2 Sol | 2.40 | 12.00 |
   | GPT-6.1 Terra | 1.20 | 6.00 |
   | Microsoft Decision 1.1 | 0.05 | Included |
   | Mistral Large 4 | 0.84 | 2.52 |
   | DeepSeek V4 Flash, April version | 0.21 | 0.56 |
   | Model Router | Routing fee plus selected model | Selected model rate |

   These are uncached, short-context list rates. Cache writes, cached input,
   long context, tax and negotiated discounts can change the invoice. The JSON
   records the exact source URLs and DeepSeek Retail Prices API meter IDs. Check
   the deployment SKU and current rates before import. Model Router deliberately
   has no fixed tariff: Azure charges a routing fee and the model that answers,
   which Flow-Like's fixed token tariff cannot reproduce. See
   [Microsoft's router billing explanation](https://learn.microsoft.com/en-us/azure/foundry/openai/concepts/model-router-faq#how-is-model-router-billed).
5. In **Settings → AI** (`/settings/ai`), refresh the catalog and choose
   **Add to Profile** for each model you want to test. LLMs appear under
   **Chat & reasoning**; SystemOne models appear under **Decisions**. Publishing
   a Bit does not add it to users' profiles. These hosted Bits have no model
   files to download. Scripted imports must also publish English display
   metadata; see [catalog-models.py](/self-hosting/kubernetes/scripts/#catalog-modelspy).
6. Create a test board with remote execution and use **Bit → Load Bit** to
   select the exact model from your profile. Connect its output as follows:

   | Model | Node to test |
   | --- | --- |
   | Llm or Vlm | **AI / Generative → Invoke Simple** or **Invoke Model** |
   | SystemOne | **AI / Decisions → SystemOne Choice** or **Invoke SystemOne** |

   **Find Model** selects from the profile using its preferences; it does not
   guarantee a particular deployment when several are available. **Find Decision
   Model** selects a SystemOne model. Decision models use typed questions and
   do not appear in the ordinary chat model picker.
7. Send a short, non-sensitive prompt, or one typed choice question for a
   Decision model. Check the returned answer, completed execution and usage
   accounting. Repeat for each deployment you intend to offer. A non-streaming
   test covers that request path; test streaming, tools and vision separately
   when users need them. Direct Azure requests also leave the Flow-Like API,
   runner authorization and board execution untested.

The hosted Azure implementation currently uses an API key. Entra application
sign-in does not supply model credentials or configure Azure workload identity.
Multiple deployments in the configured resource can have separate Bits; this
Helm connection supplies one resource endpoint and key pair.

### Notifications and email events

Outgoing notifications and inbound email events need separate configuration.
The API's `mail` provider sends notifications. Email events and bots also need
`mail_automation`, a receiving domain and an ingress service that delivers mail
to the API. Turning on an email sink flag alone does not provision these pieces.

The Kubernetes API build includes SendGrid and SMTP sending. A configured
SendGrid account can send notifications and mail from event addresses after
domain authentication and mail automation setup. Its Inbound Parse webhook
format has no Flow-Like adapter, so an outbound SendGrid connection does not
enable receiving.

For SMTP notifications, follow the [SMTP configuration procedure](/self-hosting/docker-compose/mail/#smtp-notifications).
It covers the `mail` hub configuration, API-only Secret references, explicit
STARTTLS or implicit TLS, and delivery verification. This does not require the
inbound mail overlay. The same guide explains the [KumoMTA mail-edge option](/self-hosting/docker-compose/mail/#a-public-mail-edge-with-kumomta)
and Azure's outbound SMTP restrictions before provisioning a public relay.

To retain message storage in Kubernetes, connect the customer's mail gateway
to the repository's Postfix and `mail-ingress` services. The
[inbound email guide](/self-hosting/docker-compose/mail/) describes recipient
validation, LMTP delivery, sending and filtering requirements. The current Helm
chart does not deploy those services; Kubernetes workloads, persistent mail
queue storage, network policy and the approved SMTP ingress route still need
to be supplied. An internal-only cluster needs a reachable mail edge or a
private route from the customer's existing gateway.

The existing [SES integration](/self-hosting/aws/operations/#email-automation)
uses temporary AWS S3 storage, SNS and Lambda. It also needs an API image built
with `ses`, scoped AWS access and connectivity from the ingress Lambda to the
API. Its mail sender and receipt reader use the default AWS credential chain;
when those credentials belong to RustFS, SES requires a separate credential
integration before it can work. Choose that path only when those external
dependencies fit the deployment.
Azure Communication Services does not support Flow-Like's dynamic event-address
sending or inbound adapter in the current implementation.

### Device hosting prerequisites

Device enrollment needs `standalone.enabled`, valid enrollment limits, backend
signing keys, the device database migrations, reachable WSS signaling and a
signed release manifest trusted through `standalone.release_trust`. Set
`standalone.api_base_url` when the public API differs from the hub origin.
The **Devices → Hub status** checks identify missing prerequisites. Follow
[device setup](/devices/setup/) and test connectivity from the device's network.
Signaling coordinates connections; it does not supply a TURN relay when direct
peer connectivity fails.

Online project storage is a separate requirement. The current S3 device-storage
path rejects RustFS and custom STS endpoints for `DeviceExecute` credentials.
These short-lived credentials grant a device access to a project's content.
Enabling enrollment on a RustFS installation therefore does not enable that
storage path. Keep the provider check in place; supporting RustFS requires an
implementation and tests for the device's scoped access and expiry. This limit
does not describe local-only device services or ordinary Kubernetes executions.

### Integration network access

Runner Pods receive execution capabilities for the model proxy. Grant direct
HTTPS integrations with exact hostnames in
`executionManager.allowedHttpsHosts`. Integration destinations that resolve to
private or reserved addresses are rejected even if a NetworkPolicy permits them.
Use `networkPolicy.executionGatewayExtraEgress` for required private object-store
endpoints.

For multiple signaling replicas, set `signaling.fanoutMode=redis`, exact browser
origins in `signaling.allowedOrigins`, and the deployment's WSS endpoint in the
runtime hub configuration. See [Realtime signaling](/self-hosting/signaling/)
for authentication, fanout and client/server rollout compatibility.

## Review effective configuration

```bash
helm get values flow-like -n flow-like
kubectl describe deployment flow-like-api -n flow-like
kubectl describe deployment flow-like-execution-manager -n flow-like
```

Use the [deploy helper](/self-hosting/kubernetes/scripts/#deploysh) to validate the
same ordered values files before applying an update. For trusted-only local
workflows, `execution.isolationMode=trusted_shared` and
`execution.asyncBackend=http` select the reusable executor pool. That mode does
not provide per-execution tenant isolation.
