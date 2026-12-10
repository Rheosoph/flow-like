---
title: Prerequisites
description: Tools, cluster capabilities, images, and external services required by the Helm chart.
sidebar:
  order: 11
---

Prepare the cluster's execution boundary and storage before deploying the chart.
The default `per_run` mode requires Linux execution nodes with gVisor and Cilium.
For fresh NixOS machines, start with the
[NixOS cluster bootstrap](/self-hosting/kubernetes/nixos/), which prepares a
static-IP node before the application installation.

## Build and operator tools

Install Helm, a compatible `kubectl`, Python 3 and OpenSSL. Install Docker with
BuildKit if you will build the application images yourself. Python runs
configuration and deployment helpers; execution supervision,
gateway enforcement and the slot adapter run in Rust.

The self-hosted images are published publicly to `ghcr.io/rheosoph` for AMD64
and ARM64, so a build machine and registry login are optional. Building
yourself requires the Flow-Like repository, Docker and permission to push to a
registry reachable by the cluster. Configure `global.imagePullSecrets` for
forks, private mirrors and the private Cloud packages. Isolated execution
requires immutable manager and executor image digests; `resolve-images.py`
reads them from the registry and `build-images.sh` records them after a push.

## Execution nodes and Cilium

Provide:

- A working `runsc` runtime handler on eligible Linux nodes.
- A matching Kubernetes RuntimeClass, normally named `runsc`.
- Cilium with policy enforcement enabled, Kubernetes NetworkPolicy support and
  `allow-localhost=policy`.
- A completed Cilium DaemonSet rollout and the CiliumNetworkPolicy CRD.
- CPU and memory for active executions plus the warm reserve and gateway Pods.

Creating a RuntimeClass object only names an installed handler. The Helm chart
does not install gVisor or configure the container runtime.

For AMD64 execution nodes, expose AVX and AVX2 CPU instructions to the guest.
The NixOS Proxmox adapter uses `x86-64-v3` by default; a hypervisor's older
virtual CPU model can hide instructions that its physical processor supports.
Check `lscpu` inside every eligible node, then test the exact executor image
under the configured RuntimeClass. A Ready API or a working executor on one
node does not establish that the image can start on the other nodes. An
executor exiting with code 132 before startup can indicate an unsupported
CPU instruction. ARM64 images require their own platform and runtime checks.

Standard Kubernetes NetworkPolicy permits traffic to the local node. The chart
therefore requires Cilium deny rules for node, Kubernetes API and metadata
destinations. The deploy helper checks Cilium configuration. Each warm slot also
checks a reachable gateway and prohibited endpoints before accepting tenant
input. These checks supplement live isolation tests; they do not cover every
possible network path.

See [Security](/self-hosting/kubernetes/security/) for namespace and policy
ownership requirements. A local k3d cluster does not provide this boundary;
its helper requires explicit `trusted_shared` mode.

## Persistent services

A default StorageClass, or explicit storage classes, must satisfy the enabled
RustFS, Redis, database and monitoring PVCs. Size them for retained objects,
execution state, queue claims and metrics.

RustFS and its private metadata, content and log buckets are provisioned by the
chart. An external object store is optional. Any replacement used by isolated
execution must support the required prefix-scoped temporary credentials and a
bucket-only public data endpoint.

The internal CockroachDB workload is a single-node evaluation database with TLS.
For production, prepare an externally operated PostgreSQL or CockroachDB service
and a complete `DATABASE_URL`. Here, external means outside the Flow-Like Helm
release; a database operator can run that service in the same Kubernetes cluster.
External Redis is supported through a Secret
containing an authenticated `REDIS_URL`.

## Public endpoints and identity

Choose the browser origins for the web application, API and S3 object gateway.
The S3 origin must resolve and be reachable from both browsers and Pods; presigned
URLs are bound to that exact host and path.

Prepare an ingress controller and certificates for public HTTPS endpoints.
Configure the API's hub and OIDC settings in the host-side JSON file selected by
`FLOW_LIKE_CONFIG_FILE` before running setup. Setup stores it in a Kubernetes
Secret that the API reads at startup. Keep credentials in managed Secrets and
use secret references for OAuth client secrets.

Optional features may require Metrics Server for HPAs, Prometheus Operator CRDs
for ServiceMonitor resources, and additional network rules for external database,
Redis, DNS or private integration endpoints.

Continue with [Installation](/self-hosting/kubernetes/installation/). The setup
helper generates matching execution keys and separate service credentials.
