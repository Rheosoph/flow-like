FROM public.ecr.aws/amazonlinux/amazonlinux:2023 AS build
COPY rust-toolchain.toml /rust-toolchain.toml

WORKDIR /app

ARG CARGO_BUILD_JOBS

RUN yum update -y && \
    yum install -y \
        findutils \
        binutils \
        clang \
        cmake \
        gcc \
        gcc-c++ \
        git \
        make \
        openssl-devel \
        pkgconf-pkg-config \
        unzip \
        xz && \
    curl -LO https://github.com/protocolbuffers/protobuf/releases/download/v25.3/protoc-25.3-linux-aarch_64.zip && \
    unzip protoc-25.3-linux-aarch_64.zip -d /usr/local && \
    rm protoc-25.3-linux-aarch_64.zip && \
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain none && \
    /root/.cargo/bin/rustup toolchain install && \
    yum remove -y xz && \
    yum clean all

ENV PATH="/root/.cargo/bin:${PATH}"

COPY . .

# Copy the binary before releasing the shared cache lock; caches may be evicted.
RUN --mount=type=cache,id=flow-like-rust-beta-2026-09-27-amazonlinux2023-arm64-registry,target=/root/.cargo/registry,sharing=locked \
    --mount=type=cache,id=flow-like-rust-beta-2026-09-27-amazonlinux2023-arm64-git,target=/root/.cargo/git,sharing=locked \
    --mount=type=cache,id=flow-like-rust-beta-2026-09-27-amazonlinux2023-arm64-target,target=/app/target,sharing=locked \
    sh .github/scripts/refresh-cargo-source-mtimes.sh && \
    source "$HOME"/.cargo/env && \
    if [ -n "${CARGO_BUILD_JOBS:-}" ]; then export CARGO_BUILD_JOBS; fi && \
    cargo build --locked --release --manifest-path=apps/backend/aws/file-tracker/Cargo.toml 2>&1 && \
    cp target/release/file-tracker /app/file-tracker && \
    strip --strip-all /app/file-tracker

ARG CRDB_CA_URL
RUN if [ -n "$CRDB_CA_URL" ]; then \
      curl -fsSL "$CRDB_CA_URL" -o /app/db-root.crt; \
    else \
      touch /app/db-root.crt; \
    fi

FROM public.ecr.aws/lambda/provided:al2023-arm64

# Patch runtime packages separately from the builder (ALAS2023-2026-3430).
ARG AL2023_SECURITY_RELEASE=2023.12.20261112
RUN set -eu; \
    dnf upgrade -y --releasever="${AL2023_SECURITY_RELEASE}" rpm rpm-libs; \
    for package in rpm rpm-libs; do \
        installed_version="$(rpm -q --qf '%{VERSION}-%{RELEASE}' "$package")"; \
        test "$(rpm --eval "%{lua:print(rpm.vercmp('${installed_version}', '4.16.1.3-29.amzn2023.0.10'))}")" -ge 0; \
    done; \
    dnf clean all

COPY LICENSE /usr/share/licenses/flow-like/LICENSE

COPY --from=build /app/file-tracker ${LAMBDA_RUNTIME_DIR}/bootstrap
COPY --from=build /app/db-root.crt /var/runtime/certs/root.crt

RUN chmod +x ${LAMBDA_RUNTIME_DIR}/bootstrap && \
    test -x ${LAMBDA_RUNTIME_DIR}/bootstrap

ENV RUST_LOG=info

CMD ["bootstrap"]
