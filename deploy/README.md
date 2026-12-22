# Deployment

Run one API controller for a workload namespace or Host state directory. Run each broker with its own manifest and the appropriate `server.broker.api_http_bind`. Agent traffic goes to that broker's MCP endpoint.

Deploy with [Docker Compose](docker/README.md) or the [Helm chart](helm/mcpbroker/README.md). Import the [Grafana dashboard](apm/grafana/mcpbroker-overview.json) when Prometheus is configured.

## Framework configuration

The API and direct broker roles bind through `server.api.api_http_bind` and `server.broker.api_http_bind`. Configure `server.tls.certificate_base64` and `private_key_base64` together for native HTTPS. Managed broker workloads use HTTP to their runtime or terminating gateway. `server.deployment.replica_count` applies to the Kubernetes deployer.

`storage.provider` selects `SQLite` or `Postgres`, and `cache.provider` selects `Memory` or `Redis`. Local SQLite defaults to `.sqlite/mcp-broker.db`. To keep using an existing database, set `storage.sqlite.url` to its current path. PostgreSQL credentials belong in `storage.postgres.username` and `password`. Redis mode uses a Redis Cluster and caches public OIDC discovery metadata and JWKS. `cache.memory.ttl` sets the broker's OIDC metadata lifetime with either backend. The other Memory settings control local cache capacity and eviction. Pass the selected cache's credential references to managed workloads through their credential environment or mounts.

`secret.provider` selects environment variables (`Env`), a local secrets directory (`File`), or a Kubernetes Secret volume (`Kubernetes`) to resolve `${NAME}` references. Database, cache and listener TLS resolve credentials when they start. For the Kubernetes deployer, `secret.kubernetes.workload_env_secret` selects the workload Secret. With the Kubernetes secret provider, the deployer also mounts that Secret under `secret.kubernetes.mount_path`. The `MCPBROKER__` prefix and double underscores address nested configuration keys, for example `MCPBROKER__STORAGE__POSTGRES__MAX_CONNECTIONS=20`.

`mgmt` configures the management listener, route prefixes, health and metrics. To export traces, set `mgmt.otel.enabled`, `endpoint`, `protocol` and `sample_rate`. Trace export uses OTLP/gRPC.

Managed workloads inherit `mgmt.otel`. Kubernetes pods can also use the management listener on their isolated network. Host and Docker children export traces without opening a separate management listener.

## Host and Docker

Host mode launches the current executable with `broker`, writes one config and one manifest to `server.deploy.state_dir`, and publishes the loopback port selected by the OS. Restarting the API recreates its Host children and updates the endpoints in storage.

The Dockerfile builds the console from its lockfile in the Web stage and copies the generated assets into the broker runtime. Build from the repository root.

```sh
docker build -f deploy/docker/Dockerfile -t mcp-broker:local .
```

The runtime image runs as UID/GID 65532 and serves the bundled SPA and federation entry from `web/dist`. Override `RUST_IMAGE`, `NODE_IMAGE` and `RUNTIME_IMAGE` with approved mirrors as needed. The `fixtures` target includes Python and OpenSSL for the use-case containers. Bind-mounted data and relay directories need write access for UID/GID 65532.

Set `server.deploy.allowed_modes` to include `docker`. Set `server.deploy.image` to the locally available runtime image. Docker uses an ephemeral published port at `server.deploy.docker_publish_ip`. An operator can instead set an empty publish IP and a dedicated `docker_network` that the API can reach. In that configuration the endpoint uses the container name and `container_port`. A non-default socket can be specified with `DOCKER_HOST`.

## Kubernetes and Envoy

Install the [Helm chart](helm/mcpbroker/README.md) for the API, controller, and CRD. The Kubernetes deployer creates a Secret, Deployment, and ClusterIP Service per VirtualMCPServer. The pod runs `mcp-broker broker` with its manifest and does not mount a service-account token.

