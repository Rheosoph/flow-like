#!/usr/bin/env bash
set -euo pipefail

# Compile feature bundles independently and enforce dependency-light crate
# boundaries. Separate Cargo invocations are intentional: a workspace-wide
# check can hide missing feature declarations through feature unification.

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$ROOT_DIR"

MODE="all"
TARGET_DIR="$ROOT_DIR/target/feature-boundaries"
CARGO_CONFIG=""
OFFLINE=0
DRY_RUN=0
DISABLE_RUSTC_WRAPPER=0
BOUNDARIES=()
CHECK_ARGS=()
FORBIDDEN=("")
REQUIRED=("")
FEATURE_PACKAGE=""
FORBIDDEN_FEATURES=("")
REQUIRED_FEATURES=("")
TREE_FILE=""
DEPENDENCY_ONLY=0

# Node collections are compilation leaves. Shared handles may depend on runtime
# contracts, but must never regain a dependency on one of these collections.
STD_NODE_PACKAGES=(
    flow-like-catalog-std-ui
    flow-like-catalog-std-values
    flow-like-catalog-std-numbers
    flow-like-catalog-std-text
    flow-like-catalog-std-runtime
)
DATA_NODE_PACKAGES=(
    flow-like-catalog-data
    flow-like-catalog-data-github
    flow-like-catalog-data-google
    flow-like-catalog-data-microsoft
    flow-like-catalog-data-atlassian
    flow-like-catalog-data-notion
    flow-like-catalog-data-databricks
    flow-like-catalog-data-linkedin
)
CATALOG_NODE_PACKAGES=(
    flow-like-catalog
    flow-like-catalog-std
    "${STD_NODE_PACKAGES[@]}"
    "${DATA_NODE_PACKAGES[@]}"
    flow-like-catalog-web
    flow-like-catalog-web-discord
    flow-like-catalog-web-mail
    flow-like-catalog-web-telegram
    flow-like-catalog-media
    flow-like-catalog-media-audio
    flow-like-catalog-media-document
    flow-like-catalog-media-image
    flow-like-catalog-media-video
    flow-like-catalog-ml
    flow-like-catalog-industrial
    flow-like-catalog-onnx
    flow-like-catalog-llm
    flow-like-catalog-processing
    flow-like-catalog-geo
    flow-like-catalog-automation
)
# Server catalogs link flow-like-catalog-automation as `only_offline` metadata so
# API and executor registry fingerprints match. Only its `execute` feature pulls
# these desktop/RPA crates, so they are what server boundaries forbid.
AUTOMATION_EXECUTE_PACKAGES=(enigo rdev xcap rustautogui arboard)

usage() {
    cat <<'EOF'
Usage: tools/check-feature-boundaries.sh [OPTIONS] [BOUNDARY ...]

Check dependency-light crates and product feature bundles in isolated Cargo
invocations. With no boundary names, every boundary is checked.

Options:
  --mode MODE              all, check, or deps (default: all)
                           check = cargo check only; deps = assertions only
  --target-dir PATH        Dedicated check target directory
  --cargo-config PATH      Pass `--config PATH` to Cargo
  --offline                Pass `--offline` to Cargo
  --no-rustc-wrapper       Disable Rust compiler wrappers for this run
  --dry-run                Print checks and assertions without running Cargo
  --list                   List available boundaries
  -h, --help               Show this help

Examples:
  tools/check-feature-boundaries.sh storage-contracts wasm-schema
  tools/check-feature-boundaries.sh --mode deps
  tools/check-feature-boundaries.sh --offline catalog-server

`cargo tree` assertions use normal and build dependencies across all targets,
so unrelated dev-dependencies cannot create false positives and target-only
regressions cannot hide behind the current host.
EOF
}

list_boundaries() {
    cat <<'EOF'
core-contracts
a2ui-schema
editor-contracts
types-data-url
model-provider
browser-core
catalog-std
catalog-std-execute
catalog-std-ui
catalog-std-values
catalog-std-numbers
catalog-std-text
catalog-std-runtime
catalog-std-support
catalog-data-support
catalog-data-github
catalog-data-google
catalog-data-microsoft
catalog-data-atlassian
catalog-data-notion
catalog-data-databricks
catalog-data-linkedin
catalog-llm
catalog-llm-execute
catalog-embedding
industrial-adapters
catalog-industrial
catalog-industrial-execute
dev-default
core-flow-metadata
core-flow
core-model
types-contracts
types-proto
storage-contracts
storage-files
model-protocol
wasm-schema
wasm-schema-nodes
wasm-host
api-entity
api-runtime
catalog-portable
catalog-portable-execute
catalog-server
catalog-server-local-ml
catalog-execute
catalog-server-execute
catalog-executor
catalog-local-runtime
catalog-modifier-local-ml
catalog-modifier-data
executor-default
executor-server
executor-tools-server
executor-tools-server-local-ml
executor-tools-executor
executor-tools-executor-local-ml
executor-tools-local-runtime
executor-tools-local-runtime-ml
executor-tools-server-execute
executor-tools-all-server-execute
api-bot-tools
backend-executor-k8s
backend-executor-aws
backend-executor-azure
backend-executor-gcp
backend-runtime-local
backend-runtime-docker
api-remote-catalog
api-aws-catalog
query-forecasting
api-local-ml-catalog
core-copilot
execution-queue
backend-audit-aws
backend-audit-azure
backend-audit-gcp
backend-compiler-lambda
backend-compiler-ecs
backend-compiler-k8s
backend-event-bridge
backend-media-transformer
backend-gcp-maintenance
backend-gcp-scheduler
backend-azure-scheduler
backend-aws-file-tracker
backend-aws-query
backend-aws-api
EOF
}

fail() {
    echo "[feature-boundaries] error: $*" >&2
    exit 1
}

log() {
    echo "[feature-boundaries] $*"
}

cleanup() {
    if [ -n "$TREE_FILE" ] && [ -f "$TREE_FILE" ]; then
        rm -f "$TREE_FILE"
    fi
}
trap cleanup EXIT

