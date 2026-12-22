# MCP Broker Helm chart

The chart installs the management API, Web console, `VirtualMCPServer` CRD, and namespace-scoped controller. Each role can use an existing ServiceAccount through its `serviceAccount` values. The controller calls the API when a resource changes. For each Kubernetes workload the API creates a Deployment, Service, and instance Secret, plus an HTTPRoute when Envoy ingress is enabled.

## Install

Use an image built from the project's Dockerfile and available to your cluster. Set its repository and tag in values.

```sh
helm upgrade --install mcpbroker deploy/helm/mcpbroker \
  --namespace mcp-broker --create-namespace \
  --set mcpbroker.image.repository=registry.example.org/platform/mcp-broker \
  --set mcpbroker.image.tag=0.1.0 \
  --set mcpbroker.persistence.enabled=true
```

The default SQLite path is `/opt/mcp-broker/.sqlite/mcp-broker.db`. Persistence uses an `emptyDir` by default. Set `mcpbroker.persistence.enabled=true` for a PVC, or name an existing claim with `mcpbroker.persistence.existingClaim`. Running one API owner per workload namespace prevents multiple API instances from reconciling the same resources. Applications can use external PostgreSQL and Redis Cluster or enable the corresponding packaged dependencies. Configure `mcpbroker.config.storage` and `mcpbroker.config.cache` for the resulting endpoints, credentials and trust settings. The bundled TLS profiles require certificate Secrets at `postgresql.tls.certificatesSecret` and `redis_cluster.tls.certificatesSecret` when enabled.

Use the port-forward command in Helm's release notes to open the console. With no gateway configured, an MCP resource's `status.endpoint` points to its cluster Service. To deploy the packaged HTTPBin resource, set `mcpbroker.example.enabled=true` and allow `httpbin.org` in `mcpbroker.config.server.allowed_upstream_hosts`. Use distinct names for resources managed by the API and other declarative sources.

## Ingress and credentials

| Resource | Values |
| --- | --- |
| Envoy Gateway | Enable `gateway.enabled` and set a concrete DNS hostname in `gateway.hostname`. Set `gateway.create=false` and point to the existing Gateway when reusing one. A chart-managed Gateway uses the configured GatewayClass. Enable `gateway.createClass` if the release should provision the class. The included Envoy Gateway chart is opt-in through `envoy_gateway.enabled`. |
| Agent routes | With ingress enabled, each Kubernetes workload gets `/mcp/<name>` and its OIDC protected-resource metadata route. Configure the public port in `gateway.publicPort` when appropriate. |
| Web console route | Enable `web.route.enabled` to expose the API and its embedded console at `/`. The Gateway listener must admit the Web route's hostname. Configure access to the console and management API with `mcpbroker.config.server.auth.oidc` before publishing it. |
| TLS | Enable `gateway.tls.enabled`, set `gateway.port=443`, and provide the Gateway TLS Secret or enable `certs.enabled` with a cert-manager issuer. `gateway.redirect.enabled` adds an HTTP redirect for a chart-managed TLS Gateway. The ACME issuer uses DNS-01 solvers configured under `certs.acme.solvers`. For native TLS on the API with the Web route enabled, enable `gateway.backendTLS` and provide the verified service name and public CA ConfigMap with a `ca.crt` key. |

## Credential bootstrap

Run [secret-setup.sh](bootstrap/secret-setup.sh) once per control-plane role. The script follows the AuthGuard provider workflow. Keep the env files outside this repository.

| Provider | Delivery to the pod |
| --- | --- |
| `kubernetes` | Renders a namespaced Secret containing the role env bundle under `env`. Reference it through `secrets.kubernetes.apiSecretName` or `controllerSecretName`. |
| `gcp` | Publishes a Secret Manager version. Choose `secrets.gcp.providerName` to match the installed `gcp` or `gke` CSI driver. |
| `aws` | Publishes a Secrets Manager version and projects it through the AWS CSI provider. Set up the role's workload identity to read the secret. |
| `azure` | Publishes a Key Vault secret and projects it through the Azure CSI provider. Supply `secrets.azure.apiClientId` or `controllerClientId`, or annotate the role ServiceAccount with `azure.workload.identity/client-id`. |
| `alicloud` | Publishes an Alibaba Cloud KMS secret and projects it through the Alibaba Cloud CSI provider. Set up the role's identity and KMS permissions. |
| `vault` | Writes a KV v1 or v2 secret. The Vault Agent Injector mounts its `env` field. Bind the Vault role to the matching Kubernetes ServiceAccount and grant it read access to the KV path. |

The Kubernetes subcommand renders the Secret YAML to stdout. Use `--dry-run` to preview the role and Secret name. After creating the Secret in the release namespace, pass the corresponding Secret name to Helm.

```sh
deploy/helm/mcpbroker/bootstrap/secret-setup.sh \
  --component controller --env-file /secure/mcpbroker-controller.env \
  kubernetes --namespace mcp-broker --dry-run
```

The cloud and Vault subcommands publish the role bundle and emit a Helm values fragment containing references. Review the plan with `--dry-run`, then pass the generated role fragments to Helm with `-f`. Both fragments use the same `secrets.provider`. Use `--help` for encryption, replication and policy options. On a chart-created ServiceAccount, set workload identity annotations under `mcpbroker.api.serviceAccount.annotations` or `mcpbroker.controller.serviceAccount.annotations`.

The API and controller read mounted bundles with `--env-file` at startup. When `mcpbroker.config.server.auth.oidc.enabled` is set, the controller uses the key configured in `secrets.controller.tokenKey`, which defaults to `MCP_BROKER_CONTROLLER_TOKEN`, unless `server.controller` already specifies a token source. Restart the pod after changing an env bundle. Existing key-per-entry Secrets can still use `secrets.api.existingSecret` or `secrets.controller.existingSecret`. The controller rereads the standalone mounted token for each request. The generic CSI sync settings under `secrets.store` still support those per-key Secrets.

Dynamic Broker workloads receive their own key-per-entry Secret through `secrets.workload.existingSecret`. The Kubernetes bootstrap subcommand accepts `--component workload` to render this format. Approve manifest credential references in `mcpbroker.config.secret.workload_env`.

## Observability

Set `mcpbroker.config.mgmt.enabled=true` to open the management port on the API and managed pods. With Prometheus Operator installed, set `mcpbroker.observability.serviceMonitor.enabled=true` to scrape the API and dynamic broker Services. Import the [Grafana dashboard](../../apm/grafana/mcpbroker-overview.json) and select the Prometheus data source.

Set `mcpbroker.config.mgmt.otel.enabled=true` and configure an OTLP/gRPC endpoint. For local clusters, `jaeger.enabled=true` supplies an in-memory collector and the chart selects its Service when the configured endpoint is empty.

## Render and update

```sh
helm lint deploy/helm/mcpbroker
helm template mcpbroker deploy/helm/mcpbroker --namespace mcp-broker --include-crds
```

Helm installs the [checked-in CRD](crds/virtualmcpservers.mcpbroker.io.yaml) on first installation. Keep shared manifest fields aligned with the [application JSON Schema](../../../etc/manifests/schema/virtualmcpserver.v1.schema.json) when either schema changes. Apply reviewed CRD updates explicitly because Helm upgrades do not update resources in `crds/`.
