# 1. MCPBroker vs. AgentGateway

[简体中文](VS-AgentGateway_ZH.md)

**Turn multiple business APIs into one MCP tool.** Bind response fields to downstream calls, fan out over lists, and aggregate the results in a single response. [MCPBroker architecture](../architecture/MCPBroker-Whitepaper.md)

## 1.1 Capability comparison

| Scenario or capability | AgentGateway 1.8.x | MCPBroker |
| --- | :---: | :---: |
| Expose business APIs as MCP tools | ✅ OpenAPI targets | ✅ Native Tools generated from OpenAPI |
| Expose approved CLI subcommands as MCP tools | ❌ | ✅ Virtual Tools with `kind: command` |
| **Orchestrate REST APIs and aggregate results at field level** | ❌ | ✅ Virtual Tools with `kind: http` and other steps |
| Return files retrieved by tools as signed downloads | ❌ | ✅ Save command output as a file and sign the download |
| **Relay MCP across a network boundary over a shared directory** | ❌ | ✅ Backend kind: relay, CONNECT tunnel and File-based transport |
| Trace and observe tool calls | ✅ OTEL | ✅ OTEL |

✅ Built in · ❌ No corresponding built-in feature in the published documentation · — Not applicable · Blank Unconfirmed

AgentGateway supports CEL rewrites of MCP requests and responses, external ExtMCP processors, and stdio subprocesses that implement MCP. The table covers declarative tool workflows, artifact publishing, and transports. [Guardrail processors](https://agentgateway.dev/docs/standalone/latest/documentation/mcp/guardrails/processors/) · [Backend configuration](https://agentgateway.dev/docs/standalone/latest/documentation/configuration/backends/) · [OpenAPI integration](https://agentgateway.dev/docs/standalone/latest/integrations/mcp/servers/openapi/) · [Observability](https://agentgateway.dev/docs/standalone/latest/documentation/observability/)

## 1.2 Integration scenarios

### 1.2.1 Federate existing MCP servers

Both products can put deployed MCP services behind a single endpoint. AgentGateway uses **Virtual MCP**, and MCPBroker uses named backends. With each upstream's transport and authentication configured, agents can discover and call the tools from one endpoint. [AgentGateway Virtual MCP](https://agentgateway.dev/docs/standalone/latest/integrations/mcp/servers/virtual/) · [MCPBroker backend dispatch](../../src/relay/src/dispatch.rs)

#### 1.2.1.1 DevSecOps and software delivery

Connect SonarQube MCP and the Sonatype IQ Server MCP endpoint so agents can review code quality and security findings alongside dependency risks and Lifecycle policies during code review. [SonarQube MCP](https://docs.sonarsource.com/sonarqube-mcp-server) · [Sonatype IQ Server MCP](https://help.sonatype.com/en/connect-an-ai-coding-assistant.html)

#### 1.2.1.2 Payments and digital assets

Connect Stripe MCP to look up payment records and Binance MCP to query authorized account information or market data. [Stripe MCP](https://docs.stripe.com/mcp) · [Binance MCP](https://www.binance.com/en-ZA/support/faq/detail/7a6e676e36fb455d96478932cb12d9f3)

### 1.2.2 Compose business APIs and ordinary CLIs with Virtual Tools

MCPBroker defines tool inputs, step dependencies, and outputs in a single manifest. A workflow can reuse Native Tools imported from OpenAPI, call HTTP APIs, or execute approved CLI subcommands.

#### 1.2.2.1 Combine SonarQube issues with source snippets

The agent calls `get_overall_issues` once. The pipeline queries project issues, extracts their IDs, fetches source snippets concurrently, and combines the findings and surrounding code in one response. [SonarQube tool manifest](../../use-cases/sonarqube-mcp/deploy/sonarqube-mcp/manifest.yaml)

#### 1.2.2.2 Query and download GCP microservice logs

The agent calls `gcp_log_download` with a time window, namespace, Deployment or Pod labels, and a keyword. The pipeline builds the filter with `jq` and runs the approved `gcloud logging read` command. With artifact serving enabled, the agent receives a signed download link for the JSON logs. [GCP log tool manifest](../../etc/manifests/mcpserver/gcp-log-query-mcp-example.yaml) · [GCP use case](../../use-cases/gcp-logging-mcp)

#### 1.2.2.3 Download a GCS object as an artifact

The agent selects a GCS object permitted by the configuration. The pipeline retrieves it with `gcloud storage cp`, saves the binary contents to the artifact directory, and returns a signed download link. [GCS download tool manifest](../../use-cases/gcp-logging-mcp/deploy/gcp-logging-mcp/manifest.yaml)

#### 1.2.2.4 Investigate a Flink cluster and restart a job when needed

The agent starts with deployment details, logs, and warning events. With writes authorized for the namespace, `k8s_flink_deployment_apply` accepts Base64-encoded `FlinkDeployment` YAML. The tool decodes and validates the resource, then supplies it to `kubectl apply -f -` over stdin. When `spec.restartNonce` changes, the Flink Operator restarts the job according to its current `upgradeMode`. [Flink pipeline](../../etc/manifests/mcpserver/k8s-flink-diagnosis-mcp-example.yaml) · [Flink use case](../../use-cases/k8s-flink-diagnosis-mcp) · [Flink restart semantics](https://nightlies.apache.org/flink/flink-kubernetes-operator-docs-main/docs/managing/job-management/#restarting-without-a-spec-change)

### 1.2.3 Bridge a sandbox network boundary with Relayer

When a sandbox or VM cannot reach an upstream service directly, the Relay Bridge sends JSON-RPC requests to the host Relay Server over a shared directory. The host calls a configured MCP upstream or runs an approved command, then writes back the response and artifact references. Durable offsets let readers resume after a process restart. [Relay deployment](../../deploy/README.md#relay) · [File queue verification](../../use-cases/gcp-logging-mcp)