while [ "$#" -gt 0 ]; do
    case "$1" in
        --mode)
            [ "$#" -ge 2 ] || fail "--mode requires a value"
            MODE="$2"
            shift 2
            ;;
        --target-dir)
            [ "$#" -ge 2 ] || fail "--target-dir requires a path"
            TARGET_DIR="$2"
            shift 2
            ;;
        --cargo-config)
            [ "$#" -ge 2 ] || fail "--cargo-config requires a path"
            CARGO_CONFIG="$2"
            shift 2
            ;;
        --offline)
            OFFLINE=1
            shift
            ;;
        --no-rustc-wrapper)
            DISABLE_RUSTC_WRAPPER=1
            shift
            ;;
        --dry-run)
            DRY_RUN=1
            shift
            ;;
        --list)
            list_boundaries
            exit 0
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        -*)
            fail "unknown option: $1"
            ;;
        *)
            BOUNDARIES+=("$1")
            shift
            ;;
    esac
done

case "$MODE" in
    all|check|deps) ;;
    *) fail "invalid mode '$MODE' (expected all, check, or deps)" ;;
esac

if [ "${#BOUNDARIES[@]}" -eq 0 ]; then
    BOUNDARIES=(
        core-contracts
        a2ui-schema
        editor-contracts
        types-data-url
        model-provider
        browser-core
        catalog-std
        catalog-std-execute
        catalog-std-ui
        catalog-std-values
        catalog-std-numbers
        catalog-std-text
        catalog-std-runtime
        catalog-std-support
        catalog-data-support
        catalog-data-github
        catalog-data-google
        catalog-data-microsoft
        catalog-data-atlassian
        catalog-data-notion
        catalog-data-databricks
        catalog-data-linkedin
        catalog-llm
        catalog-llm-execute
        catalog-embedding
        industrial-adapters
        catalog-industrial
        catalog-industrial-execute
        dev-default
        core-flow-metadata
        core-flow
        core-model
        types-contracts
        types-proto
        storage-contracts
        storage-files
        model-protocol
        wasm-schema
        wasm-schema-nodes
        wasm-host
        api-entity
        api-runtime
        catalog-portable
        catalog-portable-execute
        catalog-server
        catalog-server-local-ml
        catalog-execute
        catalog-server-execute
        catalog-executor
        catalog-local-runtime
        catalog-modifier-local-ml
        catalog-modifier-data
        executor-default
        executor-server
        executor-tools-server
        executor-tools-server-local-ml
        executor-tools-executor
        executor-tools-executor-local-ml
        executor-tools-local-runtime
        executor-tools-local-runtime-ml
        executor-tools-server-execute
        executor-tools-all-server-execute
        api-bot-tools
        backend-executor-k8s
        backend-executor-aws
        backend-executor-azure
        backend-executor-gcp
        backend-runtime-local
        backend-runtime-docker
        api-remote-catalog
        api-aws-catalog
        query-forecasting
        api-local-ml-catalog
        core-copilot
        execution-queue
        backend-audit-aws
        backend-audit-azure
        backend-audit-gcp
        backend-compiler-lambda
        backend-compiler-ecs
        backend-compiler-k8s
        backend-event-bridge
        backend-media-transformer
        backend-gcp-maintenance
        backend-gcp-scheduler
        backend-azure-scheduler
        backend-aws-file-tracker
        backend-aws-query
        backend-aws-api
    )
fi

