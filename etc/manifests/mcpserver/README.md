# MCPBroker configuration examples

These `VirtualMCPServer` manifests adapt the MCPFather examples to the Broker manifest schema. A pipeline selects an upstream or command through `spec.backend`. Use `transport: local` for direct connections and local execution, or select a named relay such as `transport: relay-bridge`. The command examples use a Relay Bridge on `127.0.0.1:8080` and matching command policies on the Relay Server. The default catalog contains HTTPBin. [Autonomy operations catalog](../../../use-cases/autonomy-operations)

| Example | Workflow |
| --- | --- |
| [HTTPBin](httpbin.v1.virtualmcpserver.yaml) | Generate and echo a correlation identifier through HTTPBin APIs. |
| [SonarQube](../../../use-cases/autonomy-operations/deploy/mcpbroker-api/config/manifests/mcpserver/sonarqube.v1.virtualmcpserver.yaml) | Search new-code or overall issues, fetch snippets by issue key, and aggregate the results. |
| [Sonatype IQ](../../../use-cases/autonomy-operations/deploy/mcpbroker-api/config/manifests/mcpserver/sonatype-iq.v1.virtualmcpserver.yaml) | Combine scan policy findings, security issues, and remediation guidance. |
| [Sonatype Nexus](../../../use-cases/autonomy-operations/deploy/mcpbroker-api/config/manifests/mcpserver/sonatype-nexus.v1.virtualmcpserver.yaml) | Find recent Maven artifact versions through the Nexus search API. |
| [ClickHouse MCP](../../../use-cases/autonomy-operations/deploy/mcpbroker-api/config/manifests/mcpserver/clickhouse-proxy.v1.virtualmcpserver.yaml) | Inspect table columns, group rows, and retrieve bounded results through the ClickHouse MCP backend. |
| [Cloud Logging](../../../use-cases/autonomy-operations/deploy/mcpbroker-api/config/manifests/mcpserver/gcp-log-query.v1.virtualmcpserver.yaml) | Filter microservice logs by workload and time window. |
| [BigQuery](../../../use-cases/autonomy-operations/deploy/mcpbroker-api/config/manifests/mcpserver/gcp-bq-query.v1.virtualmcpserver.yaml) | Inspect table metadata and run bounded aggregations. |
| [Cloud SQL PostgreSQL](../../../use-cases/autonomy-operations/deploy/mcpbroker-api/config/manifests/mcpserver/gcp-pg-query.v1.virtualmcpserver.yaml) | Query an approved PostgreSQL database through a BigQuery connection. |
| [Cloud Storage](../../../use-cases/autonomy-operations/deploy/mcpbroker-api/config/manifests/mcpserver/gcp-storage.v1.virtualmcpserver.yaml) | Preview text objects and return signed downloads for binary results. |
| [Kubernetes](../../../use-cases/autonomy-operations/deploy/mcpbroker-api/config/manifests/mcpserver/k8s-basic-diagnosis.v1.virtualmcpserver.yaml) | Read workloads, pod logs, warning events, and Gateway API resources. |
| [Flink](../../../use-cases/autonomy-operations/deploy/mcpbroker-api/config/manifests/mcpserver/k8s-flink-diagnosis.v1.virtualmcpserver.yaml) | Inspect FlinkDeployments and workload logs. Apply a validated application-mode manifest or delete a named deployment after [enabling the scoped host policy](#flink-host-relay-policy). |

Run a manifest with `mcpbroker -c etc/mcpbroker.yaml broker --manifest <path>`. To import a catalog and select one server, set `broker.manifests_dir` and run `mcpbroker broker --name <metadata.name>`. Use `broker.artifacts` to configure signed downloads for file output. [Deployment guide](../../../deploy/README.md#relay)

## Native tools from OpenAPI

Register one schema per group under `spec.nativeTools`. The `backend` must name an HTTP-capable `kind: upstream` entry in `spec.backends`. Omit a group's `openapi_path` to use that backend's `openapi_path` or inline `openapi` document. Local paths are relative to the manifest. Management API and GitOps paths are relative to the API's `broker.manifests_dir`.

```yaml
nativeTools:
  - backend: sonarqube
    openapi_path: ./openapi/sonarqube.yaml
    expose:
      includes: [get_issues_search]
```

Use the converted names in `expose` and pipeline `call` steps. For example, `getIssuesList` becomes `get_issues_list`. A nonempty `includes` list limits what's published, and `excludes` hides selected tools. Hidden tools are still available to `call` steps. Omit `expose` to publish all operations and discover them through `tools/list`. Omit `nativeTools` to use the schema associated with `backends.default` and the optional `spec.expose` filter. Use `nativeTools: []` to disable native imports explicitly.

The catalog stores the resolved tools with the full manifest. An unchanged manifest reuses its saved tools even when the schema file is unavailable. When updating a referenced schema, update its path or revision annotation in the manifest so the catalog rebuilds the tool definitions.

## Flink host Relay policy

The [Flink manifest](../../../use-cases/autonomy-operations/deploy/mcpbroker-api/config/manifests/mcpserver/k8s-flink-diagnosis.v1.virtualmcpserver.yaml) contains the diagnostics and lifecycle tools. Diagnostics use the host's existing `command-exec` backend. Lifecycle tools use a separate `flink-lifecycle` backend through the same Relay Bridge.

The optional `relayer.backends.flink-lifecycle` entry in [mcpbroker.yaml](../../mcpbroker.yaml) contains the host policy. Enable that entry and set its approved kubeconfig on the host. Apply and delete require both `enabled: true` on the chosen tool and `allow_write: true` on the host rule. Both switches default to false.
