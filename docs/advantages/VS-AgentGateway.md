# 1. MCPBroker vs. AgentGateway

[简体中文](VS-AgentGateway_ZH.md)

**Turn multiple business APIs into one MCP tool.** Bind response fields to downstream calls, fan out over lists, and aggregate the results in a single response. [MCPBroker architecture](../architecture/MCPBroker-Whitepaper.md)

## 1.1 Capability comparison

| Scenario or capability | AgentGateway 1.8.x | MCPBroker |
| --- | :---: | :---: |
| Fault domain, Security and Performance isolation | Shared resources | ✅ Built-in per-server fault domains, access policies, and CPU/memory budgets with independent scaling |
| Expose business APIs as MCP tools | ✅ OpenAPI targets | ✅ Built-in support for creating Native Tools from OpenAPI |
| Proxy existing MCP servers | ✅ Virtual MCP targets | ✅ Built-in Virtual Tools & Backends (`kind: proxy`) |
| Expose approved CLI commands as MCP tools | ❌ | ✅ Built-in Virtual Tools with (`kind: command`) |
| **Field-level aggregation and orchestration** of business APIs | ❌ | ✅ Built-in Virtual Tools (`kind: http`) |
| Expose file-oriented business APIs through MCP | ❌ | ✅ Built-in support for saving command output as a file and signing the download |
| A2A proxy | ✅ | Planning |
| **MCP relay** across complex network boundaries | ❌ | ✅ Built-in `CONNECT` tunnels and file-based transport via `kind: relay` backends |
| Tool call tracing and observability | ✅ OTEL | ✅ OTEL |

✅ Built in · ❌ No corresponding built-in feature in the published documentation · — Not applicable · Blank Unconfirmed

In Kubernetes, each `VirtualMCPServer` gets its own Deployment. [AgentGateway Virtual MCP](https://agentgateway.dev/docs/kubernetes/latest/documentation/mcp/virtual/) · [MCPBroker Kubernetes deployer](../../src/api/src/deploy/kubernetes.rs)

AgentGateway supports CEL rewrites of MCP requests and responses, external ExtMCP processors, and stdio subprocesses that implement MCP. [Guardrail processors](https://agentgateway.dev/docs/standalone/latest/documentation/mcp/guardrails/processors/) · [Backend configuration](https://agentgateway.dev/docs/standalone/latest/documentation/configuration/backends/) · [OpenAPI integration](https://agentgateway.dev/docs/standalone/latest/integrations/mcp/servers/openapi/) · [Observability](https://agentgateway.dev/docs/standalone/latest/documentation/observability/)

## 1.2 Really scenarios

### 1.2.1 Federate existing MCP servers

> Both products can put deployed MCP services behind a single endpoint. AgentGateway uses **Virtual MCP**, and MCPBroker uses named backends. With each upstream's transport and authentication configured, agents can discover and call the tools from one endpoint. [AgentGateway Virtual MCP](https://agentgateway.dev/docs/standalone/latest/integrations/mcp/servers/virtual/) · [MCPBroker backend dispatch](../../src/relay/src/dispatch.rs)

> MCPBroker's `kind: proxy` pipeline step maps arguments, issues a standard MCP `tools/call` to a fixed upstream tool, and exposes the result to later steps. The ClickHouse example builds a bounded SQL query, calls the real ClickHouse MCP server, and projects the response. [ClickHouse proxy manifest](../../use-cases/autonomy-troubleshooting-operations/deploy/mcpbroker-api/config/manifests/mcpserver/clickhouse-proxy.v1.virtualmcpserver.yaml) · [Upstream MCP implementation](../../src/broker/src/upstream/client.rs)

- DevSecOps and software delivery

> Connect SonarQube MCP and the Sonatype IQ Server MCP endpoint so agents can review code quality and security findings alongside dependency risks and Lifecycle policies during code review. [SonarQube MCP](https://docs.sonarsource.com/sonarqube-mcp-server) · [Sonatype IQ Server MCP](https://help.sonatype.com/en/connect-an-ai-coding-assistant.html)

- Payments and digital assets

> Connect Stripe MCP to look up payment records and Binance MCP to query authorized account information or market data. [Stripe MCP](https://docs.stripe.com/mcp) · [Binance MCP](https://www.binance.com/en-ZA/support/faq/detail/7a6e676e36fb455d96478932cb12d9f3)

### 1.2.2 Compose business APIs and ordinary CLIs with Virtual Tools

MCPBroker defines tool inputs, step dependencies, and outputs in a single manifest. A workflow can reuse Native Tools imported from OpenAPI, call HTTP APIs, or execute approved CLI subcommands.

- Combine SonarQube issues with source snippets

> The agent calls `get_overall_issues` once. The pipeline queries project issues, extracts their IDs, fetches source snippets concurrently, and combines the findings and surrounding code in one response. [SonarQube tool manifest](../../use-cases/autonomy-troubleshooting-operations/deploy/mcpbroker-api/config/manifests/mcpserver/sonarqube.v1.virtualmcpserver.yaml)

- Query and download GCP microservice logs

> The agent calls `gcp_log_download` with a time window, namespace, Deployment or Pod labels, and a keyword. The pipeline builds the filter with `jq` and runs the approved `gcloud logging read` command. With artifact serving enabled, the agent receives a signed download link for the JSON logs. [GCP log tool manifest](../../use-cases/autonomy-troubleshooting-operations/deploy/mcpbroker-api/config/manifests/mcpserver/gcp-log-query.v1.virtualmcpserver.yaml) · [GCP use case](../../use-cases/autonomy-troubleshooting-operations)

- Download a GCS object as an artifact

> The agent selects a GCS object permitted by the configuration. The pipeline retrieves it with `gcloud storage cp`, saves the binary contents to the artifact directory, and returns a signed download link. [GCS download tool manifest](../../use-cases/autonomy-troubleshooting-operations/deploy/mcpbroker-api/config/manifests/mcpserver/gcp-storage.v1.virtualmcpserver.yaml)

- Investigate a Flink cluster and restart a job when needed

> The agent starts with deployment details, logs, and warning events. With writes authorized for the namespace, `k8s_flink_deployment_apply` accepts Base64-encoded `FlinkDeployment` YAML. The tool decodes and validates the resource, then supplies it to `kubectl apply -f -` over stdin. When `spec.restartNonce` changes, the Flink Operator restarts the job according to its current `upgradeMode`. [Flink pipeline](../../use-cases/autonomy-troubleshooting-operations/deploy/mcpbroker-api/config/manifests/mcpserver/k8s-flink-diagnosis.v1.virtualmcpserver.yaml) · [Flink use case](../../use-cases/autonomy-troubleshooting-operations) · [Flink restart semantics](https://nightlies.apache.org/flink/flink-kubernetes-operator-docs-main/docs/managing/job-management/#restarting-without-a-spec-change)

### 1.2.3 Bridge a sandbox network boundary with Relayer

- When a sandbox or VM cannot reach an upstream service directly, the Relay Bridge sends JSON-RPC requests to the host Relay Server over a shared directory. The host calls a configured MCP upstream or runs an approved command, then writes back the response and artifact references. Durable offsets let readers resume after a process restart. [Relay deployment](../../deploy/README.md#relay) · [File queue verification](../../use-cases/autonomy-troubleshooting-operations)