configure_boundary() {
    local boundary="$1" package selected_package
    CHECK_ARGS=()
    FORBIDDEN=("")
    REQUIRED=("")
    FEATURE_PACKAGE=""
    FORBIDDEN_FEATURES=("")
    REQUIRED_FEATURES=("")
    DEPENDENCY_ONLY=0
    case "$boundary" in
        industrial-adapters)
            CHECK_ARGS=(--package flow-like-industrial --no-default-features --features execute)
            FORBIDDEN=(flow-like flow-like-runtime flow-like-editor flow-like-types flow-like-storage flow-like-model-provider "${CATALOG_NODE_PACKAGES[@]}" burn lancedb datafusion wasmtime tauri)
            REQUIRED=(dust_dds)
            ;;
        catalog-industrial|catalog-industrial-execute)
            CHECK_ARGS=(--package flow-like-catalog-industrial --no-default-features)
            FORBIDDEN=(flow-like flow-like-editor flow-like-catalog-ml flow-like-ml-native flow-like-ml-burn flow-like-ml-runtime burn)
            REQUIRED=(flow-like-industrial)
            if [ "$boundary" = catalog-industrial-execute ]; then
                CHECK_ARGS+=(--features execute)
                REQUIRED+=(dust_dds)
            else
                FORBIDDEN+=(dust_dds)
            fi
            ;;
        core-contracts)
            CHECK_ARGS=(--package flow-like-core-contracts --no-default-features)
            FORBIDDEN=(flow-like flow-like-runtime flow-like-editor flow-like-storage flow-like-model-provider lancedb datafusion wasmtime tauri)
            ;;
        a2ui-schema|editor-contracts)
            selected_package="flow-like-$boundary"
            CHECK_ARGS=(--package "$selected_package" --no-default-features)
            FORBIDDEN=(flow-like flow-like-runtime flow-like-editor flow-like-types flow-like-storage flow-like-model-provider flow-like-catalog-core "${CATALOG_NODE_PACKAGES[@]}" wasmtime tauri)
            ;;
        types-data-url)
            CHECK_ARGS=(--package flow-like-types-data-url --no-default-features)
            FORBIDDEN=(flow-like flow-like-runtime flow-like-editor flow-like-types flow-like-storage flow-like-model-provider "${CATALOG_NODE_PACKAGES[@]}" image imageproc)
            ;;
        model-provider)
            CHECK_ARGS=(--package flow-like-model-provider --no-default-features --features remote-ml)
            FORBIDDEN=(flow-like flow-like-runtime flow-like-editor flow-like-types flow-like-storage "${CATALOG_NODE_PACKAGES[@]}")
            ;;
        browser-core)
            # The CDP engine is a leaf: automation nodes depend on it, never the reverse.
            CHECK_ARGS=(--package flow-like-browser)
            FORBIDDEN=(flow-like flow-like-runtime flow-like-editor flow-like-types flow-like-storage flow-like-model-provider flow-like-catalog-core "${CATALOG_NODE_PACKAGES[@]}" thirtyfour tauri lancedb lance datafusion wasmtime ort)
            ;;
        catalog-std|catalog-std-execute)
            # Children have isolated execution checks below; these assertions
            # cover both compatibility-facade feature selections.
            DEPENDENCY_ONLY=1
            CHECK_ARGS=(--package flow-like-catalog-std --no-default-features)
            if [ "$boundary" = catalog-std-execute ]; then
                CHECK_ARGS+=(--features execute)
            fi
            FORBIDDEN=(flow-like flow-like-editor "${DATA_NODE_PACKAGES[@]}" flow-like-catalog-llm)
            REQUIRED=("${STD_NODE_PACKAGES[@]}" flow-like-catalog-std-support)
            ;;
        catalog-std-ui|catalog-std-values|catalog-std-numbers|catalog-std-text|catalog-std-runtime)
            # Checking each child separately prevents sibling feature
            # unification from hiding an accidental facade or sibling edge.
            selected_package="flow-like-$boundary"
            CHECK_ARGS=(--package "$selected_package" --no-default-features --features execute)
            FORBIDDEN=(flow-like flow-like-editor)
            for package in "${CATALOG_NODE_PACKAGES[@]}"; do
                if [ "$package" != "$selected_package" ]; then
                    FORBIDDEN+=("$package")
                fi
            done
            ;;
        catalog-std-support|catalog-data-support)
            CHECK_ARGS=(--package "flow-like-$boundary" --no-default-features --features execute)
            FORBIDDEN=(flow-like flow-like-editor "${CATALOG_NODE_PACKAGES[@]}")
            ;;
        catalog-data-github|catalog-data-google|catalog-data-microsoft|catalog-data-atlassian|catalog-data-notion|catalog-data-databricks|catalog-data-linkedin)
            # The service implementations move without behavior changes.
            # Assert each dependency graph independently to protect parallelism.
            DEPENDENCY_ONLY=1
            selected_package="flow-like-$boundary"
            CHECK_ARGS=(--package "$selected_package" --no-default-features --features execute)
            FORBIDDEN=(flow-like flow-like-editor)
            for package in "${CATALOG_NODE_PACKAGES[@]}"; do
                if [ "$package" != "$selected_package" ]; then
                    FORBIDDEN+=("$package")
                fi
            done
            ;;
        catalog-llm|catalog-llm-execute)
            CHECK_ARGS=(--package flow-like-catalog-llm --no-default-features)
            if [ "$boundary" = catalog-llm-execute ]; then
                CHECK_ARGS+=(--features execute)
            fi
            FORBIDDEN=(flow-like flow-like-editor "${DATA_NODE_PACKAGES[@]}" flow-like-catalog-std "${STD_NODE_PACKAGES[@]}")
            REQUIRED=(flow-like-catalog-data-support flow-like-catalog-embedding)
            ;;
        catalog-embedding)
            CHECK_ARGS=(--package flow-like-catalog-embedding --no-default-features)
            FORBIDDEN=(flow-like flow-like-editor "${CATALOG_NODE_PACKAGES[@]}")
            ;;
        dev-default)
            # Keep this list in lockstep with workspace.default-members. It
            # makes bare test/clippy coverage explicit in guard output too.
            CHECK_ARGS=(
                --package flow-like-dev-check
                --package flow-like-ast
                --package flow-like-types-contracts
            )
            FORBIDDEN=(
                lancedb
                lance
                lance-core
                lance-io
                lance-file
                arrow
                arrow-array
                arrow-schema
                datafusion
                datafusion-common
                smb2
                smb2-sys
                libsmb2-sys
                ab_glyph
                imageproc
                rxing
            )
            ;;
        core-flow-metadata)
            CHECK_ARGS=(--package flow-like --no-default-features --features flow-metadata)
            FORBIDDEN=(
                flow-like-bot-memory
                flow-like-bot-tools
                lancedb
                lance
                lance-core
                lance-io
                lance-file
                arrow
                arrow-array
                arrow-schema
                datafusion
                datafusion-common
                smb2
                smb2-sys
                libsmb2-sys
            )
            FEATURE_PACKAGE="flow-like"
            REQUIRED_FEATURES=(flow-metadata)
            FORBIDDEN_FEATURES=(flow flow-runtime copilot)
            ;;
        core-copilot)
            CHECK_ARGS=(--package flow-like --no-default-features --features copilot)
            REQUIRED=(flow-like-editor flow-like-bot-memory flow-like-bot-tools)
            FEATURE_PACKAGE="flow-like-editor"
            REQUIRED_FEATURES=(copilot)
            ;;
        execution-queue)
            CHECK_ARGS=(--package flow-like-execution-queue --features redis)
            FORBIDDEN=(flow-like-api flow-like flow-like-runtime flow-like-types image lancedb datafusion kube azure_identity)
            REQUIRED=(redis flow-like-types-contracts)
            ;;
        backend-audit-aws|backend-audit-azure|backend-audit-gcp)
            DEPENDENCY_ONLY=1
            case "$boundary" in
                backend-audit-aws) CHECK_ARGS=(--package aws-audit-worker) ;;
                backend-audit-azure) CHECK_ARGS=(--package flow-like-audit-worker --features azure) ;;
                backend-audit-gcp) CHECK_ARGS=(--package flow-like-audit-worker --features gcp) ;;
            esac
            FORBIDDEN=(flow-like-api flow-like flow-like-runtime flow-like-editor flow-like-types image lancedb lance datafusion wasmtime async-stripe aws-sdk-sso aws-sdk-ssooidc aws-sdk-signin)
            REQUIRED=(flow-like-audit sea-orm)
            ;;
        backend-compiler-lambda|backend-compiler-ecs|backend-compiler-k8s)
            DEPENDENCY_ONLY=1
            case "$boundary" in
                backend-compiler-lambda) CHECK_ARGS=(--package aws-compiler-lambda) ;;
                backend-compiler-ecs) CHECK_ARGS=(--package aws-compiler-ecs) ;;
                backend-compiler-k8s) CHECK_ARGS=(--package k8s-compiler) ;;
            esac
            FORBIDDEN=(flow-like-api flow-like flow-like-runtime flow-like-editor flow-like-types flow-like-model-provider image lancedb lance datafusion aws-sdk-sso aws-sdk-ssooidc aws-sdk-signin)
            REQUIRED=(flow-like-compiler wasmtime cranelift-codegen)
            ;;
        backend-event-bridge)
            DEPENDENCY_ONLY=1
            CHECK_ARGS=(--package aws-event-bridge)
            FORBIDDEN=(flow-like-types image rav1e ravif exr libwebp-sys lancedb datafusion aws-sdk-sso aws-sdk-ssooidc aws-sdk-signin)
            REQUIRED=(aws-sdk-scheduler)
            ;;
        backend-media-transformer)
            DEPENDENCY_ONLY=1
            CHECK_ARGS=(--package media-transformer)
            FORBIDDEN=(rav1e ravif exr aws-sdk-sso aws-sdk-ssooidc aws-sdk-signin)
            REQUIRED=(image webp)
            ;;
        backend-gcp-maintenance|backend-gcp-scheduler|backend-azure-scheduler)
            DEPENDENCY_ONLY=1
            CHECK_ARGS=(--package "${boundary#backend-}")
            FORBIDDEN=(flow-like-db sea-orm sqlx sqlx-postgres lancedb datafusion image)
            ;;
        backend-aws-file-tracker|backend-aws-query|backend-aws-api)
            DEPENDENCY_ONLY=1
            case "$boundary" in
                backend-aws-file-tracker) CHECK_ARGS=(--package file-tracker) ;;
                *) CHECK_ARGS=(--package "${boundary#backend-}") ;;
            esac
            FORBIDDEN=(aws-sdk-sso aws-sdk-ssooidc aws-sdk-signin)
            FEATURE_PACKAGE="aws-config"
            FORBIDDEN_FEATURES=(sso credentials-login credentials-process)
            ;;
        core-flow)
            # Dependency-only compatibility guard. The historical `flow`
            # feature must retain the database-backed execution surface.
            DEPENDENCY_ONLY=1
            CHECK_ARGS=(--package flow-like --no-default-features --features flow)
            REQUIRED=(lancedb lance datafusion)
            FEATURE_PACKAGE="flow-like-storage"
            REQUIRED_FEATURES=(database-runtime)
            ;;
        core-model)
            CHECK_ARGS=(--package flow-like --no-default-features --features model)
            FORBIDDEN=(
                lancedb
                lance
                lance-core
                lance-io
                lance-file
                arrow
                arrow-array
                arrow-schema
                datafusion
                datafusion-common
            )
            FEATURE_PACKAGE="flow-like"
            REQUIRED_FEATURES=(model bit hub app flow-metadata)
            FORBIDDEN_FEATURES=(flow flow-runtime)
            ;;
        types-contracts)
            CHECK_ARGS=(--package flow-like-types-contracts --no-default-features --features cache,dispatch,maintenance)
            FORBIDDEN=(flow-like flow-like-runtime flow-like-editor flow-like-types flow-like-types-proto flow-like-storage prost lancedb datafusion wasmtime tauri)
            ;;
        types-proto)
            CHECK_ARGS=(--package flow-like-types-proto --no-default-features)
            FORBIDDEN=(flow-like flow-like-runtime flow-like-editor flow-like-types flow-like-storage lancedb datafusion wasmtime tauri)
            ;;
        storage-contracts)
            CHECK_ARGS=(--package flow-like-storage-contracts --no-default-features --features graph,vector)
            FORBIDDEN=(flow-like flow-like-runtime flow-like-editor flow-like-storage lancedb lance lance-core datafusion object_store wasmtime tauri)
            ;;
        storage-files)
            # The baseline deliberately leaves SMB opt-in. Object-store cloud
            # clients belong here; Lance, Arrow, and query execution do not.
            CHECK_ARGS=(--package flow-like-storage-files --no-default-features)
            FORBIDDEN=(
                flow-like
                flow-like-runtime
                flow-like-editor
                flow-like-types
                flow-like-storage
                lancedb
                lance
                lance-core
                lance-io
                lance-file
                arrow
                arrow-array
                arrow-schema
                datafusion
                datafusion-common
                smb2
                smb2-sys
                libsmb2-sys
            )
            ;;
        model-protocol)
            CHECK_ARGS=(--package flow-like-model-protocol --no-default-features)
            FORBIDDEN=(flow-like flow-like-runtime flow-like-editor flow-like-model-provider flow-like-storage ort candle-core tokenizers wasmtime tauri)
            ;;
        wasm-schema)
            CHECK_ARGS=(--package flow-like-wasm-schema --no-default-features --features bundle,openapi)
            FORBIDDEN=(flow-like flow-like-runtime flow-like-editor flow-like-wasm wasmtime wasmtime-wasi wit-parser wasmparser tauri)
            ;;
        wasm-schema-nodes)
            CHECK_ARGS=(--package flow-like-wasm-schema --no-default-features --features bundle,nodes,openapi)
            FORBIDDEN=(
                flow-like
                flow-like-editor
                flow-like-wasm
                wasmtime
                wasmtime-wasi
                wasmtime-wasi-http
                cranelift-codegen
                wit-parser
                wasmparser
                lancedb
                lance
                datafusion
                tauri
            )
            REQUIRED=(flow-like-runtime)
            ;;
        wasm-host)
            # Dependency-only guard used by CI: the host legitimately compiles
            # Wasmtime and the Lance/DataFusion stack behind its database host
            # functions, but must not regain core or the node collections.
            DEPENDENCY_ONLY=1
            CHECK_ARGS=(--package flow-like-wasm)
            FORBIDDEN=(
                flow-like
                flow-like-editor
                "${DATA_NODE_PACKAGES[@]}"
                flow-like-catalog-llm
                smb2
                smb2-sys
                libsmb2-sys
            )
            REQUIRED=(flow-like-runtime flow-like-catalog-embedding)
            ;;
        api-entity)
            CHECK_ARGS=(--package flow-like-api-entity --no-default-features)
            FORBIDDEN=(flow-like flow-like-runtime flow-like-editor flow-like-api flow-like-storage flow-like-catalog axum tower)
            ;;
        api-runtime)
            # The API needs database/catalog runtime code, but registry DTOs
            # must not pull the Wasmtime execution host into the server binary.
            DEPENDENCY_ONLY=1
            CHECK_ARGS=(--package flow-like-api)
            FORBIDDEN=(
                flow-like-wasm
                wasmtime
                wasmtime-wasi
                wasmtime-wasi-http
                cranelift-codegen
                flow-like-wasix
                wasmer
                wasmer-wasix
                wasmer-vm
            )
            REQUIRED=(flow-like-wasm-schema)
            ;;
        catalog-portable)
            CHECK_ARGS=(--package flow-like-catalog --no-default-features --features portable-metadata)
            FORBIDDEN=(
                flow-like-catalog-automation
                dust_dds
                lancedb
                lance
                lance-core
                lance-io
                lance-file
                arrow
                arrow-array
                arrow-schema
                datafusion
                datafusion-common
                smb2
                smb2-sys
                libsmb2-sys
                enigo
                rdev
                xcap
                tauri
            )
            FEATURE_PACKAGE="flow-like-catalog"
            REQUIRED_FEATURES=(portable-metadata)
            FORBIDDEN_FEATURES=(runtime-catalog)
            ;;
        catalog-portable-execute)
            # This execution modifier does not select a metadata bundle or a
            # local inference runtime. Capability modifiers may self-register
            # their own packages, and the aggregate must compile in isolation.
            CHECK_ARGS=(--package flow-like-catalog --no-default-features --features portable-execute)
            FORBIDDEN=(
                flow-like-catalog-automation
                flow-like-catalog-onnx
                ort
                ort-sys

                face_id
                tract-core
                tract-onnx
                tract-tflite
            )
            FEATURE_PACKAGE="flow-like-catalog"
            REQUIRED_FEATURES=(portable-execute runtime-catalog)
            FORBIDDEN_FEATURES=(package-onnx local-ml)
            ;;
        catalog-server)
            CHECK_ARGS=(--package flow-like-catalog --no-default-features --features server)
            FORBIDDEN=(
                flow-like-catalog-onnx
                "${AUTOMATION_EXECUTE_PACKAGES[@]}"
                tauri
                ort
                ort-sys

                face_id
                tract-core
                tract-onnx
                tract-tflite
                wgpu
                cudarc
                cubecl-cuda
                cubecl-hip
                cubecl-wgpu
                burn-cuda
                burn-rocm
            )
            REQUIRED=(flow-like-ml-forecast burn burn-flex)
            FEATURE_PACKAGE="flow-like-catalog"
            REQUIRED_FEATURES=(
                remote-metadata
                package-std
                package-data
                package-web
                package-media
                package-ml
                package-industrial
                package-llm
                package-processing
                package-geo
                bigquery
                runtime-catalog
                forecasting
                local-only-metadata
            )
            FORBIDDEN_FEATURES=(package-onnx local-ml portable-metadata ml-inference)
            ;;
        catalog-server-local-ml)
            # Executors serve published models with Burn CPU and never train, so
            # no GPU backend or training engine may enter this bundle.
            CHECK_ARGS=(--package flow-like-catalog --no-default-features --features server-local-ml)
            FORBIDDEN=(
                "${AUTOMATION_EXECUTE_PACKAGES[@]}"
                tauri
                flow-like-ml-platform
                wgpu
                cudarc
                cubecl-cuda
                cubecl-hip
                cubecl-wgpu
                burn-cuda
                burn-rocm
            )
            REQUIRED=(flow-like-catalog-onnx ort ort-sys face_id tract-tflite flow-like-ml-burn burn burn-flex)
            FEATURE_PACKAGE="flow-like-catalog"
            REQUIRED_FEATURES=(remote-metadata package-onnx local-ml runtime-catalog training-metadata ml-inference forecasting local-only-metadata)
            FORBIDDEN_FEATURES=(training-auto training-cpu training-wgpu training-cuda training-rocm)
            ;;
        catalog-execute)
            # Compatibility alias. Dependency checks plus aggregate feature
            # assertions avoid recompiling the same local-ML graph solely to
            # verify that get_catalog() package gates are enabled.
            DEPENDENCY_ONLY=1
            CHECK_ARGS=(--package flow-like-catalog --no-default-features --features execute)
            REQUIRED=(
                flow-like-catalog-std
                flow-like-catalog-data
                flow-like-catalog-web
                flow-like-catalog-media
                flow-like-catalog-ml
                flow-like-catalog-industrial
                flow-like-catalog-onnx
                flow-like-catalog-llm
                flow-like-catalog-processing
                flow-like-catalog-geo
                flow-like-catalog-automation
                ort

            )
            FEATURE_PACKAGE="flow-like-catalog"
            REQUIRED_FEATURES=(
                package-std
                package-data
                package-web
                package-media
                package-ml
                package-industrial
                package-onnx
                package-llm
                package-processing
                package-geo
                package-automation
                local-ml
                runtime-catalog
            )
            ;;
        catalog-server-execute)
            DEPENDENCY_ONLY=1
            CHECK_ARGS=(--package flow-like-catalog --no-default-features --features server-execute)
            FORBIDDEN=(flow-like-catalog-automation enigo rdev xcap tauri)
            REQUIRED=(flow-like-catalog-onnx ort)
            FEATURE_PACKAGE="flow-like-catalog"
            REQUIRED_FEATURES=(
                package-std
                package-data
                package-web
                package-media
                package-ml
                package-industrial
                package-onnx
                package-llm
                package-processing
                package-geo
                local-ml
                runtime-catalog
            )
            FORBIDDEN_FEATURES=(package-automation)
            ;;
        catalog-executor)
            # Network executors list desktop automation as metadata but never
            # run it. ONNX remains an explicit executor-local-ml capability.
            DEPENDENCY_ONLY=1
            CHECK_ARGS=(--package flow-like-catalog --no-default-features --features executor)
            FORBIDDEN=("${AUTOMATION_EXECUTE_PACKAGES[@]}" flow-like-browser flow-like-catalog-onnx ort ort-sys face_id tract-tflite wgpu cudarc cubecl-cuda cubecl-hip cubecl-wgpu burn-cuda burn-rocm)
            REQUIRED=(flow-like-ml-forecast burn burn-flex)
            FEATURE_PACKAGE="flow-like-catalog"
            REQUIRED_FEATURES=(executor server remote-metadata portable-execute remote runtime-catalog forecasting local-only-metadata)
            FORBIDDEN_FEATURES=(package-onnx local-ml portable-metadata ml-inference)
            ;;
        catalog-local-runtime)
            # Local and Docker backend services use a complete remote catalog.
            # Broader local ML support remains an explicit local-runtime-ml capability.
            DEPENDENCY_ONLY=1
            CHECK_ARGS=(--package flow-like-catalog --no-default-features --features local-runtime)
            FORBIDDEN=("${AUTOMATION_EXECUTE_PACKAGES[@]}" flow-like-browser flow-like-catalog-onnx ort ort-sys face_id tract-tflite wgpu cudarc cubecl-cuda cubecl-hip cubecl-wgpu burn-cuda burn-rocm)
            REQUIRED=(flow-like-ml-forecast burn burn-flex)
            FEATURE_PACKAGE="flow-like-catalog"
            REQUIRED_FEATURES=(local-runtime server remote-metadata package-std package-data package-web package-media package-ml package-industrial package-llm package-processing package-geo portable-execute remote runtime-catalog forecasting local-only-metadata)
            FORBIDDEN_FEATURES=(package-onnx local-ml portable-metadata ml-inference)
            ;;
        catalog-modifier-local-ml)
            # Representative self-registration check for a modifier spanning
            # several optional catalog packages.
            DEPENDENCY_ONLY=1
            CHECK_ARGS=(--package flow-like-catalog --no-default-features --features local-ml)
            REQUIRED=(flow-like-catalog-onnx ort)
            FEATURE_PACKAGE="flow-like-catalog"
            REQUIRED_FEATURES=(
                package-std
                package-data
                package-web
                package-media
                package-ml
                package-onnx
                package-llm
                package-processing
                local-ml
            )
            FORBIDDEN_FEATURES=(package-automation)
            ;;
        catalog-modifier-data)
            # Database, lake and federation modifiers all follow this same
            # package-data self-registration rule.
            DEPENDENCY_ONLY=1
            CHECK_ARGS=(--package flow-like-catalog --no-default-features --features postgres,bigquery)
            REQUIRED=(flow-like-catalog-data gcp-bigquery-client)
            FEATURE_PACKAGE="flow-like-catalog"
            REQUIRED_FEATURES=(package-data postgres bigquery)
            FORBIDDEN_FEATURES=(portable-metadata all-metadata)
            ;;
        executor-default)
            # Direct users historically receive the portable metadata catalog.
            # Workspace products disable this default and select a named bundle.
            DEPENDENCY_ONLY=1
            CHECK_ARGS=(--package flow-like-executor)
            FORBIDDEN=(flow-like flow-like-editor)
            REQUIRED=(flow-like-runtime flow-like-catalog-onnx)
            FEATURE_PACKAGE="flow-like-catalog"
            REQUIRED_FEATURES=(portable-metadata package-onnx)
            ;;
        executor-server)
            # Guard against an unconditional executor dependency reintroducing
            # metadata for nodes that the remote server cannot execute.
            DEPENDENCY_ONLY=1
            CHECK_ARGS=(--package flow-like-executor --no-default-features --features server)
            FORBIDDEN=(flow-like flow-like-editor "${AUTOMATION_EXECUTE_PACKAGES[@]}" flow-like-browser flow-like-catalog-onnx ort ort-sys face_id tract-tflite wgpu cudarc cubecl-cuda cubecl-hip cubecl-wgpu burn-cuda burn-rocm)
            REQUIRED=(flow-like-runtime flow-like-ml-forecast burn burn-flex)
            FEATURE_PACKAGE="flow-like-catalog"
            REQUIRED_FEATURES=(remote-metadata package-std package-data package-web runtime-catalog forecasting local-only-metadata)
            FORBIDDEN_FEATURES=(portable-metadata package-onnx local-ml ml-inference)
            ;;
        executor-tools-server|executor-tools-server-local-ml|executor-tools-executor|executor-tools-executor-local-ml|executor-tools-local-runtime|executor-tools-local-runtime-ml|executor-tools-server-execute|executor-tools-all-server-execute)
            # Check each executor bundle independently: catalog feature inheritance
            # cannot enable the executor's /tool handler or code sandbox.
            DEPENDENCY_ONLY=1
            CHECK_ARGS=(--package flow-like-executor --no-default-features --features "${boundary#executor-tools-}")
            REQUIRED=(flow-like-bot-tools flow-like-bot-tools-host flow-like-catalog-code-interpreter)
            FEATURE_PACKAGE="flow-like-executor"
            REQUIRED_FEATURES=(code-sandbox bot-tools bot-tools-heavy)
            ;;
        api-bot-tools)
            # API products dispatch executable skills and code to an executor. A sandbox
            # breakout must land in the executor, never in the process holding every
            # tenant's credentials.
            DEPENDENCY_ONLY=1
            CHECK_ARGS=(--package aws-api --package azure-api --package gcp-api --package k8s-api --package local-api --package docker-compose-api)
            FORBIDDEN=(flow-like-executor flow-like-wasm flow-like-catalog-code-interpreter wasmtime cranelift-codegen flow-like-wasix wasmer wasmer-wasix wasmer-vm)
            REQUIRED=(flow-like-bot-tools flow-like-wasm-schema)
            FEATURE_PACKAGE="flow-like-bot-tools"
            FORBIDDEN_FEATURES=(code wasix)
            ;;
        backend-executor-k8s|backend-executor-aws|backend-executor-azure|backend-executor-gcp)
            # Real executor products must use runtime directly. Checking only
            # the shared executor crate misses a binary's own facade dependency.
            DEPENDENCY_ONLY=1
            FORBIDDEN=(flow-like flow-like-editor "${AUTOMATION_EXECUTE_PACKAGES[@]}" flow-like-browser)
            REQUIRED=(flow-like-runtime flow-like-executor flow-like-ml-forecast burn burn-flex)
            FEATURE_PACKAGE="flow-like-catalog"
            REQUIRED_FEATURES=(forecasting local-only-metadata)
            case "$boundary" in
                backend-executor-k8s) CHECK_ARGS=(--package k8s-executor) ;;
                backend-executor-aws) CHECK_ARGS=(--package aws-executor --package aws-executor-ecs --package aws-executor-async) ;;
                # Azure and GCP support CPU forecasting without the broader ML runtime.
                backend-executor-azure)
                    CHECK_ARGS=(--package azure-executor)
                    FORBIDDEN+=(flow-like-catalog-onnx ort ort-sys wgpu cudarc cubecl-cuda cubecl-hip cubecl-wgpu burn-cuda burn-rocm)
                    FORBIDDEN_FEATURES=(package-onnx local-ml ml-inference)
                    ;;
                backend-executor-gcp)
                    CHECK_ARGS=(--package gcp-executor)
                    FORBIDDEN+=(flow-like-catalog-onnx ort ort-sys wgpu cudarc cubecl-cuda cubecl-hip cubecl-wgpu burn-cuda burn-rocm)
                    FORBIDDEN_FEATURES=(package-onnx local-ml ml-inference)
                    ;;
            esac
            ;;
        backend-runtime-local|backend-runtime-docker)
            DEPENDENCY_ONLY=1
            case "$boundary" in
                backend-runtime-local) CHECK_ARGS=(--package local-runtime) ;;
                backend-runtime-docker) CHECK_ARGS=(--package docker-compose-runtime) ;;
            esac
            FORBIDDEN=("${AUTOMATION_EXECUTE_PACKAGES[@]}" flow-like-browser flow-like-api flow-like flow-like-editor)
            REQUIRED=(flow-like-executor flow-like-catalog-onnx flow-like-execution-queue)
            FEATURE_PACKAGE="flow-like-catalog"
            REQUIRED_FEATURES=(local-runtime-ml local-runtime server package-onnx local-ml ml-inference local-only-metadata)
            ;;
        api-remote-catalog)
            # Azure and GCP APIs publish the same catalog as their remote-only
            # executors, so clients never receive ONNX nodes and see automation
            # only as offline metadata. Forecasts run on the query service, so
            # the API links no Burn engine.
            DEPENDENCY_ONLY=1
            CHECK_ARGS=(--package azure-api --package gcp-api)
            FORBIDDEN=(flow-like-catalog-onnx "${AUTOMATION_EXECUTE_PACKAGES[@]}" ort face_id wgpu cudarc cubecl-cuda cubecl-hip cubecl-wgpu burn burn-flex burn-cuda burn-rocm)
            FEATURE_PACKAGE="flow-like-catalog"
            REQUIRED_FEATURES=(remote-metadata package-std package-data package-web runtime-catalog local-only-metadata)
            FORBIDDEN_FEATURES=(package-onnx local-ml portable-execute ml-inference)
            ;;
        api-aws-catalog)
            # AWS APIs advertise ONNX metadata to match their local-ML
            # executors. Data Studio forecasts run on the query service, so the
            # API links no Burn engine.
            DEPENDENCY_ONLY=1
            CHECK_ARGS=(--package aws-api --package aws-api-ecs)
            FORBIDDEN=("${AUTOMATION_EXECUTE_PACKAGES[@]}" ort ort-sys face_id tract-tflite wgpu cudarc cubecl-cuda cubecl-hip cubecl-wgpu burn burn-flex burn-cuda burn-rocm)
            REQUIRED=(flow-like-catalog-onnx)
            FEATURE_PACKAGE="flow-like-catalog"
            REQUIRED_FEATURES=(server-local-metadata remote-metadata package-onnx runtime-catalog local-only-metadata)
            FORBIDDEN_FEATURES=(local-ml portable-execute ml-inference)
            ;;
        query-forecasting)
            # The query service runs Data Studio forecasts on the CPU engine. Check
            # the Lambda alone so the container's feature unification cannot hide
            # a missing runtime.
            DEPENDENCY_ONLY=1
            CHECK_ARGS=(--package aws-query)
            FORBIDDEN=(ort ort-sys wgpu cudarc cubecl-cuda cubecl-hip cubecl-wgpu burn-cuda burn-rocm)
            REQUIRED=(flow-like-ml-forecast burn burn-flex)
            FEATURE_PACKAGE="flow-like-catalog-ml"
            REQUIRED_FEATURES=(forecasting studio execute)
            FORBIDDEN_FEATURES=(inference training training-cpu training-auto training-wgpu training-cuda training-rocm)
            ;;
        api-local-ml-catalog)
            # Local, Kubernetes, and Docker APIs mirror executors that support
            # local ONNX and list desktop automation only as offline metadata.
            # Only the local API links the forecast engine, through its
            # in-process query service.
            DEPENDENCY_ONLY=1
            CHECK_ARGS=(--package local-api --package k8s-api --package docker-compose-api)
            FORBIDDEN=(ort ort-sys face_id tract-tflite "${AUTOMATION_EXECUTE_PACKAGES[@]}" flow-like-browser wgpu cudarc cubecl-cuda cubecl-hip cubecl-wgpu burn-cuda burn-rocm)
            REQUIRED=(flow-like-catalog-onnx)
            FEATURE_PACKAGE="flow-like-catalog"
            REQUIRED_FEATURES=(executor-local-metadata server-local-metadata remote-metadata package-onnx runtime-catalog local-only-metadata)
            FORBIDDEN_FEATURES=(local-ml portable-execute ml-inference)
            ;;
        *)
            fail "unknown boundary '$boundary' (run --list to see valid names)"
            ;;
    esac
    if [ -n "${FORBIDDEN[0]}" ]; then
        FORBIDDEN+=(fastembed)
    else
        FORBIDDEN=(fastembed)
    fi
}

