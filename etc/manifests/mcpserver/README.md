# MCPBroker configuration examples

These `VirtualMCPServer` manifests adapt the MCPFather examples to the Broker manifest schema. A `call`, `sql`, or `command` node selects a named entry in the `spec.backends.services` array through `spec.backendRef`. Use `tunnelRef: local` for direct connections and local execution, or select a named relay such as `tunnelRef: relay-bridge`. The command examples use a Relay Bridge on `127.0.0.1:8080` and matching command policies on the Relay Server. The default catalog contains HTTPBin. [Autonomy operations catalog](../../../use-cases/autonomy-operations)

| Example | Workflow |
| --- | --- |
| [HTTPBin](httpbin.v1.virtualmcpserver.yaml) | Generate and echo a correlation identifier through HTTPBin APIs. |
| [SonarQube](../../../use-cases/autonomy-operations/deploy/mcpbroker-api/config/manifests/mcpserver/sonarqube.v1.virtualmcpserver.yaml) | Search new-code or overall issues, fetch snippets by issue key, and aggregate the results. |
| [Sonatype IQ](../../../use-cases/autonomy-operations/deploy/mcpbroker-api/config/manifests/mcpserver/sonatype-iq.v1.virtualmcpserver.yaml) | Combine scan policy findings, security issues, and remediation guidance. |
| [Sonatype Nexus](../../../use-cases/autonomy-operations/deploy/mcpbroker-api/config/manifests/mcpserver/sonatype-nexus.v1.virtualmcpserver.yaml) | Find recent Maven artifact versions through the Nexus search API. |
| [ClickHouse MCP](../../../use-cases/autonomy-operations/deploy/mcpbroker-api/config/manifests/mcpserver/clickhouse-api-query-file-relay.v1.virtualmcpserver.yaml) | Inspect table columns, group rows, and retrieve bounded results through the ClickHouse MCP backend. |
| [Cloud Logging](../../../use-cases/autonomy-operations/deploy/mcpbroker-api/config/manifests/mcpserver/gcp-log-query.v1.virtualmcpserver.yaml) | Filter microservice logs by workload and time window. |
| [BigQuery](../../../use-cases/autonomy-operations/deploy/mcpbroker-api/config/manifests/mcpserver/gcp-bq-query.v1.virtualmcpserver.yaml) | Inspect table metadata and run bounded aggregations. |
| [Cloud SQL PostgreSQL](../../../use-cases/autonomy-operations/deploy/mcpbroker-api/config/manifests/mcpserver/gcp-pg-query.v1.virtualmcpserver.yaml) | Query an approved PostgreSQL database through a BigQuery connection. |
| [Cloud Storage](../../../use-cases/autonomy-operations/deploy/mcpbroker-api/config/manifests/mcpserver/gcp-storage.v1.virtualmcpserver.yaml) | Preview text objects and return signed downloads for binary results. |
| [Kubernetes](../../../use-cases/autonomy-operations/deploy/mcpbroker-api/config/manifests/mcpserver/k8s-basic-diagnosis.v1.virtualmcpserver.yaml) | Read workloads, pod logs, warning events, and Gateway API resources. |
| [Flink](../../../use-cases/autonomy-operations/deploy/mcpbroker-api/config/manifests/mcpserver/k8s-flink-diagnosis.v1.virtualmcpserver.yaml) | Inspect FlinkDeployments and workload logs. Apply a validated application-mode manifest or delete a named deployment after [enabling the scoped host policy](#flink-host-relay-policy). |

Run one manifest with `mcpbroker broker -f <vms.yaml> --config etc/mcpbroker.yaml`. The management API can import definitions from `broker.manifests_dir` when it starts. Use `broker.artifacts` to configure signed downloads for file output. [Deployment guide](../../../deploy/README.md#relay)

## Backend fields

API backends configure `api.endpoint` and optional `api.stripMeta`. A raw HTTP call can inherit `api.method` and `api.path`. Database backends put their connection settings under `database`. PostgreSQL accepts `database.schema` as its default application schema.

A relay declares `tunnel.type` and `tunnel.endpoint`. Other services select it with `tunnelRef`. Each service can reference named array entries from `spec.backends.tlss` and `spec.backends.auths` through `tlsRef` and `authRef`. Tunnel type and TLS mode values are case-insensitive. FILE accepts NONE or PSK. CONNECT accepts NONE, TLS or MTLS. Use `caCert` and `clientCert` for CONNECT certificate paths or PEM documents and `clientKey` for the private key variable.

For HTTP credentials, use `oidc.clientSecretRef` or `static.tokenRef` in the named auth profile. Set `static.token` for a literal Bearer or Basic value, or resolve it through `tokenRef`. For an upstream that uses a cookie, set `static.header: Cookie` and store the full cookie header value in the referenced key. The VMS loads these keys from the reusable console Secret named in `spec.secretRef`.

## Native tools from OpenAPI

Register one schema per group under `spec.nativeTools`. The `backendRef` must name an HTTP-capable `kind: api` entry in `spec.backends.services`. Omit a group's `openapiRef` to use that backend's `api.openapiRef` or inline `api.openapi` document. Use a file stem such as `sonarqube`, the document's `x-mcpbroker-name`, or its `info.title`. Place schemas in `broker.manifests_dir` or a subdirectory. A missing or ambiguous reference prevents the Broker from starting.

```yaml
nativeTools:
  - backendRef: sonarqube
    openapiRef: sonarqube
    expose:
      includes: [get_issues_search]
```

Use the converted names in `expose` and pipeline `call` steps. For example, `getIssuesList` becomes `get_issues_list`. A nonempty `includes` list limits what's published, and `excludes` hides selected tools. Hidden tools are still available to `call` steps. Omit `expose` to publish all operations and discover them through `tools/list`. Omit `nativeTools` to use the schema on the backend named `default` and the optional `spec.expose` filter. Use `nativeTools: []` to disable native imports explicitly.

Deployers copy the manifest and schema files. The Broker resolves the references and converts operations when it starts. Managed instances return the resulting operations to the control plane for the native-tool catalog.

## Direct ClickHouse queries

Build with `db-clickhouse` to use the native TCP backend below. Existing ClickHouse MCP and HTTP connections use the API backend.

A `sql` step analyzes the query with polyglot-sql before contacting the database. CEL receives `sql.verb`, `sql.tables`, `sql.projections`, `sql.functions`, all six `allowed_*` and `denied_*` lists, and `require_explicit_columns`. An empty list imposes no restriction and a deny takes precedence. Table policies accept fully qualified names and schema patterns such as `etl_dev.*`. Column policies apply to referenced column names, including predicates and joins.

Explicit projections are required by default. An ACL can also express the rule as `!require_explicit_columns || !("*" in sql.projections)`. A query with unresolved wildcard columns cannot satisfy a configured column policy. A permitted SQL step returns `{rows: [...], rowCount: N}`.

```yaml
spec:
  backends:
    tlss:
      - name: clickhouse-transport
        mode: TLS
        verify: true
    auths:
      - name: clickhouse-reader
        mode: password
        username: mcp_reader
        passwordRef: CLICKHOUSE_ETL_PASSWORD
    services:
      - name: clickhouse-etl
        kind: database
        database:
          dialect: clickhouse
          endpoint: tcps://clickhouse.internal:9440
          database: etl_dev
        tlsRef: clickhouse-transport
        authRef: clickhouse-reader
  sqlAcls:
    - name: readonly
      expr: |
        sql.verb == 'select'
        && (!require_explicit_columns || !('*' in sql.projections))
        && sql.tables.all(t, t in allowed_tables)
        && sql.functions.all(f, f in ['count'])
  virtualTools:
    - name: count_job_runs
      pipeline:
        - id: result
          kind: sql
          spec:
            backendRef: clickhouse-etl
            sqlAclRef: readonly
            allowedTables: ["etl_dev.*"]
            query: SELECT count(*) AS total FROM job_runs
            timeout: 20s
            maxResponseBytes: 1048576
        - id: done
          kind: return
          spec: {from: $result, expr: '.rows'}
```

Supply the password through the named environment variable on the Broker workload. The example connects directly to the ClickHouse native TLS port.

## PostgreSQL and MongoDB

Set the endpoint, database, username, and password environment reference on each `kind: database` backend. Native endpoints identify one TCP host. TLS defaults to certificate and hostname verification. Use an account with read grants scoped to the intended data.

`spec.sqlAcls` holds named CEL expressions. SQL and MongoDB steps both select a policy through `spec.sqlAclRef`. The runtime supplies the relevant query facts, so adding a driver does not add another ACL collection.

- PostgreSQL exposes table discovery, column inspection, and bounded row selection with optional projection, filters, and sorted pagination. The sample uses the `public` schema. To use another schema, adjust the shared input enum and the data step's `allowedTables`. Catalog tools expose metadata visible to the database role in the approved schema. Filter values use bound parameters. [PostgreSQL manifest](../../../.agents/skills/virtual-tool-creator/resources/manifests/virtualmcpserver/postgres-query-connect-relay.v1.virtualmcpserver.yaml)
- MongoDB exposes collection discovery and bounded document reads with scalar matches, comparisons, projection, and sorted pagination. The sample uses the database role's scope with `allowedCollections: ['*']`. Replace the anchored list with exact names to narrow both tools. CEL sees `mongo.verb`, `mongo.database`, `mongo.collection`, `mongo.filter_fields`, `mongo.projection_fields`, `mongo.sort_fields`, `mongo.limit`, and `mongo.offset`. For a single sort column, CEL also receives `mongo.sort_field`. [MongoDB manifest](../../../.agents/skills/virtual-tool-creator/resources/manifests/virtualmcpserver/mongo-query-connect-relay.v1.virtualmcpserver.yaml)

Both SQL and MongoDB steps return `{rows: [...], rowCount: N}`. See [scenarios 34 and 40](../../../use-cases/autonomy-operations/README.md#native-database-e2e) for live database coverage.

## Flink host Relay policy

The [Flink manifest](../../../use-cases/autonomy-operations/deploy/mcpbroker-api/config/manifests/mcpserver/k8s-flink-diagnosis.v1.virtualmcpserver.yaml) contains the diagnostics and lifecycle tools. Diagnostics use the host's existing `command-exec` backend. Lifecycle tools use a separate `flink-lifecycle` backend through the same Relay Bridge.

The optional `flink-lifecycle` entry in `relayer.backends.services` in [mcpbroker.yaml](../../mcpbroker.yaml) contains the host policy. Enable that entry and set its approved kubeconfig on the host. Apply and delete require both `enabled: true` on the chosen tool and `allow_write: true` on the host rule. Both switches default to false.

## Native database drivers

| Dialect | Cargo feature | Address | Authentication |
| --- | --- | --- | --- |
| `postgres` | `db-postgres` (default) | `postgresql://host:5432` or `host` and `port`. Verified TLS by default. | Password or mTLS. PostgreSQL negotiates password authentication with the server. |
| `mongodb` | `db-mongodb` (default) | `mongodb://host:27017` or `host` and `port`. Verified TLS by default. | Password, SCRAM-SHA-256, or MongoDB X.509. |
| `clickhouse` | `db-clickhouse` | Native `tcp://host:9000` or `tcps://host:9440`. | Password. TLS uses the driver's built-in trust store. |
| `bigquery` | `db-bigquery` | BigQuery API over HTTPS. Set `database` to the billing project. | Application Default Credentials or a service-account JSON key via `secretRef`. |

```sh
cargo build --locked --features db-clickhouse,db-bigquery
```

A manifest that names a disabled driver fails startup validation with the corresponding Cargo feature name. Disabling `db-postgres` also disables PostgreSQL control-plane storage. Use `passwordRef` or `secretRef` to reference credentials in the workload environment. PostgreSQL and MongoDB mTLS use the backend TLS client certificate and key.

Database backends accept `maxConnections`, `connectTimeout`, and `idleTimeout` under `database`. BigQuery applies these to concurrent calls and SDK client reuse. SQL steps use polyglot-sql and CEL before connecting. MongoDB keeps its `mongo.*` policy context and database operation validation. Both return `{rows: [...], rowCount: N}`. Connection, timeout, authentication, and query errors include a machine-readable code without the driver's raw error or credentials.
