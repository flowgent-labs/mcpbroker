# MCP Broker

[![Rust](https://img.shields.io/badge/rust-1.99.1-000000?logo=rust)](https://www.rust-lang.org/)
[![许可证](https://img.shields.io/badge/license-Apache--2.0-blue)](LICENSE)

企业级无状态 MCP Broker。根据 OpenAPI 2 和 3 Schema 创建虚拟 MCP 服务，提供原生工具与声明式流水线工具，并通过可插拔传输跨网络边界转发 MCP 请求。

[English](README.md)

## 功能

- **运行时导入 OpenAPI** 将 API 操作转换成 Kubernetes 风格的 [manifest](etc/manifests/schema/virtualmcpserver.v1.schema.json)，由同一个 Rust 二进制加载。
- **虚拟工具** 组合 native call、命名 HTTP 上游、jq、并发受限的 foreach、emit 和 relay 命令。
- **控制面** 提供 Axum 管理 API、支持期望和已应用清单的 React 控制台、工作负载管理和交互式命令行。
- **可观测性** 在控制台中查看 Prometheus 指标、Jaeger 调用链瀑布图、Relay 健康状态和内部告警。[部署配置](deploy/README.md#console-operations-and-telemetry-queries)
- **工作负载** 可运行于宿主机进程、Docker 容器或可选独立 Envoy HTTPRoute 的 Kubernetes Deployment。
- **Relay** 经持久化文件队列或直连 HTTP 转发命名 MCP 请求与宿主机命令。Manifest 的 `transport` 显式选择 `relay-bridge` 等中继通道，或用 `local` 在 Broker 内直连和执行。CONNECT 支持访问获准的 HTTPS 目标。

## 架构

[中文架构白皮书](docs/architecture/MCPBroker-Whitepaper_ZH.md) · [Architecture whitepaper](docs/architecture/MCPBroker-Whitepaper.md)

[MCPBroker 与 AgentGateway 对比](docs/advantages/VS-AgentGateway_ZH.md) · [配置示例](etc/manifests/mcpserver/README.md)

## 快速开始

在项目根目录使用 Rust 1.99.1 构建并启动示例实例。

```sh
cargo build --locked
MCPBROKER__STORAGE__SQLITE__URL=sqlite://./.sqlite/mcpbroker.db \
  ./target/debug/mcpbroker -c etc/mcpbroker.yaml broker --name httpbin-mcp
```

Broker 启动时导入 `broker.manifests_dir`，在 `http://127.0.0.1:8081/mcp` 提供 `httpbin-mcp`。目录库只有一个实例时可省略 `--name`。`spec.nativeTools` 按后端绑定 OpenAPI 2 或 3 Schema。配置 `expose` 时使用转换后的工具名，例如 `getIssuesList` 变为 `get_issues_list`。客户端可通过 `tools/list` 获取公开工具名。[清单示例](etc/manifests/mcpserver/README.md)

```sh
curl -fsS http://127.0.0.1:8081/mcp \
  -H 'Content-Type: application/json' \
  -H 'Accept: application/json, text/event-stream' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"inspect_http_request","arguments":{"tag":"local-check"}}}'
```

`inspect_http_request` 调用 HTTPBin 生成关联 ID，再发送带该 ID 和标签的 GET 请求，返回关联 ID、标签和 URL。[HTTPBin](https://httpbin.org/)

同机同时运行控制面和数据面时，分别为 `server.api.bind` 与 `server.broker.bind` 配置不同监听地址。Web 控制台需要 Node.js 22.12 或更新版本。

```sh
npm --prefix web ci
npm --prefix web run build
./target/debug/mcpbroker -c etc/mcpbroker.yaml api
./target/debug/mcpbroker -c etc/mcpbroker.yaml console
```

命令行支持 `list`、`show NAME`、`create FILE`、`delete NAME` 和 `quit`。访问启用 OIDC 的管理 API 时设置 `MCP_BROKER_TOKEN`。所有子命令均支持 `-E <file>`。

控制面支持版本化 Migration DML、启动时导入 manifest 目录，以及由 `mcpbroker controller` 监听的 Kubernetes 自定义资源。[三种声明式创建和修改方式](docs/architecture/MCPBroker-Whitepaper_ZH.md#declarative-resource-inputs)

## 部署

| 模式 | 控制面依赖 | 受管资源 |
| --- | --- | --- |
| Host | 本机二进制和可写工作负载目录 | `mcpbroker-<name>` 子进程 |
| Docker | Docker Engine 和预加载镜像 | `mcpbroker-<name>` 容器 |
| K8S-Envoy | Kubernetes，按需安装 Gateway API 和 Envoy | Secret、Deployment、Service、可选 HTTPRoute |
| File Relay | 共享项目目录和一致的队列密钥 | VM proxy、host worker、请求与响应队列及 offset |

[部署指南](deploy/README.md) · [Module Federation 契约](web/README.md) · [E2E 用例](use-cases/README.md)

## 验证

```sh
cargo fmt --all --check
cargo test --workspace --locked
npm --prefix web run build
```

通过 Docker Compose 启动并验证十个 MCP 服务。[线上故障排查用例](use-cases/autonomy-operations)

## 许可证

[Apache License 2.0](LICENSE)
