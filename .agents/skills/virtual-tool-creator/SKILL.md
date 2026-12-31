---
name: virtual-tool-creator
description: Author MCPBroker VirtualMCPServer manifests and virtual tool pipelines from workflow requirements or existing Bash, jq, or yq scripts. Use for composing native MCP tools, proxying MCP tools, calling HTTP backends, or configuring approved local and relayed commands.
---

# Virtual Tool Creator

Build a complete `mcpbroker.io/v1` `VirtualMCPServer` manifest or extend the user's existing manifest. Use the [manifest schema](../../../etc/manifests/schema/virtualmcpserver.v1.schema.json) as the field contract. Keep the service identity in `metadata.name`, the tool contract in `inputSchema`, and the implementation in `pipeline`.

## Workflow

1. Determine the requested inputs, output shape, dependencies, and execution environment. Read the manifest's `spec.nativeTools` before referencing a native tool. For an existing MCP endpoint, use its tool catalog to verify names and schemas. Keep operation names and targets fixed in the manifest.
2. For a new workflow, map each operation and its data dependencies before writing the pipeline. For a script translation, identify its API calls, transformations, loop boundaries, and exit conditions. Use [Bash-to-pipeline patterns](references/bash-to-pipeline-mapping.md) for translation.
3. Describe each virtual tool in one sentence. State what it does, which target it applies to, and what it returns when that helps the caller choose. Distinguish tools with similar names, especially across environments and between inspection and write operations. Define a bounded object `inputSchema` before `pipeline`. Use `additionalProperties: false`, typed values, enums for approved targets, and length, pattern, or numeric bounds for dynamic values.
4. Validate the manifest against the repository schema. The repository's `cargo test --workspace --locked` checks the bundled manifests, backend references, and runtime contracts. For a requested runtime check, use `mcpbroker broker -f <path> --config <config.yaml>` and exercise `tools/list` and `tools/call` with appropriate fixtures.

## Pipeline Semantics

| Step | Use |
| --- | --- |
| `call` | Forward to a named API backend using `spec.backendRef`. Use a fixed MCP `tool` with `vars`, an OpenAPI `tool` with `args` (use `{}` for no arguments), or HTTP `method` and `path`. |
| `sql` | Query a named database backend after evaluating `spec.sqlAclRef` from `spec.sqlAcls`. Supply `query` and configure table, column, or function restrictions as needed. Explicit projections are required by default. PostgreSQL supports bound text `parameters`. |
| `mongo` | Run a bounded MongoDB `find` or discover collections. Use `spec.sqlAclRef` and supply `allowedCollections` and a `query` object. |
| `command` | Execute `spec.invoke.command` and its argv through a named command backend. |
| `jq` | Transform data from `spec.from` using `spec.expr` and optional `spec.vars`. |
| `return` | Finish the pipeline, optionally applying a jq expression. |

Use the `forEach` modifier on an action to process an array with bounded concurrency. Set `preserveOrder` when output order matters. Use `before` for per-item setup and `select` to project each result.

Keep step IDs unique within their pipeline. Use `$input.field` for input values, `$stepId.field` for earlier results, and `$item.field` for foreach bindings. Command argv and environment values also support scalar templates such as `'--project={{.input.project}}'`.

## Backends and Credentials

