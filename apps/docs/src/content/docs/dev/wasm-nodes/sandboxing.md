---
title: Sandboxing & Permissions
description: Understand Flow-Like's WASM isolation, capability checks, consent, and limits
sidebar:
  order: 26
  badge:
    text: Important
    variant: caution
---

WASM nodes run inside Wasmtime. It isolates memory and lets Flow-Like meter
execution and gate host functions. By default, Flow-Like also asks for consent
before running sideloaded packages.

![Conceptual view of a third-party WASM node contained in a sandbox, with approved paths to network, scoped storage, and configured models](../../../../assets/WasmSandbox.webp)

## What the sandbox provides

| Boundary | Current behavior |
| --- | --- |
| Linear memory | A module cannot directly address the host process's memory |
| Filesystem | No host directory is preopened as a general-purpose filesystem; storage access uses Flow-Like host functions |
| Host functions | Variables, cache, storage, streaming, models, OAuth, A2UI, functions, and network operations are capability-checked |
| CPU work | Wasmtime fuel metering bounds instruction use |
| Wall time | Epoch interruption enforces the configured timeout |
| Memory | Store limits apply the package memory tier |
| Catalog identity | A placed WASM node must resolve to an installed package ID |

WASM execution is **not deterministic by default**. Nodes can access time and
randomness, and permitted nodes can call networks, storage, models, and other
stateful host services.

:::caution
For Component Model runtimes, the current linker inherits stdio and the executor
process environment so language runtimes such as C# and TypeScript can start.
Do not treat the WASM boundary as protection for secrets placed in executor
environment variables. Keep executor environments minimal and use scoped
Flow-Like host services for data a node legitimately needs.
:::

## Per-node permissions

Each node exports its own permission labels. The loader converts those labels
to runtime capabilities. The desktop loader for installed packages then layers
the package's memory and timeout limits and its `allowed_hosts` list on top. The
server executor does the same with the permissions the API sends for each pinned
package.
The manifest cannot add or remove capabilities.

| Permission | Protected capability |
| --- | --- |
| `network:http` | HTTP host access |
| `network:websocket` | WebSocket access |
| `network:tcp` | TCP sockets |
| `network:udp` | UDP sockets |
| `network:dns` | DNS lookups |
| `storage:read` | Read through Flow-Like storage host functions |
| `storage:write` | Write and delete through storage host functions |
| `database:read` | Read from wired database and SQL session pins |
| `database:write` | Modify rows through wired database pins |
| `variables` | Read and write flow variables |
| `cache` | Read and write execution cache |
| `streaming` | Emit streaming output |
| `models` | Invoke configured model host functions |
| `a2ui` | Use A2UI host functions |
| `oauth` | Request configured OAuth tokens |
| `functions` | Call functions or subflows |

There are no current `storage:node` or `storage:user` node-permission labels.
Storage scope is represented by the `FlowPath` values provided to the node and
the credentials behind the host service. The sandbox gates the node, user,
upload, and cache directories on one storage capability, so the store lists all
four for a package whose nodes declare `storage:read` or `storage:write`.

Storage host functions check object-key prefixes against the current app, user,
or supplied `FlowPath` grant. Local storage operations open each directory and
file without following symlinks, and retain directory handles while reading,
writing, listing, publishing, or aborting uploads. Listings omit symlinks;
explicit access through one fails, including links to another folder within
the same store. Projects must provide ordinary files and directories for these
operations.

WASM storage does not return local asset URLs, which would reopen filesystem
paths later. Desktop widget resources receive bytes through the protected
storage backend; remote resources continue to use authorized HTTPS URLs.

A node with no declared permissions receives none of the protected Flow-Like
capabilities in this table. It can still read its input pins, write outputs,
log, access runtime metadata, and use baseline facilities supplied by its ABI.

### Network enforcement detail

Core-module host functions check their capability before performing a protected
operation. Component Model nodes also receive WASI interfaces. In the current
linker, any network capability enables the WASI networking context, while
specific Flow-Like network host functions still check their capability.

