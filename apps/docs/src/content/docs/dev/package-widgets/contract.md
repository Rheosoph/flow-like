---
title: Package widget contract
description: Define typed inputs, events, queries, capabilities, and host communication
---

A package widget's contract is the interface between its JavaScript and the
Flow that hosts it. Inputs carry values into the widget, events carry
notifications out, and queries let the Flow request a result or an acknowledged
state change. The bundler extracts `contract.json` from TypeScript types in
`widget.config.ts`.

Start with the [counter package](/dev/package-widgets/overview/) to build and
preview this contract.

## Define inputs, events, and queries

```typescript title="widget.config.ts"
import { defineWidget } from "@flow-like/widget-sdk";

interface Inputs {
  /** Widget headline @default "Hello from Vanilla TS" */
  title: string;
  /** Counter start value @minimum 0 @maximum 100 @default 0 */
  count: number;
}

interface Events {
  increased: { value: number };
}

interface Queries {
  getCount: { args: void; returns: number };
}

export default defineWidget<Inputs, Events, Queries>({
  id: "hello-widget",
  name: "Hello Widget",
  description: "A counter with typed inputs and events",
  sizing: { defaultHeight: 240, resizable: true },
});
```

| Declaration | Effect |
| --- | --- |
| Required input with `@default` | Supplies the initial preview value and generated pin default |
| Optional input (`field?: T`) | Allows the host to omit that input |
| String union | Creates enum choices |
| `@minimum`, `@maximum` | Defines numeric bounds |
| Event payload | Validated value sent with `bridge.emit()` |
| Query `args` and `returns` | Validated request and response for `bridge.onQuery()` |
| `void` payload or query argument | Produces a null schema |
| Query with `@mutation` | Requires a live acknowledgement for a state-changing call |

Non-optional inputs without defaults produce a build warning. Keep widget IDs,
input names, event names, and query names stable after consumers bind them.
Review compatibility when changing their types or required fields.

## Mount and communicate

```typescript title="bridge.ts"
import { mountFlowWidget } from "@flow-like/widget-sdk";
import widget from "./widget.config";

const bridge = mountFlowWidget(widget);
let count = bridge.$props.get().count;

bridge.$props.subscribe((props) => {
  count = props.count;
});
bridge.onQuery("getCount", () => count);

function increment() {
  count += 1;
  bridge.emit("increased", { value: count });
}
```

Call `increment()` from your UI's click handler. The host delivers input
updates through `$props`; an emitted event only requests the page's configured
action. Widgets do not start arbitrary workflows directly.

The SDK performs the `flw/1` handshake through `postMessage`, validates values,
and applies host theme tokens to the document. Use CSS variables such as
`var(--background)`, `var(--foreground)`, and `var(--primary)`. The host can
change the theme while the widget is open. The bridge reports height changes
unless the contract sets `sizing.resizable: false`.

React uses the optional `@flow-like/widget-sdk/react` hooks, including
`useWidgetProps(bridge)` and `useWidgetTheme(bridge)`. Other frameworks can
subscribe to the bridge's stores with their nanostores bindings.

### While the page is in the background

Flow-Like keeps an app's page mounted for up to 30 minutes after the user
opens another part of the product, so coming back shows it at once. Your widget
keeps running in that time, and its `document.visibilityState` stays
`visible`. Its events start the page's actions only shortly after something
the user or the host set off:

- within 5 seconds after the user left, so a debounced save still lands;
- within 5 seconds after its `init` following a reload, or after the result of
  an upload;
- within 5 seconds after a run answered with a query or new inputs, at most
  five times while the page is away.

The host drops every other event and does not replay it when the user returns.
A widget that polls or reports usage on a timer goes quiet until then, and a
dropped request gets no reply.

## Connect a Flow

| Flow node | Contract use |
| --- | --- |
| **Instantiate Widget** | Creates an instance and exposes its typed input pins |
| **Update Widget Inputs** | Sends a partial update to a mounted package widget |
| **Query Widget** | Calls a named query with its argument and result schema |

For a state-changing query, annotate the query declaration:

