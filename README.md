# MCP Broker

[![Rust](https://img.shields.io/badge/rust-1.99.1-000000?logo=rust)](https://www.rust-lang.org/)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue)](LICENSE)

Enterprise-grade stateless MCP broker. Creates virtual MCP servers from OpenAPI 2 and 3 schemas, exposes native and declarative pipeline tools, and relays MCP requests across network boundaries through pluggable transports.

[简体中文](README_ZH.md)

## Features

- **Runtime OpenAPI import** turns API operations into a Kubernetes-style [manifest](etc/manifests/schema/virtualmcpserver.v1.schema.json) consumed by a single Rust binary.
- **Virtual tools** compose native calls, named HTTP backends, jq, bounded foreach, emitted values, and allowlisted relay commands.
- **Control plane** provides an Axum API, a React console with applied and desired manifest views, workload controls, and an interactive CLI.
- **Observability** connects the console to Prometheus metrics, Jaeger trace waterfalls, Relay health and persisted internal alerts. [Deployment configuration](deploy/README.md#console-operations-and-telemetry-queries)
- **Workloads** run as host processes, Docker containers, or Kubernetes Deployments with optional per-instance Envoy HTTPRoutes.
- **Relay** routes named MCP requests and host commands over durable file queues or direct HTTP. In a manifest, `transport` selects a named relay such as `relay-bridge` or execution within the Broker with `local`. CONNECT supports approved HTTPS origins.

## Architecture

[Architecture whitepaper](docs/architecture/MCPBroker-Whitepaper.md) · [中文架构白皮书](docs/architecture/MCPBroker-Whitepaper_ZH.md)

[MCPBroker vs. AgentGateway](docs/advantages/VS-AgentGateway.md) · [Configuration examples](etc/manifests/mcpserver/README.md)

## Quick start

Use Rust 1.99.1 and run from the repository root.

```sh
cargo build --locked
MCPBROKER__STORAGE__SQLITE__URL=sqlite://./.sqlite/mcpbroker.db \
  ./target/debug/mcpbroker -c etc/mcpbroker.yaml broker --name httpbin-mcp
```

The broker imports `broker.manifests_dir` at startup and serves `httpbin-mcp` at `http://127.0.0.1:8081/mcp`. You can omit `--name` when the catalog contains exactly one server. Each `spec.nativeTools` entry binds an OpenAPI 2 or 3 schema to a named HTTP backend. Exposure rules use names such as `get_issues_list`, converted from `getIssuesList`. Use `tools/list` to discover the available names. [Manifest examples](etc/manifests/mcpserver/README.md)

```sh
curl -fsS http://127.0.0.1:8081/mcp \
  -H 'Content-Type: application/json' \
  -H 'Accept: application/json, text/event-stream' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"inspect_http_request","arguments":{"tag":"local-check"}}}'
```

The `inspect_http_request` tool uses HTTPBin to generate a correlation ID, echo it with the tag, and return the resulting URL. [HTTPBin](https://httpbin.org/)

To run the control plane on the same machine, assign different addresses to `server.api.bind` and `server.broker.bind`. Build the UI with Node.js 22.12 or later. The API serves the built UI under its own origin.

```sh
npm --prefix web ci
npm --prefix web run build
./target/debug/mcpbroker -c etc/mcpbroker.yaml api
./target/debug/mcpbroker -c etc/mcpbroker.yaml console
```

The terminal accepts `list`, `show NAME`, `create FILE`, `delete NAME`, and `quit`. Supply `MCP_BROKER_TOKEN` for an OIDC-protected API. Each subcommand accepts `-E <file>` to load an environment file.

The control plane accepts versioned migration DML, a startup manifest directory, and Kubernetes custom resources watched by `mcpbroker controller`. [Declarative resource inputs](docs/architecture/MCPBroker-Whitepaper.md#declarative-resource-inputs)

## Deployment

| Mode | Control-plane dependency | Managed resources |
| --- | --- | --- |
| Host | Local executable and writable workload directory | `mcpbroker-<name>` child process |
| Docker | Docker Engine access and a preloaded runtime image | `mcpbroker-<name>` container |
| K8S-Envoy | Kubernetes access, with Gateway API and Envoy for optional ingress | Secret, Deployment, Service, and optional HTTPRoute |
| File relay | Shared project volume and matching queue keys | VM proxy, host worker, request/response logs and offsets |

See the [deployment guide](deploy/README.md), the [federation contract](web/README.md), and the [end-to-end use case](use-cases/README.md).

## Verification

```sh
cargo fmt --all --check
cargo test --workspace --locked
npm --prefix web run build
```

Run Docker Compose and the verifiers from the [autonomy operations use case](use-cases/autonomy-operations).

## License

[Apache License 2.0](LICENSE)