- List each backend by `name` in `spec.backends`. Define named profiles in the `spec.tlss` and `spec.auths` arrays and reference them with `tlsRef` and `authRef`. Direct or CONNECT API backends declare `api.endpoint`. FILE APIs can omit it when the Relay Server registers the backend name. A FILE API with an endpoint can use dynamic routing on an enabled Relay Server. Register native tools in `spec.nativeTools` with `backendRef` and an OpenAPI document supplied by `openapiRef` or the backend under `api.openapiRef` or `api.openapi`. Use a file stem or document name indexed under `broker.manifests_dir`. Without groups, the schema on the backend named `default` is used. Write `expose` entries and `call` tool references in `snake_case`, e.g. `getIssuesList` becomes `get_issues_list`. Use `tunnelRef: local` for a direct connection or a relay backend with `tunnel.type: CONNECT` for relayed HTTP operations. Relay backends declare `tunnel.type: FILE` for file queues.
- A command backend declares `tunnelRef` explicitly. Use `direct-exec` by convention with `tunnelRef: local`. Such a backend runs inside the Broker and requires `permissions` and `broker.allow_local_commands: true`. Use `command-exec` or a purpose-specific name for a relayed command. The Relay Server independently applies its host permissions.
- A relay backend's `authRef` selects credentials for the Broker's connection to the Relay Bridge. With direct HTTP or CONNECT, the target backend's `authRef` selects the upstream credentials that authenticate the actual upstream. With file-queue or other JSON-RPC relay, configure target credentials on the Relay Server. Add an adjacent `IMPORTANT` comment when writing either auth block.
- Relayed calls use standard MCP `tools/call`. Match `broker.protocol.namespace_separator` across the Broker and Relay Server, and on any additional relay hop. It defaults to `"__"`. Use `spec.tool` when the public virtual tool name differs from the upstream MCP tool name. The MCP reply exposes `content` and `structuredContent`. Use `timeout` and `maxResponseBytes` to bound the call.

## Command and Data Boundaries

Keep the executable, flags, subcommands, and argument boundaries under developer control. Pass each argument as one string. Supply values through schema-validated references or templates and use a fixed `--` when supported by the executable. Keep argv free of shell source and substitutions. Preserve legal argument values unmodified. MCPBroker limits each argument to 4,096 UTF-8 bytes and the aggregate argv to 16,384 bytes.

Use `stdinBase64` for validated single-line Base64 content. The decoded maximum is 64 KiB. Keep resource validation and approved writes distinct. For file results, use `output: {mode: file, stream: stdout}`, check the exit status, and return the signed artifact metadata. Use `$stepId.artifact.url` when the caller needs the download link.

For SQL, keep statements and clauses developer-controlled, allowlist identifiers, and bound numeric input. Bind PostgreSQL filter values through `parameters`. Reuse named ACL definitions across steps. SQL supplies `sql.*` facts and MongoDB supplies `mongo.*` facts to CEL. For storage, validate `bucket` and `objectPath` independently and assemble the exact URI inside the pipeline. For logs, build one filter argument from typed values and preserve the intended escaping.

## Shared Examples

The files in `resources/manifests/virtualmcpserver/` are the canonical example manifests. The autonomy-operations catalog points to these files through relative symlinks.
Set `spec.secretRef` to the reusable VMS Secret name. For a standalone Host Broker, place `<secretRef>.env` under `broker.secret_dir`. For Kubernetes, create the matching Secrets entry in the console so reconciliation can project the dotenv file into the Broker Pod.
Show optional settings as short comments beside the applicable configuration in each example.
For static HTTP credentials, show `tokenRef` and `header` alongside `oidc` in the auth profile.
For FILE PSK, show `pskSecretRef` naming the key in the VMS Secret's dotenv file.

Use one tool name when a backend credential covers multiple approved targets. Cloud Logging, BigQuery, and Cloud SQL PostgreSQL require `project_id` and `account`. Cloud Storage uses the bucket and object path to select the target and requires `account` to select credentials. Edit the applicable enums for the deployment. The Relay Server must already have Google Cloud CLI credentials for the selected account. A custom `allowed_flags.gcloud` list must include the flags used by its tools.

For Cloud Logging,
edit the shared `project_id`, `location`, `cluster_name`, `namespace`, and CI repository choices.
The selected `project_id` sets the project that the CLI reads. For BigQuery, edit the shared
`project_id`, `dataset` and `location` choices.
For Cloud SQL PostgreSQL, use the full resource name in the shared `connection` enum. The
connection determines the instance, database and job location. `project_id` selects the project
where the BigQuery job runs. Cloud Storage shares one `bucket` enum for previews and downloads.

