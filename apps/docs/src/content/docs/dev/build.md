---
title: Building from Source
description: Set up the repository and build the Flow-Like desktop application
sidebar:
  order: 10
---

## Clone the development branch

The repository's default branch is `dev`. The `alpha` branch is used for
release snapshots; do not assume a `main` branch exists.

```bash
git clone https://github.com/Rheosoph/flow-like.git
cd flow-like
git checkout dev
```

Fork the repository first if you plan to [contribute](/dev/contribute/).

## Install the toolchain

Flow-Like uses [mise](https://mise.jdx.dev/) to pin and run the repository
toolchain. The root `mise.toml` currently installs Rust, Bun, Node.js 22,
Python 3.12, and uv.

Host builds use `beta-2026-09-27` (Rust 1.99.0-beta.8, LLVM 23.1.1). This
dated prerelease includes the [LLVM fix for nondeterministic loop optimization](https://github.com/llvm/llvm-project/pull/188821)
needed for byte-identical optimized rebuilds. Rust 1.97.1 and 1.98.1 still
produce differing executable instructions in the regression case.

`rust-toolchain.toml` controls CI and Docker builders across platforms. Mise
and Xcode use matching pins, checked by CI. Use that pin for local builds too.
Compiler updates must pass the clean rebuild regression on Linux, macOS, and
Windows for x64 and ARM64; standalone releases also compare two complete
binaries. Keep these checks when moving to a stable compiler. Guest WASM
packages document their compiler requirements in their templates.

```bash
mise trust
mise install
bun install
```

Prepare the desktop environment file from the repository root:

```bash
cp -n apps/desktop/.env.example apps/desktop/.env
```

Keep an existing `.env` if you already have one. The example sets
`NEXT_PUBLIC_API_URL` to the hosted API and uses `tauri://localhost/callback`
and `tauri://localhost/logout` for the desktop OAuth redirects. Review those
values for your hub before running the app. The macOS ARM task sources this
file before starting Tauri.

The desktop build also needs:

- the [Tauri 2 system prerequisites](https://v2.tauri.app/start/prerequisites/)
  for your operating system;
- `protoc`, because Rust build scripts compile the repository's protobuf
  definitions;
- a working C/C++ build toolchain for native dependencies;
- on Linux, the unixODBC driver manager that ODBC nodes link
  (`sudo apt install unixodbc-dev`, Fedora `unixODBC-devel`). macOS desktop builds
  compile and bundle their own copy; macOS executor builds use Homebrew's
  (`brew install unixodbc`). Windows uses the system ODBC library.

Platform-specific native libraries and mobile toolchains have additional
requirements. Use the task you intend to run as the final source of truth.

Browser cryptography builds from `packages/device-crypto/web/Cargo.toml` and its
own lockfile. It shares the native Rust source and dependency settings while
excluding unrelated server workspace members. The board renderer already has a
separate workspace at `packages/board-canvas`. Both browser builds use locked
dependencies and select the `wasm-bindgen` tool version from their own lockfile.
When changing device-crypto dependencies, keep its browser manifest and lockfile
aligned with the native declarations and root lockfile. Container CI checks that
parity with `bun test packages/device-crypto/tests/browser-workspace.test.ts`.

## Run the desktop app

The top-level task detects the current operating system and architecture:

```bash
mise run dev:desktop
```

Use an explicit task only when you need to override that detection:

```bash
mise run dev:desktop:mac:arm
mise run dev:desktop:mac:intel
mise run dev:desktop:win:x64
mise run dev:desktop:win:arm
mise run dev:desktop:linux:x64
mise run dev:desktop:linux:arm
```

To run the desktop app with the local API and runtime, first complete the
[native local backend setup](/self-hosting/local-development/), including its
database, storage, identity, and signing configuration. Then run:

```bash
mise run dev:desktop:local
```

### Enable native devtools

The native devtools plugin is excluded from default builds. To use it, enable
both the `devtools` Cargo feature and the runtime flag. For example, on macOS
ARM:

```bash
FLOW_LIKE_ENABLE_DEVTOOLS_PLUGIN=1 mise exec -- bun run --cwd apps/desktop dev:mac:arm --features devtools
```

The Cargo feature enables Tauri tracing, including synchronous dispatch to the
UI thread. Backend events must use `utils::emit_to_ui` or the existing helpers
that schedule delivery on the main thread. Direct background calls to Tauri's
event emitter can deadlock against incoming IPC. The runtime flag alone does
not compile the plugin into the app. Use the matching `dev:*` script from
`apps/desktop/package.json` for other platforms.

## Build a release bundle

```bash
mise run build:desktop
```

Tauri writes binaries and installers below `target/release/`; the precise
bundle directory and extension depend on the platform.

### Build an Android release

Install Android Studio, SDK platform 36, NDK `29.0.14206865`, and the
`aarch64-linux-android` Rust target. Set `JAVA_HOME` to a JDK 21 installation,
`ANDROID_HOME` to the SDK, and `NDK_HOME` to that NDK directory.

Keep the release keystore outside the repository. Set `ANDROID_KEY_PROPERTIES`
to a Java properties file containing `storeFile`, `storePassword`, `keyAlias`,
and `keyPassword`; use an absolute path for `storeFile`. Back up the key and its
credentials because later releases must use the same signing identity.

From the repository root, run:

```bash
mise run build:android:release
```

This builds ARM64 release artifacts through the shared Cargo queue. The Play
bundle is `apps/desktop/src-tauri/gen/android/app/build/outputs/bundle/universalRelease/app-universal-release.aab`.
Its small base opens a setup screen that downloads the `runtime` feature module
from Google Play before starting the app. The installed module remains available
offline; features that connect to online services still need internet access.
File editors load from the CDN like on the web; see [File editors](#file-editors).

For installation without Google Play, use
`apps/desktop/src-tauri/gen/android/app/build/outputs/apk/standalone/release/app-standalone-release.apk`.
It includes the runtime module and skips the download. An APK produced by the ordinary
Gradle app assembly task contains only the base and cannot replace this complete
APK. Development builds continue to bundle their native runtime directly.

### Maintain desktop release tooling

The frontend release job installs the full workspace and exports its assets
for the native targets. Native jobs install the smaller package set in
`.github/release-tools` into the runner's temporary directory.

Keep its Tauri CLI and dotenv CLI versions aligned with the versions resolved
in the root `bun.lock`. Update the release-tools lockfile in a temporary
directory outside the repository so Bun does not discover the monorepo
workspace. Commit that directory's `package.json` and `bun.lock` together.

The [native release workflow](https://github.com/Rheosoph/flow-like/blob/dev/.github/workflows/release-native.yml)
runs `apps/desktop/scripts/sync-version.ts` explicitly. It does not install the
desktop workspace, so it cannot rely on the desktop postinstall script to
synchronize versions.

## File editors

[flow-like-editors](https://github.com/Rheosoph/flow-like-editors) builds and
publishes the file editors: WordCraft and the Craft runtimes. Each build has an
immutable CDN address, `https://cdn.flow-like.com/editors/<editor>/<fingerprint>/`,
next to its license notices and MPL source archives. Flow-Like doesn't build
editors. It pins published builds in `packages/ui/editors/editors.lock.json` and
loads them from the CDN on the web, desktop and mobile. Source pins, adapters,
MCP bridges, codec and license checks, and upgrade steps live in that
repository.

The web and desktop dev and build scripts run
`packages/ui/editors/build-shells.mjs`. It writes one page per editor to each
app's `public/editors/<editor>/index.html`, which Git ignores. The app serves
this page itself, so the editor's message channel stays same-origin. The page
loads the pinned files from the CDN:

- The lock pins the SHA-256 of each editor's `runtime.json` and of every
  JavaScript module. The page's import map carries the module hashes. Its
  Content Security Policy allows only its own inline scripts and the CDN.
- The page downloads the WASM parts in parallel and verifies each one against
  `runtime.json`. It keeps verified files in Cache Storage, so later opens skip
  the download. The JavaScript modules come from the HTTP cache, where the CDN
  marks them immutable. Older builds of the same editor are removed from the
  cache.
- The page reports download progress and failures to the app. Failures are
  offline, network error, server unavailable, damaged download and unsupported
  browser. The app shows a progress bar or an explanation. It offers retry,
  download and, where the browser can show the format, a native preview.

To pin newer builds, publish them from flow-like-editors, then run:

```bash
# Pin the latest published editors, or the builds of one flow-like-editors commit.
bun run editors:update
bun run editors:update <flow-like-editors commit>

# Validate the lock, the generated pages and the loader.
bun run test:editors
```

Review changes to each editor's readers and writers before changing the format
registry in `packages/ui/components/storage/craft-viewers.ts`. SolidCraft
remains at 0.30.0. Its
[0.48.0 interface licence](https://github.com/storytold/solidcraft/blob/f957c05f3363f134ace935db359d775ff8f9c3ec/LICENSE-BRAND)
requires written permission to embed the UI kit, look and theme in another
product. Resolve that requirement before pinning a newer build.

The app loads only the editor a document needs. PDFs and common media files open
in a native preview and load their editor after **Edit**. Audio, Slides and
Video use the browser's or system webview's codecs for compressed media, so
codec availability depends on the platform. An unsupported format produces an
error and leaves the document open.

Each editor's **About** button shows its license page from the CDN,
`<build>/licenses/index.html`. It lists dependency and asset notices, license
texts and the exact MPL source archives. On desktop, source downloads open in
the browser.

### Editor browser tests

These suites open the pinned editors through the generated pages, so they need
network access to `cdn.flow-like.com`. Install the test browser with
`bunx puppeteer browsers install chrome`, or set `CHROME_PATH` to an existing
Chrome executable. Video tests also require `ffmpeg` and `ffprobe` on `PATH`.

```bash
# Validate storage controls, routing and the iframe protocol.
bun run test:craft-viewers
bun run test:wordcraft

# Generate the editor pages, then run every browser suite below.
bun run test:craft-browser

# Exercise the WASM readers and writers in Chrome.
bun tests/craft-browser/verify.ts
bun tests/craft-office-browser/verify.ts
bun tests/craft-media-browser/verify.ts
bun tests/craft-image-browser/verify.ts
bun tests/craft-solid-browser/verify.ts

# Discover live MCP tools and verify document edits and undo.
bun tests/craft-mcp-browser/verify.ts

# Create blank documents, export, save and reopen them in each editor.
bun tests/craft-create-browser/verify.ts

# Verify builder sizing and editor messaging inside responsive previews.
CRAFT_NESTED_PREVIEW=1 bun tests/craft-create-browser/verify.ts solidcraft wordcraft
bun tests/a2ui-file-editor-browser/verify.ts
```

The SolidCraft suite imports fixtures from an upstream checkout. Set
`CRAFT_SOURCE_SOLIDCRAFT` to a SolidCraft checkout at the pinned revision to run
those checks; without it they are skipped.

Browser smoke tests establish that imports and exports run; they do not
establish complete format fidelity. After pinning new builds, review
representative saved files in their original applications, including complex
formatting, formulas, layers and codec-dependent media.

## Other useful tasks

```bash
mise tasks
mise run dev:web
mise run dev:docs
mise run build:web
mise run build:docs
mise run check
mise run fix
```

`mise.toml` is the authoritative task list. Several tasks wrap package-local
scripts, so run them from the repository root unless a page explicitly says
otherwise.

## Linux rendering issues

Tauri uses the system WebKitGTK stack on Linux. If a window fails to render,
confirm the Tauri prerequisites for your distribution and check the
[upstream Tauri issues](https://github.com/tauri-apps/tauri/issues) for your
WebKitGTK or graphics-driver combination.
