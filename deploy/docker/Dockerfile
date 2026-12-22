ARG RUST_IMAGE=rust:1.99.1-bookworm
ARG NODE_IMAGE=node:22-bookworm-slim
ARG RUNTIME_IMAGE=debian:bookworm-slim

FROM ${RUST_IMAGE} AS broker-build
ARG CARGO_BUILD_JOBS=2
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY migration ./migration
RUN cargo build --locked --release --jobs "${CARGO_BUILD_JOBS}" -p mcp-broker-cmd --bin mcp-broker

FROM ${NODE_IMAGE} AS web-build
WORKDIR /web
COPY web/package.json web/package-lock.json ./
RUN npm ci
COPY web/index.html web/tsconfig.json web/vite.config.ts ./
COPY web/src ./src
RUN npm run build && test -s dist/index.html && test -s dist/assets/mcp-broker-remoteEntry.js

FROM ${RUNTIME_IMAGE} AS broker-runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 65532 broker \
    && useradd --uid 65532 --gid 65532 --create-home broker \
    && install -d -o 65532 -g 65532 /opt/mcp-broker/data /opt/mcp-broker/.sqlite /workspace /sandboxes
WORKDIR /opt/mcp-broker
COPY --from=broker-build /src/target/release/mcp-broker /usr/local/bin/mcp-broker
COPY --from=web-build /web/dist ./web/dist
COPY etc ./etc
USER 65532:65532
ENTRYPOINT ["mcp-broker"]
CMD ["broker"]

FROM broker-runtime AS fixtures
USER root
RUN apt-get update \
    && apt-get install -y --no-install-recommends openssl python3 \
    && rm -rf /var/lib/apt/lists/* \
    && install -d -o 65532 -g 65532 \
        /sandboxes/sonarqube-mcp /sandboxes/gcp-logging-mcp /sandboxes/k8s-flink-diagnosis-mcp
USER 65532:65532

FROM broker-runtime AS runtime
