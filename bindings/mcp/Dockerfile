# syntax=docker/dockerfile:1@sha256:4edf897a3ffa55b89f906fc8cc78afdb3f1834cc9c7083565e611a8a7d5fe99e
ARG RUST_IMAGE=rust:1.98.1-slim-bookworm@sha256:ff521445a372125ed4f76e1453a1f8098f2d05332d1601d30db1c1f62757e730
ARG MCP_RUNTIME_IMAGE=debian:trixie-slim@sha256:353279db7fe205451ab3aaf24621c31ce51c344b72fc8a1e9e8003dc03833747
FROM ${RUST_IMAGE} AS builder
ARG RUST_IMAGE
ARG TARGETARCH
WORKDIR /build
RUN apt-get update && apt-get install -y --no-install-recommends cmake clang pkg-config make ca-certificates && rm -rf /var/lib/apt/lists/*
COPY Cargo.toml Cargo.lock ./
COPY .cargo .cargo
COPY crates crates
COPY bindings bindings
COPY LICENSE SECURITY.md ./
# The server embeds its documentation from these canonical sources.
COPY spec spec
COPY docs docs
COPY conformance conformance
COPY scripts/build-mcp.sh scripts/build-mcp.sh
ARG MCP_FEATURES=sandbox,widget
RUN --mount=type=cache,id=qspquest-mcp-registry-${TARGETARCH},target=/usr/local/cargo/registry \
    --mount=type=cache,id=qspquest-mcp-git-${TARGETARCH},target=/usr/local/cargo/git \
    sh scripts/build-mcp.sh --check-features "$MCP_FEATURES" \
    && case ",$MCP_FEATURES," in *,widget,*) cargo install wasm-bindgen-cli --version 0.2.129 --locked ;; esac \
    && sh scripts/build-mcp.sh --features "$MCP_FEATURES"

RUN --mount=type=bind,source=docker/inventory.sh,target=/tmp/inventory.sh \
    sh /tmp/inventory.sh /build/inventories/builder builder "$RUST_IMAGE"

FROM ${MCP_RUNTIME_IMAGE} AS runtime-source
ARG MCP_RUNTIME_IMAGE
RUN apt-get -o APT::Update::Error-Mode=any update \
    && apt-get install -y --no-install-recommends ca-certificates libc-bin libc6 \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --uid 10001 --create-home qspquest
COPY --from=builder /build/inventories/ /opt/qspquest/inventories/
COPY LICENSE /opt/qspquest/licenses/
COPY THIRD-PARTY-NOTICES.txt /opt/qspquest/licenses/
COPY bindings/mcp/assets/templates/iv.qsp /opt/qspquest/starter/iv.qsp

FROM runtime-source AS public-files
COPY --from=builder /build/target/release/qspquest-mcp /usr/local/bin/qspquest-mcp
RUN --network=none \
    --mount=type=bind,source=docker/inventory.sh,target=/tmp/inventory.sh,readonly \
    --mount=type=bind,source=docker/prepare-mcp-runtime.sh,target=/tmp/prepare-mcp-runtime.sh,readonly \
    sh /tmp/prepare-mcp-runtime.sh public "$MCP_RUNTIME_IMAGE"

FROM builder AS managed-builder
RUN --mount=type=cache,id=qspquest-mcp-registry-${TARGETARCH},target=/usr/local/cargo/registry \
    --mount=type=cache,id=qspquest-mcp-git-${TARGETARCH},target=/usr/local/cargo/git \
    if ! command -v wasm-bindgen >/dev/null 2>&1; then cargo install wasm-bindgen-cli --version 0.2.129 --locked; fi \
    && sh scripts/build-mcp.sh --features sandbox,widget,managed

FROM runtime-source AS managed-files
COPY --from=managed-builder /build/target/release/qspquest-mcp /usr/local/bin/qspquest-mcp
RUN --network=none \
    --mount=type=bind,source=docker/inventory.sh,target=/tmp/inventory.sh,readonly \
    --mount=type=bind,source=docker/prepare-mcp-runtime.sh,target=/tmp/prepare-mcp-runtime.sh,readonly \
    sh /tmp/prepare-mcp-runtime.sh managed "$MCP_RUNTIME_IMAGE"

FROM scratch AS mcp-runtime
LABEL org.opencontainers.image.title="QSPQuest MCP server" \
      org.opencontainers.image.vendor="UniBio Intelligence" \
      org.opencontainers.image.licenses="Apache-2.0" \
      org.opencontainers.image.source="https://github.com/unibio-intelligence/qspquest" \
      org.opencontainers.image.description="QSPQuest MCP server with a synthetic starter model"
USER 10001:10001
ENV PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
    QSPQUEST_MCP_TIER=free QSPQUEST_MCP_CONCURRENCY=2 QSPQUEST_LIBRARY_DIR=/opt/qspquest/starter
EXPOSE 8080
ENTRYPOINT ["qspquest-mcp"]
CMD ["--http", "0.0.0.0:8080"]

FROM mcp-runtime AS public
COPY --from=public-files /runtime/ /

FROM mcp-runtime AS managed
COPY --from=managed-files /runtime/ /
# Authentication and platform URLs must be configured before this target is started.
ENV QSPQUEST_MANAGED_ENABLED=1