base_cargo_command() {
    BASE_COMMAND=(cargo)
    if [ -n "$CARGO_CONFIG" ]; then
        BASE_COMMAND+=(--config "$CARGO_CONFIG")
    fi
}

append_common_flags() {
    COMMAND+=(--locked)
    if [ "$OFFLINE" -eq 1 ]; then
        COMMAND+=(--offline)
    fi
}

print_command() {
    printf '  CARGO_TARGET_DIR=%q ' "$TARGET_DIR"
    if [ "$DISABLE_RUSTC_WRAPPER" -eq 1 ]; then
        printf 'RUSTC_WRAPPER= RUSTC_WORKSPACE_WRAPPER= '
    fi
    printf '%q ' "${COMMAND[@]}"
    printf '\n'
}

execute_command() {
    if [ "$DISABLE_RUSTC_WRAPPER" -eq 1 ]; then
        CARGO_TARGET_DIR="$TARGET_DIR" RUSTC_WRAPPER= RUSTC_WORKSPACE_WRAPPER= "${COMMAND[@]}"
    else
        CARGO_TARGET_DIR="$TARGET_DIR" "${COMMAND[@]}"
    fi
}

run_compile_check() {
    local boundary="$1"
    base_cargo_command
    COMMAND=("${BASE_COMMAND[@]}" check)
    append_common_flags
    COMMAND+=("${CHECK_ARGS[@]}" --lib)
    log "$boundary: isolated cargo check"
    print_command
    if [ "$DRY_RUN" -eq 0 ]; then
        execute_command
    fi
}

