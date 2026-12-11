# syntax=docker/dockerfile:1.4
# Official Node LTS binary, with native amd64 and arm64 variants.
FROM node:24.22.2-bookworm-slim@sha256:01d566e8d94d8c619591d78652babfccd3c6992a3dffa9ed5ab39e11cf6c70e9 AS node

# ============================================================
# Stage 1: Browser WebAssembly bundles
# ============================================================
# Build the generated browser assets with the same pinned toolchain
# used by the published web build.
FROM rust:1.97.1-bookworm AS device-crypto
COPY rust-toolchain.toml /rust-toolchain.toml
RUN rustup toolchain install

# ring compiles C for wasm32, which needs clang with a WebAssembly backend.
RUN apt-get update && apt-get install -y --no-install-recommends clang llvm git && \
    rm -rf /var/lib/apt/lists/*
COPY --from=node /usr/local/bin/node /usr/local/bin/node

WORKDIR /app
COPY . .
RUN rm -rf apps/web/public/device-crypto apps/desktop/public/device-crypto
ARG CARGO_BUILD_JOBS=2
ENV CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS}
RUN --mount=type=cache,target=/cargo-home,id=cargo-home-rust-beta-2026-09-27,sharing=shared \
    --mount=type=cache,target=/app/target,id=cargo-target-device-crypto-web-rust-beta-2026-09-27,sharing=locked \
    sh .github/scripts/refresh-cargo-source-mtimes.sh && \
    CARGO_HOME=/cargo-home node packages/device-crypto/build-web.mjs && \
    test -s apps/web/public/device-crypto/flow_like_device_crypto_bg.wasm && \
    test -s apps/web/public/device-crypto/flow_like_device_crypto.js
RUN --mount=type=cache,target=/cargo-home,id=cargo-home-rust-beta-2026-09-27,sharing=shared \
    --mount=type=cache,target=/app/target,id=cargo-target-device-crypto-web-rust-beta-2026-09-27,sharing=locked \
    sh .github/scripts/refresh-cargo-source-mtimes.sh && \
    rm -rf apps/web/public/board-canvas apps/desktop/public/board-canvas && \
    CARGO_HOME=/cargo-home node packages/board-canvas/build-web.mjs && \
    node packages/board-canvas/verify-web.mjs apps/web/public/board-canvas

# ============================================================
# Stage 2: Builder
# ============================================================
FROM oven/bun:1.4.4-debian AS builder

# Bun's image includes a `node` fallback symlink to Bun. Next's build workers
# require actual Node, including subprocesses that resolve it through PATH.
COPY --from=node /usr/local/bin/node /opt/node/bin/node
ENV PATH="/opt/node/bin:${PATH}"
RUN apt-get update && apt-get install -y --no-install-recommends libatomic1 libstdc++6 && \
    apt-get clean && rm -rf /var/lib/apt/lists/* && \
    node -e 'if (process.versions.bun || process.versions.node.split(".")[0] !== "24") throw new Error("Next builds require Node.js 24")'

WORKDIR /app

# Include the complete frozen workspace dependency graph.
COPY . .
RUN rm -rf apps/web/public/device-crypto apps/web/public/board-canvas apps/web/public/editors
RUN bun install --frozen-lockfile

# Deployment URLs are public runtime settings, never image build arguments.
ENV NEXT_PUBLIC_FLOW_LIKE_RUNTIME_CONFIG=1
ENV NEXT_TELEMETRY_DISABLED=1

# Build the static export
WORKDIR /app/apps/web
RUN bun ../../scripts/sync-node-icons.ts && \
    /opt/node/bin/node ../../packages/ui/editors/build-shells.mjs
COPY --from=device-crypto /app/apps/web/public/device-crypto /app/apps/web/public/device-crypto
COPY --from=device-crypto /app/apps/web/public/board-canvas /app/apps/web/public/board-canvas
ARG TARGETARCH
# TypeScript needs more than 4 GiB for the shared UI workspace. Keep the
# limit configurable and reserve additional builder memory for native tooling.
ARG NODE_MAX_OLD_SPACE_SIZE=8192
ENV NODE_OPTIONS="--max-old-space-size=${NODE_MAX_OLD_SPACE_SIZE}"
# Limit native bundler pools and static-page workers on builders with little RAM.
ARG FLOW_LIKE_BUILD_PARALLELISM=2
ARG FLOW_LIKE_WEB_BUNDLER=turbopack
# Local/persistent builders retain compilation work across retries. The exported
# /app/apps/web/out directory is outside the mount and remains in the image layer.
RUN --mount=type=cache,id=flow-like-next-node24-next16-${TARGETARCH}-${FLOW_LIKE_WEB_BUNDLER},target=/app/apps/web/.next,sharing=locked \
    FLOW_LIKE_BUILD_PARALLELISM=${FLOW_LIKE_BUILD_PARALLELISM} \
    FLOW_LIKE_WEB_BUNDLER=${FLOW_LIKE_WEB_BUNDLER} \
    TURBO_TASKS_AVAILABLE_PARALLELISM=${FLOW_LIKE_BUILD_PARALLELISM} \
    RAYON_NUM_THREADS=${FLOW_LIKE_BUILD_PARALLELISM} \
    /opt/node/bin/node /app/node_modules/next/dist/bin/next build "--${FLOW_LIKE_WEB_BUNDLER}" && \
    test -s out/device-crypto/flow_like_device_crypto_bg.wasm && \
    /opt/node/bin/node ../../packages/board-canvas/verify-web.mjs out/board-canvas && \
    for editor in $(/opt/node/bin/node -p 'Object.keys(require("../../packages/ui/editors/editors.lock.json").editors).join(" ")'); do \
      test -s "out/editors/$editor/index.html" || exit 1; \
    done

# ============================================================
# Stage 3: Runtime (nginx to serve static files)
# ============================================================
FROM nginx:1.30.7-alpine@sha256:caf4e1e032a20f9c3c5e28fc7f25ffd768ad8677b4975c54193075997b3a97e3

# Copy custom nginx configuration
COPY --chmod=0644 apps/backend/kubernetes/web/nginx-main.conf /etc/nginx/nginx.conf
COPY --chmod=0644 apps/backend/kubernetes/web/nginx.conf /etc/nginx/conf.d/default.conf
COPY --chmod=0644 apps/backend/docker-compose/web/runtime-config.py /usr/local/bin/flow-like-web-runtime-config.py
COPY --chmod=0755 apps/backend/docker-compose/web/entrypoint.sh /usr/local/bin/flow-like-web-entrypoint.sh
COPY --chmod=0644 LICENSE /usr/share/licenses/flow-like/LICENSE

# Copy static files from builder
COPY --from=builder /app/apps/web/out /usr/share/nginx/html

# Python's JSON encoder and URL parser avoid unsafe shell interpolation.
# Static assets stay root-owned; only /tmp needs to be writable at runtime.
RUN apk add --no-cache python3 && adduser -D -u 1000 flowlike && \
    find /usr/share/nginx/html -type d -exec chmod 0755 {} + && \
    find /usr/share/nginx/html -type f -exec chmod 0644 {} +

USER flowlike

EXPOSE 3001

ENTRYPOINT ["/bin/sh", "/usr/local/bin/flow-like-web-entrypoint.sh"]
CMD ["nginx", "-g", "daemon off;"]
