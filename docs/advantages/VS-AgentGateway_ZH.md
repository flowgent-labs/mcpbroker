# 1. MCPBroker 与 AgentGateway 对比

[English](VS-AgentGateway.md)

**把多个业务 API 编排成一次 MCP 工具调用。** 从前序响应提取字段驱动后续调用，按列表批量执行，再将结果聚合为统一响应。 [MCPBroker 架构](../architecture/MCPBroker-Whitepaper_ZH.md)

## 1.1 能力对比

| 场景/能力 | AgentGateway 1.8.x | MCPBroker |
| --- | :---: | :---: |
| 故障域、安全与性能隔离 | 共享资源池 | ✅ 原生支持, 独立故障域、访问策略、CPU/MEM 预算 (独立弹性伸缩) |
| 普通 Business Http API 暴露 MCP | ✅ OpenAPI targets | ✅ 原生支持, 基于 OpenAPI 丝滑创建 Native Tools |
| 现有 MCP Server 代理 | ✅ Virtual MCP targets | ✅ 原生支持, Virtual Tools (`kind: proxy`) |
| 普通 CLI 获准命令行暴露 MCP | ❌ | ✅ 原生支持, Virtual Tools (`kind: command`) |
| 普通 Business Http API **字段级聚合与编排** | ❌ | ✅ 原生支持, Virtual Tools (`kind: http`) |
| 文件 Business Http API 暴露 MCP | ❌ | ✅ 原生支持, 将命令输出保存为文件产物并签名 |
| A2A 代理 | ✅ | 规划中 |
| 跨网络边界 **MCP 中继** | ❌ | ✅ 原生支持, `CONNECT` 隧道和 `FILE` based 通信, Backends(kind: `relay`) |
| 调用追踪和可观测分析 | ✅ OTEL | ✅ OTEL |

✅ 内置支持 · ❌ 官方文档中未提供对应的内置能力 · — 不适用 · 空白 未确认