Database tools declare `limit` as required with a range of 1–500. The Broker supplies 100
when callers omit it. Row queries combine scalar equality matches and named comparisons
(`eq`, `ne`, `gt`, `gte`, `lt`, `lte`) in `filter` with AND. For example,
`filter: {status: active, version_id: {gte: 20, lt: 50}}`. Ordering uses `order_columns` and
`order_direction`. The defaults are `[version_id]`
and `desc`. Edit the sort-column enum for the target schema, or pass `order_columns: []`
for an unordered read. Grouped queries sort on columns included in the grouping.

For Kubernetes and Flink read operations, edit the `kube_context` and namespace enums. Configure
the Relay with a read-only kubeconfig and command rules that allow the exact approved
`--context=<name>` values. To use the Relay's current context, approve the literal `--context=`
argument in the read-only rule. Flink writes
use a dedicated host rule, kubeconfig and namespace allowlist.

ClickHouse, PostgreSQL, and MongoDB use explicit `_platdev`, `_platsit` and `_platuat` tool
and backend names. The SIT and UAT variants reference the development schemas and pipeline
steps through YAML anchors. Set each endpoint and the corresponding read-only credentials.
For native queries through a Relay, set `tunnelRef` and register `kind: database`
with a matching `tcp://host:port` endpoint on the Relay Server. FILE uses backend names
for routing, and CONNECT uses exact host and port authorities. Keep database credentials in the
Broker. ClickHouse MCP Relay registrations use `kind: api` and match the three API backend names. Match the
PostgreSQL schema enum with its SQL table allowlist and use the MongoDB collection ACL and
database grants to define the allowed data. Use bounded names for tables and collections
discovered at runtime.

Set API endpoints and credentials for SonarQube and Sonatype. Their project, application,
and repository selectors use enums. Use bounded runtime values for source paths, scan IDs
and Maven coordinates. The native file-transfer example demonstrates a specific fixture
OpenAPI contract. Adapting it to a different service involves mapping that service's operations.

When adding an environment, configure routing, identity and resource permissions first.
Then update the enums for stable approved targets. For a changed schema, align the projection
and sort choices with the available columns. Use separate controls for credentials, role,
namespace, SQL and collection scope.

- Native-tool composition and HTTP responses [SonarQube](resources/manifests/virtualmcpserver/sonarqube.v1.virtualmcpserver.yaml), [Sonatype IQ](resources/manifests/virtualmcpserver/sonatype-iq.v1.virtualmcpserver.yaml), [Sonatype Nexus](resources/manifests/virtualmcpserver/sonatype-nexus.v1.virtualmcpserver.yaml)
- HTTPS MCP queries over FILE Relay [ClickHouse](resources/manifests/virtualmcpserver/clickhouse-api-query-file-relay.v1.virtualmcpserver.yaml)
- Native TCP queries over FILE Relay [ClickHouse](resources/manifests/virtualmcpserver/clickhouse-native-query-file-relay.v1.virtualmcpserver.yaml)
- Native TCP queries over CONNECT Relay [PostgreSQL](resources/manifests/virtualmcpserver/postgres-query-connect-relay.v1.virtualmcpserver.yaml), [MongoDB](resources/manifests/virtualmcpserver/mongo-query-connect-relay.v1.virtualmcpserver.yaml)
- Command-backed diagnostics and artifacts [Cloud Logging](resources/manifests/virtualmcpserver/gcp-log-query.v1.virtualmcpserver.yaml), [Cloud Storage](resources/manifests/virtualmcpserver/gcp-storage.v1.virtualmcpserver.yaml), [BigQuery](resources/manifests/virtualmcpserver/gcp-bq-query.v1.virtualmcpserver.yaml), [Cloud SQL PostgreSQL](resources/manifests/virtualmcpserver/gcp-pg-query.v1.virtualmcpserver.yaml)
- Scoped resource diagnostics and manifest input [Kubernetes](resources/manifests/virtualmcpserver/k8s-basic-diagnosis.v1.virtualmcpserver.yaml), [Flink](resources/manifests/virtualmcpserver/k8s-flink-diagnosis.v1.virtualmcpserver.yaml)
- Native binary and multipart transfers [File transfer](resources/manifests/virtualmcpserver/native-file-transfer.v1.virtualmcpserver.yaml)
