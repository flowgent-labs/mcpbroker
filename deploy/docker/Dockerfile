ARG RUST_IMAGE=rust:1.99.1-bookworm
ARG NODE_IMAGE=node:22-bookworm-slim
ARG RUNTIME_IMAGE=debian:bookworm-slim
ARG FIXTURE_BASE_IMAGE=broker-runtime

FROM ${RUST_IMAGE} AS broker-build
ARG CARGO_BUILD_JOBS=2
ARG MCPBROKER_CARGO_FEATURES=
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY migration ./migration
RUN set -eu; \
    if [ -n "$MCPBROKER_CARGO_FEATURES" ]; then \
        set -- --features "$MCPBROKER_CARGO_FEATURES"; \
    else \
        set --; \
    fi; \
    cargo build --locked --release --jobs "${CARGO_BUILD_JOBS}" -p mcpbroker-cmd --bin mcpbroker "$@"

FROM ${NODE_IMAGE} AS web-build
WORKDIR /web
COPY web/package.json web/package-lock.json ./
RUN npm ci
COPY web/index.html web/tsconfig.json web/vite.config.ts ./
COPY web/src ./src
RUN npm run build && test -s dist/index.html && test -s dist/assets/mcpbroker-remoteEntry.js

FROM ${RUNTIME_IMAGE} AS broker-runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 65532 broker \
    && useradd --uid 65532 --gid 65532 --create-home broker \
    && install -d -o 65532 -g 65532 /opt/mcpbroker/.sqlite /opt/mcpbroker/data/workloads /run/secrets/mcpbroker/broker /workspace /sandboxes
WORKDIR /opt/mcpbroker
COPY --from=broker-build /src/target/release/mcpbroker /usr/local/bin/mcpbroker
COPY --from=web-build /web/dist ./web/dist
COPY etc ./etc
USER 65532:65532
ENTRYPOINT ["mcpbroker"]
CMD ["broker", "-f", "etc/manifests/mcpserver/httpbin.v1.virtualmcpserver.yaml"]

FROM ${FIXTURE_BASE_IMAGE} AS fixtures
USER root
RUN apt-get update \
    && apt-get install -y --no-install-recommends openssl python3 \
    && rm -rf /var/lib/apt/lists/*
USER 65532:65532

FROM broker-runtime AS runtime
