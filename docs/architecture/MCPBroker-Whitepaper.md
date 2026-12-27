# MCPBroker Architecture Specification

| Metadata | Value |
| --- | --- |
| Status | Draft |
| Version | 0.1.0 |
| Updated | 2026-12-23 |
| Type | Architecture / Interface Specification |
| Scope | MCP tool execution, virtual server lifecycle, deployment, and cross-network relay |
| Companion | [简体中文](MCPBroker-Whitepaper_ZH.md) |

Contents · [Abstract](#abstract) · [Motivation](#motivation) · [Specification](#specification) · [Rationale](#rationale) · [Backwards Compatibility](#backwards-compatibility) · [Reference Implementation](#reference-implementation) · [Security Considerations](#security-considerations) · [Test Cases](#test-cases) · [References](#references)

<a id="abstract"></a>
## Abstract

MCPBroker runs virtual MCP servers for business HTTP APIs. The control plane imports OpenAPI 2 or 3 operations into versioned manifests and reconciles workloads. The data plane exposes native tools and declarative pipelines over MCP Streamable HTTP. An optional relay connects sandboxed clients to approved host commands and named MCP upstreams.

<a id="motivation"></a>
## Motivation

A team exposing several internal APIs to agents needs to update MCP handling independently of each upstream API. With one generated server per integration, a protocol or pipeline change requires rebuilding and rolling out each server.

The same virtual server may originate from a developer's local manifest, a reviewed SQL migration, or an approved Kubernetes resource. Operators need to track who owns each instance, which revision is serving traffic, and where clients can reach it.

Some diagnostics and upstream MCP endpoints are reachable only from a host outside the agent sandbox. Requests need a path across that boundary while executable permissions and permitted arguments remain under host control.

<a id="specification"></a>
## Specification

### 1. Requirement language, roles, and operating modes

MUST, MUST NOT, SHOULD, SHOULD NOT, and MAY carry their BCP 14 meanings only when written in uppercase. Code identifiers, configuration keys, and URIs are identical in both language versions. [RFC 2119](https://www.rfc-editor.org/rfc/rfc2119) · [RFC 8174](https://www.rfc-editor.org/rfc/rfc8174)

| Term | Responsibility |
| --- | --- |
| VirtualMCPServer | Declares an instance's identity, native and virtual tools, upstreams, and deployment mode. |
| Control plane | The management API persists and reconciles resources. The Kubernetes controller submits observed resource changes to the API. |
| Data plane | Each broker loads one manifest, exposes an MCP endpoint, and executes tools. |
| Relay | A proxy and host server exchange requests, results, and artifact references over a pluggable transport. |

Directory imports and the management API are two creation paths. A local broker can use SQLite and the manifest directory. The management API creates and reconciles managed workloads and can use OIDC at its ingress. Host, Docker, and K8S-Envoy select the workload runtime through `spec.deployment`, subject to `broker.deploy.allowed_modes`.

### 2. Topology and runtime flow

<a id="runtime-flow"></a>
#### 2.1 Runtime Flow

![Agents enter through optional Envoy ingress and the Broker dispatches native or virtual tools](assets/mcpbroker-logical-architecture.svg)

Agents connect through Envoy or reach the broker directly. The MCP endpoint validates bearer tokens when `broker.auth.oidc` is enabled. Native tools look up an OpenAPI operation in the in-process registry, bind its arguments, and send the request to a configured upstream. Virtual tools can use `http` to reach an upstream directly, `call` to reuse a native operation, or `command` to request allowlisted execution through the relay. An upstream can use independent OIDC credentials.

The diagram groups example upstreams into cloud providers, DevSecOps systems, and business services.

The broker enforces per-instance concurrency limits and request timeouts. HTTP pipeline nodes can use configured retry policies. Memory or Redis caches OIDC discovery and JWKS.

<a id="kubernetes-deployment"></a>
#### 2.2 Kubernetes deployment

![The controller watches VirtualMCPServer resources and the API provisions a pod group per resource](assets/mcpbroker-physical-architecture.svg)

The controller watches `VirtualMCPServer` resources and submits the desired manifest to the API. The Kubernetes deployer creates one Deployment and Service per instance. With Envoy enabled, it also creates one HTTPRoute per instance. Host and Docker use the same management API and manifest with their respective deployers.

### 3. Components and protocols

#### 3.1 Control plane

The API lists and reads server metadata, previews OpenAPI imports, creates workloads and deletes them. The Web wizard and CLI use the management API, which also accepts a complete manifest in YAML or JSON. The `vms_servers` table stores a versioned manifest and its lifecycle state. Online creation reserves the name before starting a workload, marks it ready after the deployer reports readiness, and records unsuccessful starts as failed. A deletion claims the row before removing infrastructure and retains a retryable state if cleanup fails. Startup resumes interrupted provisioning and deletion and recreates ready Host children. Use one managing API instance for each set of workload resources.

#### 3.2 Data plane

The broker loads a manifest selected with `--manifest`, or a catalog resource selected with `--name`. It uses the resource's `metadata.name` as its identity and validates its tool registry. The broker applies the manifest's optional auth and performance settings before serving `/mcp`.

The endpoint serves JSON-RPC initialization, notifications, ping, `tools/list`, and `tools/call`. Each call is independent of session storage. POST responses use JSON. For an authorized client with an allowed origin, GET returns HTTP 405. Initialization supports MCP protocol versions `2024-11-05`, `2025-03-26`, `2025-06-18`, and `2025-11-25`.

Each `spec.nativeTools` group binds an OpenAPI 2 or 3 document to a named HTTP backend. The document comes from the group's `openapi_path` or from the backend. When the array is omitted, Broker uses the schema on `backends.default` if present. OpenAPI imports merge path-level and operation-level parameters and resolve internal references. Bundle external references before import. Operation IDs become ASCII snake_case names of 1–64 characters, and collisions fail the import. Exposure filters use the converted names. Hidden tools remain available to pipeline `call` steps.

| Pipeline node | Behavior |
| --- | --- |
| `call` | Resolve arguments and call a native tool. Parse the first text result as JSON when requested or detected. |
| `proxy` | Map `vars` to arguments for one fixed tool on a named upstream MCP endpoint. Return `content` and `structuredContent` for projection. |
| `http` | Resolve arguments, call the HTTP backend selected by `spec.backend`, and produce `{body, headers}`. Optional named connection and retry policies live under `spec.middleware`. |
| `jq` | Evaluate an expression on `from` with named variables. Preserve zero, one, or many output values as null, a scalar value, or an array. |
| `foreach` | Run isolated item pipelines with limited concurrency. Preserve input order when selected and omit null emissions. |
| `emit` / `return` | Terminate an item pipeline or tool pipeline. Top-level results follow the MCP text content convention. |
| `command` | Resolve arguments and optional Base64 stdin. For a relayed command, send MCP `tools/call` to the named backend. |

Pipeline references read `$input`, prior step outputs, or the current foreach item. Top-level `require` checks preserve the original executor's non-empty and dotted-field rules.

#### 3.3 Relay and transport

`RelayTransport` sends a request, polls deliveries, and completes a delivery with an optional response. With `relayer.transport.type: FILE`, the queue provider discovers workspaces and acknowledges durable JSON-RPC records. The `CONNECT` transport uses an HTTP listener for JSON-RPC and CONNECT. The roles share the same backend dispatcher. [Transport interfaces](../../src/relay/src/transport/mod.rs) · [Direct transport](../../src/relay/src/transport/direct.rs)

A Relay Server resolves one namespace from `relayer.backends` on each MCP hop. A `kind: relay` backend points to the next proxy, a `kind: upstream` backend points to the MCP service, and a `kind: command` backend selects host execution. Relay uses the `__` separator in `params.name`, following the prefix strategy in the Internet-Draft. Broker proxy and command steps can prepend hop namespaces through `via`. [Agent-Tool Proxy Modes §8.2](https://datatracker.ietf.org/doc/html/draft-gaikwad-agent-proxy-modes-00#section-8.2)

MCP proxy and command steps select their backend with `spec.backend`. An upstream backend uses its own URL and selects a route through `transport: local` or a named relay backend such as `relay-bridge`. A file-queue call sends a namespaced `tools/call` such as `clickhouse-mcp__run_query`. The bridge carries the request unchanged, and the Relay Server resolves its namespace and target credentials in `relayer.backends`. A local command uses the manifest permissions, while the Relay Server enforces its own permissions for every remote execution.

Relay backends default to `relay_protocol: FILE` for file queues. With `relay_protocol: CONNECT`, the target backend's `endpoint` supplies the HTTPS destination. Each CONNECT proxy uses its configured next hop. The final server accepts only the exact HTTPS authorities in its backend table, and the Broker uses the target backend's TLS and authentication for the tunneled request.

`FileQueueTransport` stores requests and responses as newline-delimited records in `requests.jsonl` and `responses.jsonl`, with an independent decimal byte offset for each reader. Mailbox mode interoperates with the current MCP Relay `app.log` / `app.out` layout, workspace key bootstrap, and authenticated records. A reader waits for complete lines. A server publishes a response before committing the request offset. If a running worker can publish but cannot checkpoint, it retries checkpointing from the same delivery. A crash between publication and checkpoint can replay host side effects. Lifecycle tools should account for at-least-once delivery.

The proxy matches numeric or string JSON-RPC IDs and accepts notifications without waiting for a result. The server selects a backend from the leading namespace in `params.name`, maintains a session per project and route, and supports JSON or SSE upstream responses. Host execution keeps arguments as individual argv entries. Inline and file modes produce bounded stdout, stderr, and a workspace-readable artifact. File mode can select `output.stream: stdout` to publish binary output with stderr kept separate.

### 4. Workload deployment

`BrokerDeployer` starts and stops a workload for a validated manifest. All three implementations start the same `mcpbroker broker` role and supply its configuration and manifest.

| Mode | Provisioning | Endpoint |
| --- | --- | --- |
| Host | Named child process and per-instance rendered files. | OS-assigned loopback port. |
| Docker | Named container via Docker Engine, provisioned with instance files. | Published port or Docker network name. |
| K8S-Envoy | Namespaced Secret, Deployment and Service, with an individual HTTPRoute when Envoy is configured. | Internal Service at `/mcp`, or the Gateway host at `/mcp/<vms-name>`. |

Workload names use `mcpbroker-<vms-name>`. Kubernetes labels use `app.kubernetes.io/name=mcpbroker` and `mcpbroker/virtual-server=<vms-name>`. The Service uses a deterministic suffix when the full prefixed name exceeds its 63-character label limit. The route and Deployment retain the full workload name. [Deployment guide](../../deploy/README.md)

### 5. Configuration and resource model

| Root section | Responsibility |
| --- | --- |
| `server` | Per-role HTTP listeners, message limits and timeouts, trusted proxies, worker and concurrency limits, plus shared TLS. |
| `mgmt` | Management listener, health routes, Prometheus metrics and OTLP traces. |
| `logging` | Structured or human-readable tracing and log filtering. |
| `cache` | Memory or Redis Cluster for OIDC discovery and JWKS, with configurable lifetime. |
| `storage` | SQLite or PostgreSQL with provider-specific connection settings. |
| `broker` | Manifest directory, startup import, shared `protocol.namespace_separator`, authentication, artifacts, and workload policies. |
| `relayer` | Transport settings and Bridge and Server roles. |

The framework blocks follow the AuthGuard configuration shape. Role listeners use `server.api.bind` and `server.broker.bind`. Select storage and cache backends through `storage.provider` and `cache.provider`. A subsystem reads the environment variable named by its `secret_ref`. Helm projects the role bundle to `/var/secret/mcpbroker/env`. SQLite defaults to `/opt/mcpbroker/.sqlite/mcpbroker.db`. [Deployment settings](../../deploy/README.md#framework-configuration)

A `VirtualMCPServer` uses `apiVersion: mcpbroker.io/v1`, `kind`, `metadata`, and `spec`. Its description belongs in `metadata.annotations["mcpbroker.io/description"]`. Existing manifests can still use `spec.description`. The application parses the same resource shape from files, API payloads, and Kubernetes. Kubernetes-managed fields such as `resourceVersion` and `status` are excluded from the persisted desired spec. [Manifest example](../../etc/manifests/mcpserver/httpbin.v1.virtualmcpserver.yaml)

The [application JSON Schema](../../etc/manifests/schema/virtualmcpserver.v1.schema.json) describes the serialized resource. The installable [Kubernetes CRD](../../deploy/helm/mcpbroker/crds/virtualmcpservers.mcpbroker.io.yaml) is an `apiextensions.k8s.io/v1` resource with a structural OpenAPI schema that shares the manifest field contract with the application JSON Schema. The CRD serves `mcpbroker.io/v1` and exposes a `status` subresource. The file name `v1.schema.json` identifies the schema artifact. The resource wire version is the value of `apiVersion`. Tool input schemas and nested pipeline values preserve their arbitrary JSON content where Kubernetes pruning would otherwise remove it. Application validation checks tool references and execution constraints. [Kubernetes CRD schema and pruning](https://kubernetes.io/docs/tasks/extend-kubernetes/custom-resources/custom-resource-definitions/)

<a id="5-declarative-resource-inputs"></a>
<a id="declarative-resource-inputs"></a>
### 6. Declarative resource inputs

| Input | Authority | Application and update behavior |
| --- | --- | --- |
| Versioned DML | Reviewed SQL under `migration/{postgres,sqlite}/<yyyyMMddTHHmmss+zone>/init.dml.sql` | A migration writes the full resource to `vms_servers.desired_manifest` and sets `desired_owner` to `migration`. The API reconciles from storage after startup and periodically. Updates increment `desired_generation`. Setting `desired_manifest` to SQL `NULL` requests removal. |
| Manifest directory | Reviewed YAML or JSON under `broker.manifests_dir`, which defaults to `etc/manifests/mcpserver` | With `broker.import_manifests_on_start: true`, the API and catalog-backed brokers validate and import a directory or file. Use `--name` to select an instance when multiple servers are registered. The local broker resolves an explicit `--manifest` with OpenAPI groups and persists its result in the catalog. |
| Kubernetes GitOps | Namespaced `VirtualMCPServer` applied through Helm, kubectl, or a GitOps reconciler after change approval | `mcpbroker controller` watches the CR and calls the management API with namespace, UID, generation, and the manifest. The API persists the desired resource, validates deployment policy, and calls the selected deployer. The controller writes `status.observedGeneration`, readiness and endpoint. A finalizer waits for workload cleanup before deletion completes. |

The Web wizard and management CLI also retain their direct API workflow. Each server name has one managing source. The API and storage reject cross-source replacement, and managed resources are edited or deleted through their source. The API persists Kubernetes ownership and rejects stale generations. Resource updates that change the manifest replace the workload under the same name. `vms_servers` stores one row per instance with independent fields for desired state and the applied manifest so the API can resume interrupted replacements. The previous workload can be unavailable during replacement. All application tables and the migration ledger use UUIDv7 primary keys. Natural keys use binary indexes, and character columns have explicit length limits. Virtual tool inventory preserves the namespace and tool name so tools with the same name in different namespaces remain distinct.

The applied snapshot embeds backend, resolved native tool, and virtual tool records in the same `vms_servers` row. SQLite and PostgreSQL store the same format. Broker loads the snapshot into its in-memory tool registry, and managed workloads receive an already resolved copy. An unchanged local declaration reuses the saved snapshot. Update the declaration or its revision annotation when replacing a referenced OpenAPI document. Managed OpenAPI paths are resolved by the API within its manifest catalog.

The console reads the applied inventory from the `vms_backends`, `vms_native_tools` and `vms_virtual_tools` projections. The API writes these projections with the applied snapshot. Editing a console-owned server creates a desired generation. The coordinator records the applied generation after the replacement becomes ready. Local and GitOps owners edit their respective sources, and a manual stop suspends console reconciliation until an operator resumes the workload.

Deployment instances and their significant events live in `dep_instances` and `dep_events`. Relay nodes optionally register against the management API and expire according to the controller's heartbeat policy. Internal alerts and management audit events have independent lifecycles. Prometheus keeps operational counters, histograms and series, and Jaeger keeps OTLP spans. The management API aggregates these systems on demand.

Database migrations are embedded in timestamp order. Each version applies its DDL, DML and checksum ledger in one transaction. SQLite uses an immediate write transaction, and PostgreSQL serializes migrations with a transaction advisory lock. New changes append a migration version. [Migration loader](../../src/common/build.rs) · [Migration runner](../../src/common/src/storage/migration.rs)

Use one API manager for a workload set and configure each controller to watch its designated namespace. [GitOps setup and DML examples](../../deploy/README.md) · [Kubernetes finalizers](https://kubernetes.io/docs/concepts/overview/working-with-objects/finalizers/)

<a id="observability"></a>
### 7. Observability

Prometheus scrapes the optional management listeners on the API, controller, Relay Bridge, Relay Server, and broker workloads. Grafana groups Linux process CPU, resident memory, and scrape availability by infrastructure workload. The virtual-server panels show replica load, tool throughput, rolling success-rate percentiles, and tool-call latency p50, p90, and p99 derived from histograms across replicas. With OpenTelemetry enabled, the API and managed brokers export traces via OTLP/gRPC to Jaeger or a configured collector. Structured logs record HTTP requests, deployment failures, relay offset errors, and command exit status. Host logs are written alongside each instance’s rendered files. [Grafana dashboard](../../deploy/apm/grafana/mcpbroker-overview.json) · [Helm observability settings](../../deploy/helm/mcpbroker/README.md#observability)

<a id="rationale"></a>
## Rationale

Loading manifests at runtime lets API integrations share MCP handling and pipeline execution. The importer owns OpenAPI operation mapping, and the broker owns tool visibility and execution. A pipeline can reuse a hidden native operation through `call`, while each instance declares the interface visible to clients.

The control plane records desired and applied state so reconciliation can resume after failure. Migration DML, startup directory imports, and Kubernetes resources share an ownership model. Serving one manifest per broker keeps routing, credential references, and concurrency settings specific to each instance.

Relay keeps delivery acknowledgment in the transport interface. The file queue suits network boundaries with a shared mount. Publishing a response before checkpointing supports recovery, with possible replay if the worker crashes between those operations.

<a id="backwards-compatibility"></a>
## Backwards Compatibility

Command steps select a named backend with `spec.backend`. Existing manifests still load the former `target` spelling, and persisted manifests use `backend` when serialized. Existing command modes are accepted on input, and execution follows the selected backend. Replace an older manifest-level command relay endpoint with a named command backend and select it with `spec.backend` in each command step.

To migrate from MCPFather, place imported operation descriptors and pipeline definitions in one `VirtualMCPServer` manifest. Integrations that rely on an existing client contract should preserve tool names, argument schemas, and response fields and compare behavior with the source replay scenarios.

The application continues to read legacy `spec.description` values and gives precedence to `metadata.annotations["mcpbroker.io/description"]`. Deployments can select a different SQLite path through `storage.sqlite.url`. The consolidated initialization requires a fresh database when replacing an earlier development schema.

The file relay supports existing `app.log` / `app.out` queue names and record formats. Apply CRD updates explicitly in existing Kubernetes clusters. Maintain shared fields in the application JSON Schema and the CRD for the same resource version. [CRD updates](../../deploy/helm/mcpbroker/README.md#render-and-update)

<a id="reference-implementation"></a>
## Reference Implementation

### Workspace and resource reconciliation

The Rust workspace contains six crates. `cmd` assembles the executable, `api` owns the control plane and deployers, `broker` owns MCP execution, `relay` owns transports and host execution, `controller` watches Kubernetes resources, and `common` owns the shared model and storage. [Workspace manifest](../../Cargo.toml)

| Module and type | Responsibility |
| --- | --- |
| [`Manifest` and `Metadata`](../../src/common/src/model/manifest.rs) | Desired resource envelope, application validation, and Kubernetes metadata normalization. |
| [`DesiredResource`](../../src/common/src/storage/desired.rs) and [`VirtualServerRecord`](../../src/common/src/storage/virtual_server.rs) | Desired manifest and owner, projected manifest and workload state. |
| [Directory import](../../src/common/src/storage/local.rs) | Shared transactional import used by local broker startup and the control plane. |
| [Control-plane reconciliation](../../src/api/src/handler/reconcile.rs) | Per-resource serialized apply and cleanup in the API, using `BrokerDeployer` for all workload modes. |
| [Controller watcher](../../src/controller/src/reconcile.rs), [API client](../../src/controller/src/api.rs), and [status writer](../../src/controller/src/status.rs) | Watch events and finalizers, management API calls, status projection to the CR. |

### Source migration

MCPFather parses OpenAPI into a tool description, generates one Go project per application, and embeds a common HTTP client, MCP server, OIDC, and pipeline runtime in each generated project. Its converter separates tool naming and input schema construction from HTTP request and response generation. The SonarQube use case depends on runtime selection of upstreams, stable tool names, and the ability to call hidden native tools inside a pipeline. Those interfaces map to a manifest, a shared OpenAPI importer, and one Rust runtime. [MCPFather documentation](https://github.com/flowgent-labs/mcpfather) · [SonarQube validation](https://github.com/flowgent-labs/mcpfather/blob/main/use-cases/E2E-Sonarqube-VirtualTools.md)

MCP Relay splits the sandbox HTTP listener and host executor into two Go binaries. Workers discover project directories, match JSON-RPC IDs, checkpoint offsets after reply publication, and stage command output into the shared workspace. It also negotiates an MCP session per named target. The Rust relay uses an independent delivery acknowledgment in the transport interface to keep queue checkpoint ordering out of the HTTP and command code. [MCP Relay whitepaper](https://github.com/flowgent-labs/mcp-relay/blob/main/docs/architecture/MCP-Relay-Whitepaper.md)

| Source modules | Rust destination | Migration boundary |
| --- | --- | --- |
| MCPFather `pkg/converter` and generated client templates | [OpenAPI importer](../../src/common/src/openapi/mod.rs), [HTTP client](../../src/broker/src/upstream/client.rs) | Generate data descriptors from OpenAPI and bind requests at runtime. |
| MCPFather `pkg/generator/mcpvirtual/{engine,node,pipeline}` | [Manifest model](../../src/common/src/model/manifest.rs), [pipeline executor](../../src/broker/src/pipeline/engine.rs) | Preserve per-invocation context and terminal semantics while moving execution to Tokio and jaq. |
| MCP Relay `pkg/queue/` and `pkg/relay/rpc.go` | [File queue](../../src/relay/src/transport/file_queue/mod.rs), [JSON-RPC model](../../src/common/src/model/rpc.rs) | Preserve complete-record reads, legacy encryption interoperability, numeric ID matching, and durable offsets. |
| MCP Relay `pkg/{proxy,server}` | [Relay Bridge](../../src/relay/src/bridge.rs), [host server](../../src/relay/src/server.rs), and [command runner](../../src/relay/src/command/runner.rs) | Keep the proxy/host boundary and expose the exchange through the transport interface. |

### Implementation scope

The broker returns MCP responses as JSON over POST. The relay exchanges artifacts through a shared workspace. With signed downloads enabled, the broker serves approved files through a time-limited link on the MCP endpoint. Shared tool-route caching and outbound circuit breaking are planned. The configured cache backend holds OIDC metadata, and every broker loads its native tool routes into its own process.

<a id="security-considerations"></a>
## Security Considerations

Frontend OIDC validates the signature, issuer, audience, expiration, and optional scope. Trusted claim forwarding is explicit, and the upstream HTTP client acquires its own client-credentials token. Management imports require approved upstream hosts in online mode. For a browser console on a non-loopback origin, configure its origin in `broker.allowed_origins`. The operator controls AuthGuard remote entry configuration.

Use OS permissions to isolate file queues and the command account. Mailbox mode uses an explicit shared key or a host-provisioned workspace key. Its current records use AES-CBC with HMAC authentication and can read older AES-GCM records under the same key. Existing Broker queue configurations retain their legacy behavior. Artifacts are regular workspace files governed by mount permissions.

Settings-style permissions evaluate deny, ask, and allow rules in that order. The host evaluates executable, argument, environment, and direct file-reader restrictions. Legacy `rules` use an approved executable and complete argument patterns. The `*` placeholder matches a bounded identifier in one argv position. Write patterns require a separate `allow_write` switch. The tool description and MCP annotations convey intent to clients, while relay policy and the host account enforce it.

<a id="test-cases"></a>
## Test Cases

| Verification scope | Registered case |
| --- | --- |
| Manifest contract | Checks the main configuration, application JSON Schema, representative manifests, and the CRD group, kind, and served/storage version. [Rust contract tests](../../src/common/tests/contracts.rs) |
| Autonomy troubleshooting operations | Exercises the catalog, OpenAPI import, OIDC, aggregation, encrypted mailbox commands, signed artifacts, Flink write policy, and Kubernetes resource lifecycle. [Scenario catalog](../../use-cases/autonomy-operations/verifier/scenarios.json) |
| Native file transfer | Creates a Host broker through the API and verifies binary upload and download, signed link reuse, size limits, and opt-out for upstream session forwarding. [Scenario 29](../../use-cases/autonomy-operations/verifier/virtualmcpserver/s29_native_file_transfer.py) |
| Broker observability | Verifies management health and readiness, Prometheus request and error counters, and the in-flight gauge. [Scenario 30](../../use-cases/autonomy-operations/verifier/otel/s30_broker_metrics.py) |
| Grafana overview | Registers two virtual servers and sends successful and failed tool calls through Relay. Verifies exact Prometheus counters and the dashboard time series through Playwright. [Scenario 32](../../use-cases/autonomy-operations/verifier/otel/s32_grafana.py) |
| Docker workload lifecycle | Creates a Docker-backed broker through the API, checks the container entry point and ownership labels, calls its tool, and verifies removal. [Scenario 31](../../use-cases/autonomy-operations/verifier/infra/s31_docker_lifecycle.py) |

The GCP and Flink fixtures follow MCPFather's Cloud Logging and Flink examples. The Flink fixture enables writes for its mock executable and validates the namespace and resource kind of manifests sent to stdin.

The [verification guide](../../use-cases/README.md) describes commands and prerequisites.

<a id="references"></a>
## References

- [Ethereum EIP-1](https://eips.ethereum.org/EIPS/eip-1)
- [MCP Streamable HTTP](https://modelcontextprotocol.io/specification/2025-11-25/basic/transports)
- [JSON-RPC 2.0](https://www.jsonrpc.org/specification)
- [OpenAPI Specification](https://spec.openapis.org/oas/v3.0.3)
- [OIDC Core](https://openid.net/specs/openid-connect-core-1_0.html)
- [Gateway API HTTP routing](https://gateway-api.sigs.k8s.io/guides/http-routing/)
- [Console Module Federation contract](../../web/README.md)

<a id="copyright"></a>
## Copyright

This document follows the repository’s [Apache License 2.0](../../LICENSE).