```typescript
interface Queries {
  /** @mutation */
  setCount: { args: { value: number }; returns: void };
}
```

Register its handler with `bridge.onQuery("setCount", ({ value }) => {
count = value; })`. A mutation needs the live widget to acknowledge the call;
test unmounted and disconnected cases in the Flow as well as successful calls.

## Geometry, model, and file values

Use the SDK's `GeoPoint`, `GeoLineString`, `GeoPolygon`, or other geometry
types to produce native Geometry pins. Coordinates use two-dimensional WGS 84
GeoJSON in `[longitude, latitude]` order. Feature and FeatureCollection
wrappers are outside this contract. See [Geometry](/reference/geometry/).

For model values, use `LlmHistory`, `LlmResponse`, and `LlmResponseChunk`.
Their contract schemas match Flow-Like's model nodes. Arrays keep their
collection shape; `@uniqueItems true` marks set inputs, and `Record<string, T>`
represents maps. An explicit nullable union remains JSON-shaped.

For a file the viewer uploaded, use `WidgetFile`, the handle that
`bridge.uploadFile()` returns. The contract marks it as
`{"type":"object","x-flow-like-type":"file"}`, also as an array element. Only
event payloads may carry it: the host replaces each handle with the stored
file before the event reaches the Flow, and the bundler rejects `WidgetFile`
in inputs and queries. In the Flow, **Uploaded File to Path** turns the file
into a FlowPath. Copy it to permanent storage when the app keeps it; temporary
files expire after about 32 days. Limits and error codes are in the SDK's
[Host uploads](https://github.com/Rheosoph/flow-like/tree/dev/packages/widget-sdk#host-uploads)
section.

The bundler inlines schema references. Recursive types cannot be represented;
keep transport values finite and serializable.

## Capabilities and contract versions

The `capabilities` object opts into `workers`, `wasm`, `threads`, `media`,
`microphone`, [`motion`](#device-motion-and-tilt),
[`location`](#location), [`camera`](#camera), `downloads`, `links`,
`uploads`, `storage`, and
[realtime channels and rooms](#realtime-channels-and-rooms). Every capability is
off unless the contract declares it and the viewer grants it. `storage` lets the widget keep
data with `bridge.storage`: the host stores it on the viewer's device for each
app, package and user, and the viewer can delete it in Settings › Storage
([Host storage](https://github.com/Rheosoph/flow-like/tree/dev/packages/widget-sdk#host-storage)).
`uploads` lets the widget hand files to the host
with `bridge.uploadFile()`. `links` lets external links open in a new browser
tab (`<a href="https://…" target="_blank" rel="noopener noreferrer">` or
`window.open` on a click); `$capabilities.links` tells the widget whether it was
granted. These declarations affect the host sandbox and
user consent. They do not grant network destinations. Declare those in `csp`
purpose groups as described in [Network access](/dev/package-widgets/network/).

### Device motion and tilt

A widget runs in a sandboxed frame, so the browser does not send it
`deviceorientation` or `devicemotion` events. Declare `motion: true` and read
the sensors through `bridge.motion`. Flow-Like reads them on the host and sends
the widget rounded values.

```ts
const stop = bridge.motion.listen(
  ({ beta, gamma, accelerationIncludingGravity, screenAngle }) => {
    // beta: front-to-back tilt, gamma: left-to-right tilt, in degrees
  },
  { rateHz: 60 },
);
bridge.motion.$state.subscribe(({ status }) => {
  // idle, starting, permission, active, paused, unavailable or denied
});
```

- Flow-Like sends each new reading as the sensor reports it, at most `rateHz`
  times a second (1 to 60, 20 by default). Ask for 60 for games that steer by
  tilt. Values are rounded to 0.1° and 0.1 m/s². Rotation rate is not
  available.
- Readings stop while the widget is off screen, its page is in the background
  or the app is hidden (`paused`), and while the viewer types in a field
  outside the widget.
- `beta` and `gamma` use the device's axes. Use `screenAngle` to adjust them
  when the screen is in landscape.
- iOS asks the viewer for motion access once. If the system only accepts the
  request from a tap, the status is `permission` and Flow-Like shows an
  **Allow** button over the widget.
- Desktops and devices without sensors report `unavailable` after about three
  seconds. Offer another control, such as dragging or arrow keys.
- When the last listener unsubscribes, the host stops reading the sensors.

### Location

Declare `location: true` and ask for one position at a time:

```ts
try {
  const { latitude, longitude, accuracy } = await bridge.location.current({
    highAccuracy: false, // true asks for GPS-level accuracy
    maximumAgeMs: 60_000, // accept a cached fix up to a minute old
    timeoutMs: 10_000,
  });
} catch (error) {
  // error.code: not-granted, paused, busy, denied, timeout, unavailable, ...
}
```

- The viewer always grants `location` themselves. An app owner's approval of
  the app's interface does not cover it.
- The system also asks once whether Flow-Like may use the location.
- One request runs at a time, and only while the widget is on screen.
  Leaving the screen ends it with `paused`.
- Pass `signal` to cancel a request. There is no continuous tracking; call
  `current()` again when you need a new position.

### Camera

Declare `camera: true` and call `capturePhoto()` from a tap in the widget.
Flow-Like opens its own camera view; the widget never sees the live picture,
only the photo the viewer takes.

```ts
button.addEventListener("click", async () => {
  const photo = await bridge.camera.capturePhoto({
    facing: "environment", // or "user"; the viewer can switch
    maxSize: 1600, // longest edge in pixels, 160 to 4096
    quality: 0.85, // JPEG quality, 0.5 to 0.95
  });
  const blob = new Blob([photo.bytes], { type: photo.mimeType });
});
```

- A call that does not follow a tap in this widget fails with `needs-tap`, so
  a widget cannot reopen the view after the viewer closed it.
- Closing the view rejects with `cancelled`. A refused system permission
  rejects with `denied`.
- Photos are JPEG, at most 16 MiB.

### Copy, share, full screen and other tap actions

`bridge.device` runs things any web page may do after a tap. They need no
capability, so the consent dialog does not list them. Check
`bridge.$capabilities.get().device` to see what this host supports.

```ts
copyButton.addEventListener("click", () => bridge.device.copyText(code));
shareButton.addEventListener("click", () =>
  bridge.device.share({ title: "My score", url: "https://example.com/42" }),
);
playButton.addEventListener("click", async () => {
  await bridge.device.setFullscreen(true);
  await bridge.device.keepAwake(true);
});
bridge.device.haptic("success");
bridge.device.$state.subscribe(({ fullscreen, awake }) => {});
```

- Each call except `haptic` must come right after a tap, or it fails with
  `needs-tap`. Make the call in the click handler, before any slow work.
  `copyText` and `share` also need the tap to land in this widget.
- `share` accepts a title, text and an `http(s)` address, up to 4096
  characters each. Closing the share sheet rejects with `cancelled`.
- Full screen uses the system's full screen where the app may. Elsewhere, for
  example in the iOS app, the widget fills the app window and Flow-Like shows
  an exit button in the corner. Full screen ends when the widget leaves the
  screen.
- `keepAwake(true)` keeps the screen on while the widget is on screen. The
  host lets go when the widget leaves the screen and takes the lock again when
  it returns.
- `haptic()` vibrates briefly after the viewer has tapped the page once.
  iOS has no web vibration, so `haptics` is `false` there and calls do
  nothing.
- Turning full screen or the wake lock off never needs a tap.

### Realtime channels and rooms

Use a **channel** to update a dashboard when a workflow finishes. Use a
**room** to exchange live data between viewers, such as pen strokes and cursor
positions. The host manages the connections. Neither option needs a widget CSP
entry for the hub or signaling server.

1. Declare the capabilities your widget uses in `widget.config.ts`. Set
   `realtime: true` to subscribe, add `realtimePublish: true` to send channel
   messages, or set `realtimePeers: true` to join WebRTC data rooms.
2. Publish the package and add it to an online app. In **Project settings →
   Realtime**, an owner or admin creates a channel or room and selects the
   widget and exact package version. Names accept 1–64 ASCII letters, digits,
   hyphens or underscores. The same name in another app identifies a separate
   resource, even for the same viewer.
3. Choose an audience. A personal resource is separate for each member.
   Shared resources can include all members, a role, or selected member IDs.
   The viewer also needs permission to execute Events. For a channel, select
   the Events that may publish. Allow a widget to publish only if you want
   viewers to be able to send messages themselves.
4. Open the app as a signed-in member and approve the widget permissions.
   Wait for the corresponding flag in `bridge.$capabilities` before connecting.
   Standalone mode, previews and offline apps cannot open platform sessions.

The [realtime example package](https://github.com/Rheosoph/flow-like/tree/dev/examples/widget-realtime)
contains two widgets. To try **Live Orders**, bind `live-orders` to an
`orders` channel. Add **Publish Realtime Message** to an allowed server Event,
set **Channel** to `orders`, and pass
`{"orderId":"A-1042","amount":64.5,"status":"paid"}` as **Data**.
Leave **User** empty for shared channels. A personal channel defaults to the
run's user. A run without a user must name an app member.

```ts
const orders = await bridge.realtime.subscribe("orders", (event) => {
  if (event.type === "reset") console.info("Reload the order list")
  if (event.type === "message" && event.sender.type === "workflow") {
    console.log(event.id, event.sender.id, event.data)
  }
})
window.addEventListener("pagehide", () => orders.close(), { once: true })
```

For a writable subscription pass `{ publish: true }` as the third argument
and call `await orders.publish(data)`. The host supplies the sender separately
from the payload. A workflow sender ID identifies the Event. A widget sender
ID is the viewer's pseudonym for that channel. Treat payload fields as
untrusted input, including any field named `sender`.

The first subscription receives up to 32 recent messages. During a connection
loss the host resumes from its last cursor. Each member's channel retains up
to 256 messages for one hour. On `reset`, refresh the underlying app data
because the retained messages may no longer cover the gap. A publication
can reach at most 128 members. Success confirms storage. Viewers may
process the update later.

For **Whiteboard**, bind `whiteboard` to a shared room named `whiteboard`.
Open it in two supported browsers. Each peer can connect to eight other peers.
WebRTC may reveal network addresses to participants. Rooms carry live JSON
and presence without a stored history.

```ts
const room = await bridge.realtime.join("whiteboard", (event) => {
  if (event.type === "message" || event.type === "presence") {
    console.log(event.peerId, event.data)
  }
})
await room.setPresence({ cursor: { x: 8, y: 12 } })
await room.broadcast({ stroke: [[8, 12], [12, 14]] })
// Use room.send(peerId, data) to reach one connected peer.
window.addEventListener("pagehide", () => room.close(), { once: true })
```

Listen for `joined`, `left` and `closed` to keep participant lists current.
Each widget document can open eight sessions. Messages accept up to 16 KiB
of UTF-8 JSON and presence accepts 1 KiB. Close unused handles. The host
closes sessions when the page is parked, permissions change or the account
changes. Open a new handle when access returns. Saving the app's realtime
settings rotates all its channel and room IDs and starts new message histories.

### Threads and shared memory

`threads` gives the widget's frame cross-origin isolation, so it can use
`SharedArrayBuffer`, `Atomics.wait` in workers, and shared-memory WebAssembly
threads, for example Rust built with atomics and `wasm-bindgen-rayon`. It needs
`workers` (the bundler and the registry reject `threads` without it) and, for
WebAssembly threads, `wasm`:

```typescript title="widget.config.ts"
capabilities: { workers: true, wasm: true, threads: true },
```

The viewer sees it as **Parallel threads** in the permission dialog. It is off by
default, granted per widget, and stripped from previews.

When the viewer grants it, the host serves that widget's document with
`Document-Isolation-Policy: isolate-and-credentialless` and puts
`allow="cross-origin-isolated"` on its frames. Only the widget document is
isolated. The app page keeps its headers and nothing changes for widgets
without the capability. `credentialless` means images, fonts and other
cross-origin `no-cors` requests load without cookies instead of needing a
`Cross-Origin-Resource-Policy` header from every site, so approved `csp` sources
keep working. Requests that need cookies from another site do not work in an
isolated frame.
In `flow-like-widgets dev` the dev server sends the same header for that widget,
so local development matches production.

Rules for widgets that use it:

- **Chromium-based hosts only.** `Document-Isolation-Policy` works in Chrome,
  Edge and the Windows desktop app (WebView2). Safari, WebKit webviews
  (macOS and Linux desktop, iOS) and Firefox ignore the header, and the frame
  stays non-isolated. Check `self.crossOriginIsolated` before you start a thread
  pool and fall back to one thread; the widget must work single-threaded.
- **Start workers as classic workers from `blob:` URLs.** Chrome refuses
  *module* workers started from `blob:` URLs inside the widget's opaque-origin
  frame ("Refused to cross-origin redirects of the top-level worker script"),
  with or without isolation. Create a `Blob` that holds a small classic script,
  start it with `new Worker(URL.createObjectURL(blob))` (no `{ type: "module" }`),
  and `import()` your bundled modules from inside it. `worker-src` allows `blob:`
  and the bundle with `workers`.
- **Share memory by posting it.** Create the `WebAssembly.Memory` with
  `shared: true` and post it to the workers.
- **Never wait on the page's own thread.** Browsers forbid blocking there:
  `Atomics.wait`, and WebAssembly's `memory.atomic.wait` that Rust's `Mutex`,
  `Condvar`, channels and thread joins use when they have to wait, throw
  "Atomics.wait cannot be called in this context" on the page's thread, which
  ends the WebAssembly instance. Run work that waits on workers in a worker of
  its own and have the page poll for the result, or make waits on the page's
  thread spin. A lock the page's thread takes while a worker holds it is such a
  wait too.
- **Give each worker the stack its threads need.** A WebAssembly stack has no
  guard page: a thread that overflows it writes over the heap without an error.
  wasm-bindgen sets a worker's stack with `thread_stack_size` in `initSync`.

For Rust, build with nightly and these flags. Current nightly does not add the
shared-memory linker flags by itself:

```toml title=".cargo/config.toml"
[build]
target = "wasm32-unknown-unknown"

[unstable]
build-std = ["std", "panic_abort"]

[target.wasm32-unknown-unknown]
rustflags = [
  "-C", "target-feature=+atomics,+bulk-memory,+mutable-globals",
  "-C", "link-arg=--shared-memory",
  "-C", "link-arg=--import-memory",
  "-C", "link-arg=--max-memory=1073741824",
  "-C", "link-arg=--export=__wasm_init_tls",
  "-C", "link-arg=--export=__tls_size",
  "-C", "link-arg=--export=__tls_align",
  "-C", "link-arg=--export=__tls_base",
]
```

That is `-Z build-std=std,panic_abort`, `-C target-feature=+atomics,+bulk-memory,+mutable-globals`,
and the linker flags `--shared-memory --import-memory --max-memory=<bytes>
--export=__wasm_init_tls --export=__tls_size --export=__tls_align
--export=__tls_base`. Set `--max-memory` to the most the widget may need: a shared
memory cannot grow past it.

```typescript
if (self.crossOriginIsolated && typeof SharedArrayBuffer === "function") {
  // start the thread pool: classic workers from blob: URLs, shared memory
} else {
  // single-threaded path
}
```

The sandbox still has no `allow-same-origin`, so the frame keeps an opaque origin.
See [Security](/reference/security/#package-widget-threads) for what isolation
changes.

Contracts without `csp` use version 1. Contracts with `csp` use version 2;
older hosts reject them. The bundler writes the version and generated schemas,
so rebuild after changing declarations instead of editing packed JSON.

## Validate a change

From the package root:

```bash
bunx @flow-like/widget-bundler validate .
bunx @flow-like/widget-bundler validate widgets.flwb
```

The first command checks source contracts. The second checks the built bundle.
Rebuild and repack between them when the source changed. Then test input
updates, emitted payloads, query results, and theme changes in the host preview.
