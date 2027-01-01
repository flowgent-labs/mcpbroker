# Deployment

Run one API controller for a workload namespace or Host state directory. Run each broker with its own manifest and the appropriate `server.broker.bind`. Agent traffic goes to that broker's MCP endpoint.

Deploy with [Docker Compose](docker/README.md) or the [Helm chart](helm/mcpbroker/README.md). Import the [Grafana dashboard](apm/grafana/mcpbroker-overview.json) when Prometheus is configured.

## Build and verify

Run `make help` from the repository root. The pinned Rust toolchain includes Clippy and rustfmt.

| Target | Result |
| --- | --- |
| `make build` | Build the locked Rust workspace and the Web console. |
| `make build-image` | Build `mcpbroker:local` with the console bundled. Use `make image-source` to inspect the base images and `IN_CN_GFW=true` to select the Aliyun tags. Missing bases are loaded through `~/mirror-pull.sh`. |
| `make docker-up`, `make docker-down`, `make docker-logs` | Manage the local Compose stack in Colima. Set `DOCKER_COMPOSE_FLAGS='--profile envoy'` to enable the optional gateway. |
| `make fmt`, `make lint`, `make test` | Run formatting, lint, and product checks. `make test` includes Rust with all database features, Web compilation, Python fixture tests, and Helm rendering. |
| `make package-chart VERSION=0.5.0` | Package and verify the Helm chart under `dist/`. |
| `make release VERSION=0.5.0` | Build and verify local image and chart artifacts. Publishing uses the GitHub release workflow. |

Cargo generates the FILE Relay Rust bindings during `make build`, `make build-rust`, and container builds. The compiler comes from the locked Cargo dependencies, and Cargo regenerates the bindings when the schema changes. [Protobuf schema](../src/relay/proto/transport.proto)