在 Kubernetes 上，每个 `VirtualMCPServer` 对应独立的 Deployment。 [AgentGateway Virtual MCP](https://agentgateway.dev/docs/kubernetes/latest/documentation/mcp/virtual/) · [MCPBroker Kubernetes 部署实现](../../src/api/src/deploy/kubernetes.rs)

AgentGateway 支持 CEL 改写 MCP 请求和响应、外部 ExtMCP 处理器，以及接入实现 MCP 的 stdio 子进程。 [Guardrail 处理器](https://agentgateway.dev/docs/standalone/latest/documentation/mcp/guardrails/processors/) · [后端配置](https://agentgateway.dev/docs/standalone/latest/documentation/configuration/backends/) · [OpenAPI 集成](https://agentgateway.dev/docs/standalone/latest/integrations/mcp/servers/openapi/) · [可观测性](https://agentgateway.dev/docs/standalone/latest/documentation/observability/)

## 1.2 实际集成场景

### 1.2.1 聚合已有 MCP 服务

两个产品都能把已部署的 MCP 服务接入同一入口。AgentGateway 使用 **Virtual MCP**，MCPBroker 使用命名后端。配置各上游的传输和认证后，Agent 可以在同一入口发现并调用工具。 [AgentGateway Virtual MCP](https://agentgateway.dev/docs/standalone/latest/integrations/mcp/servers/virtual/) · [MCPBroker 后端分发](../../src/relay/src/dispatch.rs)

MCPBroker 的 `kind: proxy` 节点将流水线参数映射为标准 MCP `tools/call`，调用指定后端工具，并将结果交给后续节点。ClickHouse 示例先生成受限 SQL，再调用实际 ClickHouse MCP 服务并投影结果。 [ClickHouse 代理配置](../../use-cases/autonomy-troubleshooting-operations/deploy/mcpbroker-api/config/manifests/mcpserver/clickhouse-proxy.v1.virtualmcpserver.yaml) · [上游 MCP 实现](../../src/broker/src/upstream/client.rs)

- DevSecOps 与软件交付

接入 SonarQube MCP 和 Sonatype IQ Server 的 MCP 端点，让 Agent 在代码审查时查询质量与安全问题，并核对依赖风险及 Lifecycle 策略。 [SonarQube MCP](https://docs.sonarsource.com/sonarqube-mcp-server) · [Sonatype IQ Server MCP](https://help.sonatype.com/en/connect-an-ai-coding-assistant.html)

- 支付与数字资产

接入 Stripe MCP 查询支付记录，接入 Binance MCP 查询已授权的账户信息或行情。 [Stripe MCP](https://docs.stripe.com/mcp) · [Binance MCP](https://www.binance.com/en-ZA/support/faq/detail/7a6e676e36fb455d96478932cb12d9f3)

### 1.2.2 用 Virtual Tools 编排业务 API 和普通 CLI

MCPBroker 在一份 manifest 中定义工具入参、步骤依赖和返回结构。流程可复用 OpenAPI 导入的 Native Tools，也可调用 HTTP API 或执行获准的 CLI 子命令。

- 聚合 SonarQube 问题与源码片段

> Agent 调用一次 `get_overall_issues`。流水线先查询项目问题，再提取问题 ID，并发调用源码片段 API，最后把问题和源码上下文合并为一份结果。 [SonarQube 工具配置](../../use-cases/autonomy-troubleshooting-operations/deploy/mcpbroker-api/config/manifests/mcpserver/sonarqube.v1.virtualmcpserver.yaml)

- 查询并下载 GCP 微服务日志

> Agent 向 `gcp_log_download` 提供时间范围、命名空间、Deployment 或 Pod 标签及关键字。流水线用 `jq` 构造过滤条件，再执行获准的 `gcloud logging read`。启用产物服务后，Agent 收到 JSON 日志的签名下载链接。 [GCP 日志工具配置](../../use-cases/autonomy-troubleshooting-operations/deploy/mcpbroker-api/config/manifests/mcpserver/gcp-log-query.v1.virtualmcpserver.yaml) · [GCP 用例](../../use-cases/autonomy-troubleshooting-operations)

- 下载 GCS 文件产物

> Agent 选择配置允许访问的 GCS 对象。流水线用 `gcloud storage cp` 获取文件，将二进制内容保存在产物目录，再返回签名下载链接。 [GCS 下载工具配置](../../use-cases/autonomy-troubleshooting-operations/deploy/mcpbroker-api/config/manifests/mcpserver/gcp-storage.v1.virtualmcpserver.yaml)

- 排查 Flink 集群并按需重启作业

> Agent 先查询 Deployment 状态、日志和告警事件。命名空间启用写权限后，`k8s_flink_deployment_apply` 接收 Base64 编码的 `FlinkDeployment` YAML。工具解码并校验资源，再通过 stdin 交给 `kubectl apply -f -`。当 `spec.restartNonce` 变化时，Flink Operator 按当前 `upgradeMode` 重启作业。 [Flink 流水线](../../use-cases/autonomy-troubleshooting-operations/deploy/mcpbroker-api/config/manifests/mcpserver/k8s-flink-diagnosis.v1.virtualmcpserver.yaml) · [Flink 用例](../../use-cases/autonomy-troubleshooting-operations) · [Flink 重启机制](https://nightlies.apache.org/flink/flink-kubernetes-operator-docs-main/docs/managing/job-management/#restarting-without-a-spec-change)

### 1.2.3 用 Relayer 跨越沙箱网络边界

- 沙箱或 VM 无法直连业务上游时，Relay Bridge 通过共享目录把 JSON-RPC 请求交给宿主机上的 Relay Server。Server 按配置调用上游 MCP 服务或执行获准命令，再将响应和产物引用写回同一目录。文件队列保存读取进度，进程重启后可从已记录的 offset 继续。[Relay 部署](../../deploy/README.md#relay) · [文件队列验证](../../use-cases/autonomy-troubleshooting-operations)