For optional Envoy ingress, enable the chart's `gateway` values or configure `server.deploy.gateway_hostname`, `gateway_name`, and the matching listener. The Gateway must allow HTTPRoutes from the workload namespace. Each workload gets a dedicated HTTPRoute at `/mcp/<name>` and its OIDC protected-resource metadata path. The route rewrites the MCP request to the broker's `/mcp`. Without ingress, the endpoint points to the internal Service. [Gateway API HTTPRoute](https://gateway-api.sigs.k8s.io/guides/http-routing/)

Use `secret.kubernetes.workload_env_secret` and `secret.workload_env` to provide approved credential keys to the pods. The chart scopes API workload permissions and controller resource permissions to the release namespace. The API role includes both `create` and `patch` for server-side apply. [Kubernetes Server-Side Apply permissions](https://kubernetes.io/docs/reference/using-api/server-side-apply/#access-control-and-permissions)

## Relay

Mount the host project at `/workspace` in the VM. For interoperability with the current MCP Relay, set `relay.transport.file_queue.mbox_vm_path` to `/workspace/.cache` and `mbox_host_path` to the corresponding absolute mailbox on the host. The server scans the workspace and its immediate children. The VM process uses the local proxy HTTP endpoint.

```sh
mcp-broker -c relay.yaml relay --proxy
mcp-broker -c relay.yaml relay --server
```

Both roles accept the same Broker YAML or the existing standalone MCP Relay YAML/JSON with `queue`, `proxy`, `server` and `logging`. Their roles select the path they need. The Broker keeps commands disabled when the standalone file omits an allow policy.

Mailbox mode writes `app.log` and `app.out`, with byte offsets in `app.idx` and `app.out.idx`. The configured `encrypt_key` takes precedence over `MCP_RELAY_QUEUE_KEY`. With neither set, the host provisions `.git/objects/k/relay.queue-key` under the root mailbox and reuses an existing key from the previous workspace location. The proxy waits for this file. Set an explicit shared key when the VM can mount only a child workspace. Stop both peers and archive the queue files before changing the key or upgrading a plaintext mailbox. New mailbox records use the source relay's authenticated v2 encoding and can read v1 records with the same key.

Existing Broker configurations using `outbox_dir_on_vm` and `inbox_root_on_host` continue to use the prior queue format. Both modes publish artifacts under the selected mailbox's `artifacts/` directory.

Use `relay.server.command.permissions` for opt-in settings-style rules, or keep existing `rules` and `allowlist` entries. In settings-style mode, deny rules take priority over approval rules and allow rules. A rule requiring approval is refused by the unattended relay. The executable's flag policy uses built-in defaults or the host's `allowed_flags` override. Direct operands of supported file readers are checked against Read rules. Use OS permissions to constrain any file access made from within a command. The default Broker configuration grants no host commands.

A command uses literal argv in settings-style mode. On macOS and Linux, `shell: bash` launches a permitted native executable or executable script directly. The Windows server can start from Command Prompt, PowerShell, or Git Bash. The request selects the execution mode independently.

| Windows request mode | Execution |
| --- | --- |
| `cmd` / `windos` | Launch a permitted native executable. |
| `powershell` | Launch a permitted native executable or invoke an approved cmdlet with a fixed PowerShell program that reads the arguments as JSON. |
| `bash` | Launch a native executable or an approved Bash launcher. Resolve Git for Windows from PATH or its user and machine registry entries. Select the MSYS Bash binary alongside its `cygpath.exe` and `msys-2.0.dll`. When a batch wrapper has a sibling Bash launcher, use that launcher. |

`permissions.prefix_envs` allows selected request environment names. `MCP_RELAY_COMMAND_ENV_<NAME>` pins values on the host, and request `KUBECONFIG` must match the host pin or its existing value. For binary downloads use `output: {"mode":"file","stream":"stdout"}`. Stderr is returned separately, and a failed or oversized stdout-only invocation leaves no published artifact. [MCP Relay reference](https://github.com/flowgent-labs/mcp-relay)

## Declarative resources

### Versioned migration DML

Add a new `migration/{postgres,sqlite}/<yyyyMMddTHHmmss+zone>/` directory for the database dialect used by the control plane. Use an empty or comment-only `init.ddl.sql` for a data-only change. Put the manifest JSON in `init.dml.sql` and rebuild the binary. The API reconciles desired rows after the migration is applied.

```sql
INSERT INTO virtual_mcp_server_desired (name, owner, generation, manifest)
VALUES (
    'httpbin-sql',
    'migration',
    1,
    '{"apiVersion":"mcpbroker.io/v1","kind":"VirtualMCPServer","metadata":{"name":"httpbin-sql","annotations":{"mcpbroker.io/description":"HTTPBin UUID generation"}},"spec":{"deployment":"host","upstream":{"default":{"endpoint":"https://httpbin.org"}},"nativeTools":[{"name":"GetUuid","method":"GET","path":"/uuid"}]}}'
)
ON CONFLICT (name) DO UPDATE SET
    generation = excluded.generation,
    manifest = excluded.manifest
WHERE virtual_mcp_server_desired.owner = 'migration'
  AND virtual_mcp_server_desired.generation < excluded.generation;
```

Use a higher generation for a new desired manifest. To request cleanup, set `manifest = NULL` and increment `generation` on the migration-owned row in a new DML version. The managing API must allow the selected deployment and outbound hosts.

### Startup manifest directory

Place reviewed resource documents under `server.manifests_dir`, which defaults to [`etc/manifests/mcpserver`](../etc/manifests/mcpserver). The [resource schema](../etc/manifests/schema/virtualmcpserver.v1.schema.json) is stored separately from the startup import directory. YAML documents separated by `---` are handled by the same transactional import. Local mode enables scanning automatically. Use `server.import_manifests_on_start: true` to import directory records in online mode. A local broker can read the chosen record and serve it directly.

### Kubernetes GitOps

Install the [Helm chart](helm/mcpbroker/README.md) in the namespace the controller will watch. The chart configures the controller's ServiceAccount and supplies the internal API URL. For an external API URL, set `mcpbroker.config.server.controller.api_url`.

For a protected API, supply an access token authorized by `server.auth.oidc`. The controller reads the mounted credential for each request. Set `server.controller.api_required_scope` on the API to require a controller scope in addition to the general management scope.

Put individual `VirtualMCPServer` YAML documents in the reviewed GitOps repository or Helm chart. Give the resource its own name within the Broker API, choose a deployment mode from `server.deploy.allowed_modes`, and permit its upstream host. The example HTTPBin resource uses Host deployment by default. Apply it with a different name if the local directory already owns `httpbin-mcp`.

```sh
kubectl -n "$BROKER_NAMESPACE" apply -f reviewed-virtualmcpserver.yaml
kubectl -n "$BROKER_NAMESPACE" get virtualmcpservers
```

A CR spec update updates the desired manifest and replaces the workload. Deleting the CR schedules cleanup through the Broker API before the finalizer releases it. See the [resource input and ownership model](../docs/architecture/architecture.md#declarative-resource-inputs).

For changes to the application schema or installed CRD, follow the chart's [CRD update procedure](helm/mcpbroker/README.md#render-and-update).