Use `MCPBROKER_CARGO_FEATURES=db-clickhouse,db-bigquery` with the Rust or image build to opt into both drivers.
The [E2E runner](../use-cases/autonomy-operations/README.md#run-verification) is available through
`make e2e-k8s` and `make e2e-docker`. After preparing the Colima Gateway and fixture images, run a
focused scenario with `make e2e-k8s E2E_K8S_SCENARIOS=34`. A full Kubernetes run also uses the local
runtime image. `make e2e-images` builds the runtime and Docker fixture images. Use
`E2E_DOCKER_ARGS=--skip-image-build` to reuse images in a Docker E2E run.

### Build with a local AuthGuard repository

For a disconnected build, point the workspace's `authguard-sdk-rust` dependency in `Cargo.toml` at the local SDK.

```toml
authguard-sdk-rust = { path = "../authguard/src/sdk/rust" }
```

Cargo compiles the SDK from source as part of MCPBroker. Use a populated Cargo home or vendor directory for the remaining Rust crates. When the shared Cargo home is read-only, select a writable one. `make build` also needs access to the locked npm packages.

```sh
export CARGO_HOME="$HOME/.cargo"
cargo update --offline -p authguard-sdk-rust
CARGO_NET_OFFLINE=true make build-rust
```

Use the `[patch]` examples in `Cargo.toml` for crates obtained from an approved checkout, Git fork, or alternate registry. For a version available from the existing source, use `cargo update -p CRATE --precise VERSION`, or an exact `=VERSION` requirement for a workspace dependency. The selected version must meet the requirements of its dependents. Review and retain the resulting `Cargo.lock` before using `make build-rust` or `make build`.

## Framework configuration

The [shared configuration](../etc/mcpbroker.yaml) keeps HTTP settings in `server.api` and `server.broker`, with shared TLS in `server.tls`. Each role has independent message limits, timeout, trusted proxies, worker count, concurrency limit and shutdown timeout. Use `MCPBROKER__SERVER__API__BIND` or `MCPBROKER__SERVER__BROKER__BIND` to override a listener.

The catalog directory is `broker.manifests_dir`. Set startup import with `broker.import_manifests_on_start` and local execution with `broker.allow_local_commands`. When `broker.allowed_upstream_hosts` is configured, managed manifests may use only those hosts and approved credential references. An empty list denies all upstream hosts. The Helm and managed Compose configurations disable startup import and local commands. Set `broker.deploy.mode` to `host`, `docker` or `kubernetes` for the installation.

Response write budgets and idle timeouts belong to the corresponding HTTP role, such as `server.broker.write_timeout: 60s` and `server.broker.idle_timeout: 120s`. Run one instance per manifest with `mcpbroker broker -f <vms.yaml> --config <mcpbroker.yaml>`. The manifest's `metadata.name` identifies the instance. The Broker resolves OpenAPI names in `broker.manifests_dir` when the instance starts.

Configure the public certificate in `server.tls.certificate_base64` and reference the base64-encoded private key in `server.tls.secret_ref` for native HTTPS. Managed broker workloads use HTTP to their runtime or terminating gateway. Each Kubernetes VMS Deployment runs a single Broker instance.

Each runtime `secret_ref` names an environment variable. Supply credentials through the process environment or `--env-file`. Helm selects the role bundle source through `secrets.provider`, mounts the bundle at `/var/secret/mcpbroker/env`, and passes that file at startup.

Create a named VMS Secret in the console and select it with `spec.secretRef`. Configure `broker.master_key` on the management API as a Base64-encoded 32-byte key, for example through the role bundle as `BROKER__MASTER_KEY`. The API encrypts each stored value with AES-GCM. During deployment reconciliation it materializes a single dotenv file. Set `broker.secret_dir` to the mount directory. The Broker reads `<secretRef>.env` from that directory, which defaults to `/run/secrets/mcpbroker/broker`.

For a standalone Host Broker, place `<secretRef>.env` directly in `broker.secret_dir` before running `mcpbroker broker -f`. For example, `secretRef: workload-credentials` selects `/run/secrets/mcpbroker/broker/workload-credentials.env` with the default configuration. API-managed Host workloads materialize the console Secret at that path. Kubernetes reconciliation reads the stored VMS Secret and projects its dotenv file from a Kubernetes Secret with a single key and a read-only `subPath` mount. Docker bind-mounts a read-only copy from the API working directory, which must be visible to the Docker daemon. The Broker processes the dotenv values as credentials and configuration overrides. Use uppercase segments such as `BROKER__ALLOWED_ORIGINS__0` for an array entry.

`storage.provider` selects `SQLite` or `Postgres`, and `cache.provider` selects `Memory` or `Redis`. Initialize an empty database with the current migration baseline. SQLite defaults to `/opt/mcpbroker/.sqlite/mcpbroker.db`, and `storage.sqlite.url` selects a different path. PostgreSQL uses `storage.postgres.username` and `storage.postgres.secret_ref`. Redis mode uses a Redis Cluster and caches public OIDC discovery metadata and JWKS. `cache.memory.ttl` sets the broker's OIDC metadata lifetime with either backend. The other Memory settings control local cache capacity and eviction. Supply the selected cache's credentials in each managed workload's environment.

The `MCPBROKER__` prefix and double underscores address nested configuration keys, for example `MCPBROKER__STORAGE__POSTGRES__MAX_CONNECTIONS=20`.

`mgmt` configures the management listener, route prefixes, health and metrics. To export traces, set `mgmt.otel.enabled`, `endpoint`, `protocol` and `sample_rate`. Trace export uses OTLP/gRPC.

Managed workloads inherit `mgmt.otel`. Kubernetes pods can also use the management listener on their isolated network. Host and Docker children export traces without opening a separate management listener.

## Host and Docker

Host mode launches the current executable with `broker -f`, writes the workload files under `data/workloads`, and picks an available loopback port from `broker.deploy.host.port_range`. Allocation fails when the range is exhausted. Restarting the API recreates its Host children and updates the endpoints in storage.

The Dockerfile builds the console from its lockfile in the Web stage and copies the generated assets into the broker runtime. Build from the repository root.

```sh
docker build -f deploy/docker/Dockerfile -t mcpbroker:local .
```

The runtime image runs as UID/GID 65532 and serves the bundled SPA and federation entry from `web/dist`. Override `RUST_IMAGE`, `NODE_IMAGE` and `RUNTIME_IMAGE` with approved mirrors as needed. The `fixtures` target includes Python and OpenSSL for the use-case containers. Bind-mounted data and relay directories need write access for UID/GID 65532.

Set `broker.deploy.mode: docker` and select the runtime image with `broker.deploy.docker.image`. Docker publishes an ephemeral port on `broker.deploy.docker.publish_ip`. For an internal endpoint, set an empty publish IP and a dedicated `broker.deploy.docker.network` that the API can reach. In that configuration the endpoint uses the container name and `container_port`. A non-default socket can be specified with `DOCKER_HOST`.

## Kubernetes ingress

Install the [Helm chart](helm/mcpbroker/README.md) for the API, controller, and CRD. The Kubernetes deployer creates a Secret, Deployment, and ClusterIP Service per VirtualMCPServer. The pod runs `mcpbroker broker` with its manifest and does not mount a service-account token.

Kubernetes-managed names start with `broker.deploy.kubernetes.workload_prefix`, which defaults to `mcpbroker`. Set the prefix before registering the servers in a dedicated installation and keep the same setting when deleting their workloads. The E2E installation uses `e2e-mcpbroker`.

Set `broker.deploy.domain` for a shared public origin. Host and Docker use the API listener to dispatch `https://<domain>/<vms-name>` to each Broker. On Kubernetes, `broker.deploy.kubernetes.ingress: envoy` creates HTTPRoutes and `nginx` creates Ingress resources. Both use the same URL layout. Mode `none` publishes only the internal Service. Configure the shared TLS certificate on the API listener or the selected ingress controller. [Gateway API HTTPRoute](https://gateway-api.sigs.k8s.io/guides/http-routing/)

The Controller reads its install namespace, watch list, reconciliation limits, leader election and health settings in the top-level `controller` section. An empty watch list covers all namespaces. Set `broker.deploy.kubernetes.kube_auth` to a kubeconfig file or a projected service-account directory for an external installation. Omit it to use in-cluster credentials. Give the install namespace permissions for the Lease and workload objects. Each watched namespace needs permission for VirtualMCPServer resources and their status and finalizers.

## Relay

Mount the FILE mailbox at the path declared in the relay backend's `tunnel.endpoint`. Pass an absolute `--mailbox-path` to the server when the same shared directory has a different host path. Select a named relay with `--backend` if the manifest defines several tunnels.

```sh
mcpbroker relay --bridge -f relay.v1.virtualmcpserver.yaml --config etc/mcpbroker.yaml
mcpbroker relay --server -f relay.v1.virtualmcpserver.yaml --config etc/mcpbroker.yaml
```

Both roles accept the same YAML with a `relayer` section. Place named upstreams, relay peers and command policies in `relayer.backends`. A backend accepts the fields defined for its kind. Each command backend requires an explicit execution policy to grant host commands.

A call, SQL, or command step selects a backend through `spec.backendRef`. `tunnelRef` selects `local` or a named `kind: relay` backend. Omitting an API tunnel also selects a direct connection. Direct APIs require `api.endpoint`, and CONNECT APIs require an HTTPS `api.endpoint`. FILE APIs resolve the backend name in `relayer.backends`. A FILE API may supply `api.endpoint` in the VMS. When the name is registered, the submitted URL must match the registered URL. Target TLS and credentials remain on the Relay Server for static FILE API routes. Commands require an explicit tunnel. Local commands run in the Broker with their manifest `permissions`. For relayed commands, the Broker checks any manifest permissions and the Relay Server enforces its own execution policy.

The Relay Bridge forwards standard MCP `tools/call` records. The shared `broker.protocol.namespace_separator` defaults to `"__"`, producing names such as `<backend>__<tool name>`. Configure `"_"` on both peers for single-underscore routing and use backend namespaces without underscores. Check the same setting on each relay hop. The relay backend declares `tunnel.type` and `tunnel.endpoint`. Services refer to named entries in `spec.tlss` and `spec.auths` through `tlsRef` and `authRef`. The Relay Server selects credentials and TLS for fixed FILE API targets from its registered service. A remote command's manifest `fileMaxBytes` limits requested and returned artifacts. The Relay Server caps its own output capture.

Each FILE tunnel selects its Bridge through its own endpoint. A `file://` URI selects the Bridge socket `bridge.sock` in the mailbox directory shared by the Broker and Bridge on the same OS. The mailbox defaults to `file:///var/run/mcpbroker/relay/file_q`. Use the Bridge's HTTP(S) URL when the Broker reaches it over the network. Configure the shared mailbox on the relay manifest used to start both Relay roles.

```yaml
spec:
  tlss:
    - name: relay-credentials
      mode: PSK
      pskSecretRef: RELAY_PSK
  backends:
    - name: relay-bridge
      kind: relay
      tunnel:
        type: FILE
        endpoint: file:///workspace/mailbox
      tlsRef: relay-credentials
```

PostgreSQL, MongoDB, and native ClickHouse backends support `tunnelRef: relay-bridge` with `tunnel.type: FILE`. The Broker runs the database driver and validates the pipeline ACL. Native databases configure `database.endpoint` or `database.host` with an optional `port` even with FILE or CONNECT. The Broker uses that address for tunnel routing and database TLS verification. On the host Relay Server, register a backend with the same name and exact host and port.

```yaml
relayer:
  allow_dynamic_backend_routing: false
  backends:
    - name: postgres_platdev
      kind: database
      endpoint: tcp://postgres.platdev.internal:5432
```

The Broker negotiates database TLS with the configured database hostname and credentials. The host Relay opens the approved TCP socket. The shared `tcp-streams/` directory carries the native driver bytes. Each direction has one bounded slot per connection and supplies backpressure until the receiver consumes it. The authenticated TCP payload contains a sequence number, a data or EOF marker, and up to 128 KiB of data. Closing a stream releases its slots. A restarted Bridge opens fresh streams. The host and VM Relay processes need access to the shared mailbox directory and its files.

Set `relayer.allow_dynamic_backend_routing` to `true` on a trusted Relay Server to accept unregistered destinations carried by the tunnel. FILE MCP uses `api.endpoint`, FILE TCP uses the native database address, and CONNECT uses its destination authority. Registered FILE services stay pinned to their configured endpoints. Dynamic MCP calls use the Relay Server's default trust store. Local command execution requires a registered service.

For ClickHouse MCP over HTTP, configure a `kind: call` step with a `kind: api` backend. [ClickHouse MCP E2E](../use-cases/autonomy-operations/verifiers/virtualmcpserver/s37_clickhouse_api_query_file_relay.py)

For CONNECT, set `tunnel.type: CONNECT` on the selected relay backend. Both roles listen on `relayer.bridge.listen` from their local configuration. A forwarding Bridge reaches its next peer at `tunnel.endpoint`. The server listener also accepts MCP HTTP requests. With dynamic routing disabled, the final server allows CONNECT to HTTPS origins and exact TCP authorities configured under `relayer.backends`. For a native database, register a `kind: database` backend with a `tcp://host:port` endpoint and select the CONNECT relay with the VMS database backend's `tunnelRef`. The Broker applies the database's own TLS settings to the stream. To route MCP calls across several Relay pairs, configure each next proxy as a `kind: relay` backend and use a name such as `west__sonar__list_issues`. Each hop consumes one namespace. [CONNECT scenario](../use-cases/autonomy-operations/verifiers/relay/s02_connect_command.py)

A CONNECT tunnel uses an `https://` proxy endpoint with mode `TLS` or `MTLS`. The Broker verifies the proxy with `tls.caCert` and `tls.verify: true`. For `MTLS`, it loads the certificate file at `tls.clientCert` and resolves the PEM private key through `tls.clientKey`. Configure server credentials in `server.tls` for the Relay listener. In MTLS mode it verifies client certificates using `tls.caCert`. Mode `NONE` uses an `http://` proxy endpoint in development. The target backend's endpoint, `tls`, and credentials control the HTTPS or database protocol inside the tunnel.

After the HTTP CONNECT handshake, MCPBroker peers stream the same length-delimited Protobuf TCP frames used by FILE. FILE stores its RPC and TCP frames on the shared volume. Mode `PSK` protects FILE records with AES-GCM. For a FILE relay, set `pskSecretRef: RELAY_PSK` and add `RELAY_PSK` to the named console Secret selected by `spec.secretRef`. The Broker and Bridge confirm they have the same key without sending the key itself. Configure the matching value on the Relay Bridge and Server through the TLS profile selected by the relay service's `tlsRef`. A Kubernetes Relay can read the `key` entry at `/var/run/secrets/mcpbroker/<secret-name>/key`. With mode `NONE`, both peers read and write plaintext Protobuf. Start with an empty mailbox when changing the format or key. [Protobuf schema](../src/relay/proto/transport.proto)

To inspect a live request or response queue, run the relay console with the same key configuration. It prints one JSON record per line. Add `--no-follow` to read the requested tail and exit.

```sh
mcpbroker console relay -f relay.v1.virtualmcpserver.yaml --tail 99 /path/to/.cache/app.log
mcpbroker console relay -f relay.v1.virtualmcpserver.yaml --config etc/mcpbroker.yaml --tail 99 /path/to/.cache/app.out
```

Artifacts are published under the selected mailbox’s `artifacts/` directory. When updating an older file queue deployment, configure the matching VM and host mailbox paths on both peers.

Use `permissions` on the named `kind: command` entry in `relayer.backends` for opt-in settings-style rules, or keep existing `rules` and `allowlist` entries. In settings-style mode, deny rules take priority over approval rules and allow rules. A rule requiring approval is refused by the unattended relay. The executable's flag policy uses built-in defaults or the host's `allowed_flags` override. Direct operands of supported file readers are checked against Read rules. Use OS permissions to constrain any file access made from within a command. The default file configuration exposes the commands explicitly listed in the `command-exec` service's permissions.

A command uses literal argv in settings-style mode. On macOS and Linux, `shell: bash` launches a permitted native executable or executable script directly. The Windows server can start from Command Prompt, PowerShell, or Git Bash. The request selects the execution mode independently.

| Windows request mode | Execution |
| --- | --- |
| `cmd` / `windos` | Launch a permitted native executable. |
| `powershell` | Launch a permitted native executable or invoke an approved cmdlet with a fixed PowerShell program that reads the arguments as JSON. |
| `bash` | Launch a native executable or an approved Bash launcher. Resolve Git for Windows from PATH or its user and machine registry entries. Select the MSYS Bash binary alongside its `cygpath.exe` and `msys-2.0.dll`. When a batch wrapper has a sibling Bash launcher, use that launcher. |

`permissions.prefix_envs` allows selected request environment names. `MCP_RELAY_COMMAND_ENV_<NAME>` pins values on the host, and request `KUBECONFIG` must match the host pin or its existing value. For binary downloads use `output: {"mode":"file","stream":"stdout"}`. Stderr is returned separately, and a failed or oversized stdout-only invocation leaves no published artifact. [MCP Relay reference](https://github.com/flowgent-labs/mcp-relay)

### Command stdin and Flink lifecycle

A command step can set `stdinBase64` to a Base64 string or a template that resolves to a string. The Broker forwards it as `stdin_base64` in JSON-RPC. Relay decodes a single-line standard Base64 payload of at most 64 KiB and writes it directly to the child process before closing stdin.

The [Flink manifest](../use-cases/autonomy-operations/deploy/mcpbroker-api/config/manifests/mcpserver/k8s-flink-diagnosis.v1.virtualmcpserver.yaml) exposes `k8s_flink_deployment_apply` with `manifest_stdin_base64` and `k8s_flink_deployment_delete` with `name`. Apply parses one reviewed application-mode FlinkDeployment with a client dry-run, checks the existing target, and sends only the validated resource to `kubectl apply -f -`. The [host Relay policy](../etc/manifests/mcpserver/README.md#flink-host-relay-policy) pins the namespace, executable, argv and kubeconfig. Enable the required tool and the host's write rule after configuring the approved namespace and a scoped kubeconfig. Commands need an explicit stdin policy. Use `flink_deployment` for kubectl and `raw` only for an approved executable that reads literal data.

### Signed artifact downloads

Set `broker.artifacts.directory` to the absolute directory where the broker can see the Relay VM mailbox artifacts, and reference an operator-managed random key of at least 32 bytes in `broker.artifacts.secret_ref`. Mount the directory read-only in the broker. For file output, the Broker adds a signed `artifact.url` and `expires_at` when it can verify the published file. The link expires after `broker.artifacts.ttl` and can be reused until expiry. The same public MCP URL serves the file, including behind the instance HTTPRoute.

The [troubleshooting catalog](../use-cases/autonomy-operations/#mcp-server-catalog) provides separate BigQuery, Cloud SQL PostgreSQL and Cloud Storage manifests. Query tools use fixed SQL, enumerated targets and configured BigQuery Connections. Storage tools accept an exact object location and use `output.stream: stdout` for downloads. Allow sufficient time for the transfer in `server.broker.write_timeout`, the command step timeout, and both relay timeouts. Replace the example targets and grant the relay identity the appropriate read permissions before deploying those tools.

### Remote MCP tool wrappers

Use a `call` pipeline step to call a tool on a named upstream backend. Set `tunnelRef: relay-bridge` for a relayed MCP call. Map arguments explicitly with `vars`. The broker applies the local tool's object input schema and rejects undeclared input before contacting the upstream. Set `api.stripMeta: false` on the upstream backend to forward MCP request metadata. Each step negotiates its own MCP session and uses configured backend credentials. Set `timeout` and `maxResponseBytes` for the call. A subsequent `jq` or `return` step can project the upstream `content` or `structuredContent`. [ClickHouse proxy example](../use-cases/autonomy-operations/deploy/mcpbroker-api/config/manifests/mcpserver/clickhouse-api-query-file-relay.v1.virtualmcpserver.yaml)

### Native tool file transfer

To enable TFS, set `broker.tfs.directory` to an absolute writable directory and set `broker.tfs.secret_ref` to the signing key reference. Each virtual server gets its own upload and download directories. Configure `ttl` and `max_bytes` to bound retention and transfer size. A Broker using local TFS storage needs one replica or a shared writable directory across replicas.

Clients can upload a file to `POST /_/tfs/upload/{name}` and pass the returned URI as `@file://…` to a native tool with a binary or multipart OpenAPI request. The Broker consumes the upload after a successful forward. Binary native responses return the MCPFather TFS descriptor with a signed download URL that is reusable until expiry. File references are scoped to the virtual server's upload directory. Managed Envoy routes also expose TFS under the instance MCP URL.

The Broker returns `Mcp-Session-Id` on initialization. It forwards a subsequent request's session ID to HTTP upstreams as `X-MCP-Session-ID`. Set `enable_mcp_session_forward: false` on the API backend to disable forwarding for that destination.

## Declarative resources

### Versioned migration DML

Add a new `migration/{postgres,sqlite}/<yyyyMMddTHHmmss+zone>/` directory for the database dialect used by the control plane. Use an empty or comment-only `init.ddl.sql` for a data-only change. Put the manifest JSON in `init.dml.sql` and rebuild the binary. The API reconciles desired rows after the migration is applied.

```sql
INSERT INTO vms_servers (
    name, desired_owner, desired_generation, desired_manifest
)
VALUES (
    'httpbin-sql',
    'migration',
    1,
    '{"apiVersion":"mcpbroker.io/v1","kind":"VirtualMCPServer","metadata":{"name":"httpbin-sql","annotations":{"mcpbroker.io/description":"HTTPBin UUID generation"}},"spec":{"backends":[{"name":"httpbin","kind":"api","api":{"endpoint":"https://httpbin.org","openapi":{"openapi":"3.0.3","info":{"title":"HTTPBin","version":"1.0.0"},"paths":{"/uuid":{"get":{"operationId":"getUuid","responses":{"200":{"description":"Generated UUID"}}}}}}}}],"nativeTools":[{"backendRef":"httpbin"}]}}'
)
ON CONFLICT (name_key) DO UPDATE SET
    desired_generation = excluded.desired_generation,
    desired_manifest = excluded.desired_manifest,
    status = CASE WHEN vms_servers.applied_manifest IS NULL
        THEN 'pending' ELSE vms_servers.status END,
    updated_at = excluded.updated_at
WHERE vms_servers.desired_owner = 'migration'
  AND vms_servers.desired_generation < excluded.desired_generation;
```

Omit `id` so the database generates a UUIDv7 for the resource. Use a higher generation for a new desired manifest. To request cleanup, set `desired_manifest = NULL` and increment `desired_generation` on the migration-owned row in a new DML version. The managing API must allow the selected deployment and outbound hosts.

### Startup manifest directory

Place reviewed resource documents under `broker.manifests_dir`, which defaults to [`etc/manifests/mcpserver`](../etc/manifests/mcpserver). The [resource schema](../etc/manifests/schema/virtualmcpserver.v1.schema.json) is stored separately from the startup import directory. YAML documents separated by `---` are handled by the same transactional import. With `broker.import_manifests_on_start: true`, the API and a broker started with `--name` scan the directory before loading catalog records.

### Kubernetes GitOps

Install the [Helm chart](helm/mcpbroker/README.md) in the namespace the controller will watch. The chart configures the controller's ServiceAccount and supplies the internal API URL. For an external API URL, set `mcpbroker.config.controller.api_url`.

For a protected API, supply an access token authorized by `broker.auth.oidc`. The controller reads the mounted credential for each request. Set `controller.api_required_scope` on the API to require a controller scope in addition to the general management scope.

Put individual `VirtualMCPServer` YAML documents in the reviewed GitOps repository or Helm chart. Give the resource its own name within the Broker API, permit its upstream host, and set the installation's mode with `broker.deploy.mode`. Apply it with a different name if the local directory already owns `httpbin-mcp`.

```sh
kubectl -n "$BROKER_NAMESPACE" apply -f reviewed-virtualmcpserver.yaml
kubectl -n "$BROKER_NAMESPACE" get virtualmcpservers
```

A CR spec update updates the desired manifest and replaces the workload. Deleting the CR schedules cleanup through the Broker API before the finalizer releases it. See the [resource input and ownership model](../docs/architecture/MCPBroker-Whitepaper.md#declarative-resource-inputs).

For changes to the application schema or installed CRD, follow the chart's [CRD update procedure](helm/mcpbroker/README.md#render-and-update).

## CI and release

The PR title determines whether CI builds and tests the change and which version the merge releases. `refactor:` bumps major, `feat:` bumps minor, and `fix:` or `revert:` bumps patch. Scoped titles such as `fix(relay):` follow the same rules. All other titles, including `docs:`, `chore:` and `ci:`, skip builds, packaging and E2E. [Pull Request workflow](../.github/workflows/ci.yml)

For release-eligible PRs, CI runs the Rust, web and model fixture checks. Same-repository PRs publish a SHA-scoped runtime image for `linux/amd64` and `linux/arm64` and a Helm chart, then run the Docker Compose and Kubernetes verifiers. The Compose job builds its fixture image locally from the tested runtime image.

On a release-eligible merge, the workflow verifies the merged tree and the successful checks for the PR head. It promotes that runtime to the versioned and `latest` tags, publishes the tested chart under the release version, and attaches its archive to the GitHub release. Cleanup deletes dirty image and chart versions for the merged PR, abandoned PRs, and older merges that already released or skipped release. It also removes the retired `mcpbroker-fixtures` GitHub package. [Release workflow](../.github/workflows/release.yml)

## Console operations and telemetry queries

The management API serves the console's dashboard, catalog, deployments, Relay inventory and observability views. The existing OIDC management scope also governs these endpoints. Exported telemetry is optional and query failures do not affect MCP tool traffic.

```yaml
mgmt:
  observability:
    prometheus: {endpoint: "http://prometheus.monitoring:9090", secret_ref: ""}
    jaeger: {endpoint: "http://jaeger-query.monitoring:16686", secret_ref: ""}
    alertmanager: {endpoint: "", secret_ref: ""}
    relay_lag_alert_bytes: 10485760
relayer:
  heartbeat:
    api_url: "https://mcpbroker.management"
    transport: default
    node_id: relay-host-a
    secret_ref: MCPBROKER_RELAY_HEARTBEAT_TOKEN
    interval: 10s
    offline_after: 30s
```

Configure `advertised_endpoint` if a Relay node has a remotely reachable address. Separate Relay installations should use distinct node IDs and transport names. Heartbeat expiry uses the API's `offline_after` setting. `secret_ref` selects the bearer credential for heartbeat requests when management OIDC is enabled. Each query backend can reference a separate bearer credential.

Prometheus uses the stable query and range APIs and fixed expressions. For per-server MCP request graphs, provide the same `virtual_server` scrape label as the Grafana E2E chart. Relay traffic has its own counter. File queue offsets and lag are bytes, and depth counts records in the first unread MiB per active mailbox. The queue threshold compares the exact unread byte count when samples are available. Use Jaeger's v3 HTTP Query API and point `jaeger.endpoint` at its query service. Trace searches use span attributes and the console renders OTLP spans on a common timeline. File relay preserves trace context in the mailbox envelope, and a CONNECT tunnel forwards the encrypted HTTP stream. Sampled traces cannot substitute for request counters or audit events.

The management endpoints include `GET /api/dashboard`, `GET /api/servers/{name}/manifest`, `PUT /api/servers/{name}/manifest`, `GET /api/catalog/{kind}`, `GET /api/deployments/{workloads,history}`, the Relay and observability endpoints under `/api/relay/` and `/api/observability/`, and `GET /api/audit/events`. Manifest updates require the last observed `generation` and a `yaml` string. The API rejects stale generations and forbids changing a local or externally owned manifest. The workload restore action redeploys the last successfully applied configuration. Delete operations retain deployment and audit history.

Migration `20261227T020000+0800` initializes each database dialect in a single version. PostgreSQL 18 or later stores UUIDv7 keys as native `UUID` and timestamps as `TIMESTAMPTZ`. SQLite stores UUIDv7 keys as 16-byte `BLOB` values and projects indexed timestamps to integer Unix seconds. Natural keys use generated binary columns for uniqueness and lookups. The API continues to return canonical UUID strings. Use a fresh database for this consolidated baseline. The migration ledger rejects databases initialized by the earlier development migrations.

Character columns use bounded `VARCHAR(n)`. SQLite enforces the bounds with checks. Server and relay node names are limited to 63 bytes, backend names and tool namespaces to 128 bytes, and each serialized manifest or catalog document to 10 MiB. The document limit applies to the materialized snapshot, including resolved OpenAPI operations. Runtime telemetry stays in its observability backend.

Logging levels still control console and broker output. Set `logging.mcp_debug_max_bytes` to a value from 1 to 4096 with DEBUG logging to emit a bounded MCP parameter outline. The outline records types and counts, without submitted keys or values.
