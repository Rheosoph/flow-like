# syntax=docker/dockerfile:1.4
FROM rust:1.97.1-bookworm AS builder
COPY rust-toolchain.toml /rust-toolchain.toml
RUN rustup toolchain install

RUN apt-get update && apt-get install -y \
    cmake \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app
COPY . .

ARG CARGO_BUILD_JOBS=2
ENV CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS}

RUN --mount=type=cache,target=/cargo-home,id=cargo-home-rust-beta-2026-09-27,sharing=shared \
    --mount=type=cache,target=/app/target,id=cargo-target-compiler-rust-beta-2026-09-27,sharing=locked \
    sh .github/scripts/refresh-cargo-source-mtimes.sh && \
    CARGO_HOME=/cargo-home cargo build --locked --release --package k8s-compiler && \
    cp /app/target/release/k8s-compiler /tmp/compiler

FROM debian:bookworm-slim

COPY LICENSE /usr/share/licenses/flow-like/LICENSE

RUN apt-get update && apt-get install -y \
    ca-certificates curl \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app
COPY --from=builder /tmp/compiler /app/compiler

RUN useradd -r -u 1000 flowlike && chown -R flowlike:flowlike /app
USER flowlike
EXPOSE 8081 9091
ENV RUST_LOG=info
CMD ["/app/compiler"]