run_dependency_assertions() {
    local boundary="$1"
    local forbidden required violations=0 forbidden_count="${#FORBIDDEN[@]}"
    [ -n "${FORBIDDEN[0]}" ] || forbidden_count=0
    base_cargo_command
    COMMAND=("${BASE_COMMAND[@]}" tree)
    append_common_flags
    # Include every target's conditional dependencies. A host-only tree can
    # otherwise miss a forbidden Windows/macOS/mobile edge entirely.
    COMMAND+=("${CHECK_ARGS[@]}" --target all --edges normal,build --prefix none --format "{p}")
    log "$boundary: dependency boundary ($forbidden_count forbidden packages)"
    print_command

    if [ "$DRY_RUN" -eq 1 ]; then
        if [ "$forbidden_count" -gt 0 ]; then
            printf '  must not contain:'
            printf ' %s' "${FORBIDDEN[@]}"
            printf '\n'
        fi
        if [ -n "${REQUIRED[0]}" ]; then
            printf '  must contain:'
            printf ' %s' "${REQUIRED[@]}"
            printf '\n'
        fi
        return 0
    fi

    TREE_FILE="$(mktemp "${TMPDIR:-/tmp}/flow-like-dependency-tree.XXXXXX")"
    execute_command > "$TREE_FILE"
    for forbidden in "${FORBIDDEN[@]}"; do
        [ -n "$forbidden" ] || continue
        if awk -v package="$forbidden" '$1 == package { found = 1 } END { exit found ? 0 : 1 }' "$TREE_FILE"; then
            echo "[feature-boundaries] forbidden dependency in $boundary: $forbidden" >&2
            awk -v package="$forbidden" '$1 == package { print "  " $0 }' "$TREE_FILE" >&2
            violations=1
        fi
    done
    for required in "${REQUIRED[@]}"; do
        [ -n "$required" ] || continue
        if ! awk -v package="$required" '$1 == package { found = 1 } END { exit found ? 0 : 1 }' "$TREE_FILE"; then
            echo "[feature-boundaries] required dependency missing from $boundary: $required" >&2
            violations=1
        fi
    done
    rm -f "$TREE_FILE"
    TREE_FILE=""
    [ "$violations" -eq 0 ] || return 1
    log "$boundary: dependency boundary passed"
}

