# MCPBroker configuration examples

These `VirtualMCPServer` manifests adapt the current MCPFather examples to the Broker manifest schema. Use each service's endpoint and credentials in your environment. The command-backed examples use a Relay Bridge on `127.0.0.1:8080` with a matching command backend on the host. Use `spec.backend` on each command step to select a name from the manifest's `spec.backends`. The backend endpoint receives MCP JSON-RPC requests. The selected Relay service supplies the transport. The default manifest directory imports these resources into the local catalog. Select a manifest and configure its upstreams before running its broker instance.

| Example | Workflow |
| --- | --- |
| [HTTPBin](httpbin-mcp-example.yaml) | Generate and echo a correlation identifier through HTTPBin APIs. |
| [SonarQube](sonarqube-mcp-example.yaml) | Search new-code or overall issues, fetch snippets by issue key, and aggregate the results. |
| [Sonatype IQ](sonatype-iq-mcp-example.yaml) | Combine scan policy findings, security issues, and remediation guidance. |
| [Sonatype Nexus](sonatype-nexus-mcp-example.yaml) | Find recent Maven artifact versions through the Nexus search API. |
| [ClickHouse MCP](clickhouse-mcp-example.yaml) | Pass a bounded ETL query to an existing ClickHouse MCP tool. |
| [Cloud Logging](gcp-log-query-mcp-example.yaml) | Filter microservice logs by workload and time window. |
| [BigQuery](gcp-bq-query-mcp-example.yaml) | Inspect table metadata and run bounded aggregations. |
| [Cloud SQL PostgreSQL](gcp-pg-query-mcp-example.yaml) | Query an approved PostgreSQL database through a BigQuery connection. |
| [Cloud Storage](gcp-storage-mcp-example.yaml) | Preview text objects and return signed downloads for binary results. |
| [Kubernetes](k8s-basic-diagnosis-mcp-example.yaml) | Read workloads, pod logs, warning events, and Gateway API resources. |
| [Flink](k8s-flink-diagnosis-mcp-example.yaml) | Inspect FlinkDeployments and workload logs. Apply a validated application-mode manifest or delete a named deployment after [enabling the scoped host policy](#flink-host-relay-policy). |

To run a manifest directly, set `broker.virtual_mcp_server.name` to its metadata name and `broker.virtual_mcp_server.manifest` to the YAML file in the [shared configuration](../../mcpbroker.yaml). Use `broker.artifacts` to configure signed downloads for file output. [Deployment guide](../../../deploy/README.md#relay)

## Flink host Relay policy

The [Flink manifest](k8s-flink-diagnosis-mcp-example.yaml) contains the diagnostics and lifecycle tools. Diagnostics use the host's existing `command-exec` backend. Lifecycle tools use a separate `flink-lifecycle` backend through the same Relay Bridge.

The optional `relayer.backends.flink-lifecycle` entry in [mcpbroker.yaml](../../mcpbroker.yaml) contains the host policy. Enable that entry and set its approved kubeconfig on the host. Apply and delete require both `enabled: true` on the chosen tool and `allow_write: true` on the host rule. Both switches default to false.