The desktop loader for installed packages and the server executor copy the
manifest's `allowed_hosts` and resource tiers into each node's execution
configuration. The list is checked for WebSocket connects, for the Flow-Like
HTTP host function and for WASI sockets, where the destination IP address is
compared with it. With a non-empty list the HTTP host function returns a
redirect to the node instead of following it, and the standard `wasi:http`
interface is not linked. Host names are compared as written, so a list does not
replace network egress restrictions at the executor or cluster boundary when
destinations must be constrained.

## Declare only required permissions

In the Rust SDK, permissions are attached to the node definition:

```rust
fn get_node(&self) -> NodeDefinition {
    let mut node = NodeDefinition::new(
        "fetch_data",
        "Fetch Data",
        "Downloads data from an API",
        "Integrations/HTTP",
    );

    // Add pins...
    node.add_permission(NodePermission::NetworkHttp);
    node
}
```

Python and TypeScript SDKs export the same serialized labels:

```python
permissions = ["network:http"]
```

```typescript
node.addPermission("network:http");
```

Do not request capabilities “just in case.” The UI displays the union of
permissions used by each package's nodes in the board.

Resource tiers, the host allowlist, and OAuth scopes remain in
`flow-like.toml`. Capability flags are not authored there; the registry derives
the store's capability listing from the node definitions. See the
[manifest reference](/dev/wasm-nodes/manifest/) for the exact division between
manifest settings and node permissions.

## Consent before execution

A platform admin can [approve an app's interfaces](/dev/package-widgets/network/#platform-approval)
for everyone. This skips the WASM warning for Page, chat and form runs in that
app. The board editor still checks consent. Approval leaves the sandbox limits
and each node's capabilities unchanged.

When a run needs consent, the dialog lists the packages and the available choices.

- package IDs;
- permissions aggregated by package;
- **Run once**;
- **Trust for this board**;
- **Always trust**, which remembers each package ID across boards.

The choices are stored in browser/local app storage under
`wasm-consent-board-*` and `wasm-consent-package-*` keys. Consent is a local UX
decision; it does not grant extra runtime capabilities.

The current dialog does not expose an event-specific trust button.

Trust is keyed by package ID, not package version. Updating a package under the
same ID does not automatically ask for consent again, so review package updates
before installing them.

## Resource limits

The package manifest selects memory and timeout tiers. The runtime also applies
fuel and structural Wasmtime limits. Exact defaults and presets live in
`packages/wasm/src/limits.rs`.

Resource limits reduce the impact of runaway code, but they are not a billing
or abuse-prevention policy by themselves. A permitted node can still perform
expensive network or model operations before its local execution limit is
reached.

## Author checklist

- Give each node a stable name and an accurate permission list.
- Request storage write only when the node actually writes or deletes data.
- Treat OAuth tokens and model inputs as sensitive.
- Batch small host calls where possible.
- Validate URLs and untrusted response data.
- Avoid logging secrets or entire credential-bearing payloads.
- Test denial paths: a missing permission should fail safely.
- Keep package memory and timeout tiers as small as practical.

## Operator checklist

- Run untrusted packages in a dedicated executor environment.
- Keep executor environment variables free of unrelated secrets.
- Restrict outbound network access with container or Kubernetes policy when
  destination control matters.
- Give executor storage credentials only the scope required for execution.
- Pin and review package versions.
- Monitor timeout, fuel, memory, network, model, and storage failures.

## Frequently asked questions

**Can a WASM node access an arbitrary host directory?**

No host directory is preopened for general file access. Nodes use Flow-Like
storage host functions and `FlowPath` values when granted storage permissions.

**Does approving a package bypass the sandbox?**

No. Consent allows execution to proceed; runtime capabilities still come from
the node definition.

**Does no-permission mean fully deterministic pure computation?**

No. It means no protected Flow-Like capabilities. Baseline ABI facilities,
logging, runtime metadata, time, or randomness may still be available.

**Can trust be revoked?**

Yes. Remove the relevant `wasm-consent-board-*` or
`wasm-consent-package-*` entry from local storage, or clear the application's
local data.

## Related

- [Package Manifest](/dev/wasm-nodes/manifest/)
- [Component Model vs Core Modules](/dev/wasm-nodes/runtime-models/)
- [WASM Nodes Overview](/dev/wasm-nodes/overview/)