run_feature_assertions() {
    local boundary="$1"
    local feature root_line enabled_features violations=0
    [ -n "$FEATURE_PACKAGE" ] || return 0

    base_cargo_command
    COMMAND=("${BASE_COMMAND[@]}" tree)
    append_common_flags
    COMMAND+=(
        "${CHECK_ARGS[@]}"
        --edges features
        --invert "$FEATURE_PACKAGE"
        --prefix none
        --format "{p} {f}"
    )
    log "$boundary: aggregate feature assertions"
    print_command

    if [ "$DRY_RUN" -eq 1 ]; then
        printf '  root package: %s\n' "$FEATURE_PACKAGE"
        if [ -n "${FORBIDDEN_FEATURES[0]}" ]; then
            printf '  must not enable:'
            printf ' %s' "${FORBIDDEN_FEATURES[@]}"
            printf '\n'
        fi
        if [ -n "${REQUIRED_FEATURES[0]}" ]; then
            printf '  must enable:'
            printf ' %s' "${REQUIRED_FEATURES[@]}"
            printf '\n'
        fi
        return 0
    fi

    TREE_FILE="$(mktemp "${TMPDIR:-/tmp}/flow-like-feature-tree.XXXXXX")"
    execute_command > "$TREE_FILE"
    root_line="$(awk -v package="$FEATURE_PACKAGE" '$1 == package && $2 ~ /^v[0-9]/ { print; exit }' "$TREE_FILE")"
    [ -n "$root_line" ] || fail "could not find $FEATURE_PACKAGE in feature tree for $boundary"
    enabled_features="${root_line##* }"

    for feature in "${FORBIDDEN_FEATURES[@]}"; do
        [ -n "$feature" ] || continue
        case ",$enabled_features," in
            *",$feature,"*)
                echo "[feature-boundaries] forbidden aggregate feature in $boundary: $feature" >&2
                violations=1
                ;;
        esac
    done
    for feature in "${REQUIRED_FEATURES[@]}"; do
        [ -n "$feature" ] || continue
        case ",$enabled_features," in
            *",$feature,"*) ;;
            *)
                echo "[feature-boundaries] required aggregate feature missing from $boundary: $feature" >&2
                violations=1
                ;;
        esac
    done
    rm -f "$TREE_FILE"
    TREE_FILE=""
    [ "$violations" -eq 0 ] || return 1
    log "$boundary: aggregate feature assertions passed"
}

if [ "$DRY_RUN" -eq 0 ]; then
    command -v cargo >/dev/null 2>&1 || fail "cargo is not installed"
    mkdir -p "$TARGET_DIR"
fi

for boundary in "${BOUNDARIES[@]}"; do
    configure_boundary "$boundary"
    case "$MODE" in
        check)
            if [ "$DEPENDENCY_ONLY" -eq 1 ]; then
                log "$boundary: dependency-only boundary skipped in check mode"
            else
                run_compile_check "$boundary"
            fi
            ;;
        deps)
            run_dependency_assertions "$boundary"
            run_feature_assertions "$boundary"
            ;;
        all)
            if [ "$DEPENDENCY_ONLY" -eq 0 ]; then
                run_compile_check "$boundary"
            fi
            run_dependency_assertions "$boundary"
            run_feature_assertions "$boundary"
            ;;
    esac
done

log "all requested feature boundaries passed"
