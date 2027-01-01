# MCP Broker Helm chart

The chart installs the management API, Web console, `VirtualMCPServer` CRD, and namespace-scoped controller. Each role can use an existing ServiceAccount through its `serviceAccount` values. The controller calls the API when a resource changes. For each Kubernetes workload the API creates a Deployment, Service, and instance Secret, plus an HTTPRoute when Envoy ingress is enabled.

## Install

Use an image built from the project's Dockerfile and available to your cluster. Set its repository and tag in values.

```sh
helm upgrade --install mcpbroker deploy/helm/mcpbroker \
  --namespace mcpbroker --create-namespace \
  --set mcpbroker.image.repository=registry.example.org/platform/mcpbroker \
  --set mcpbroker.image.tag=0.1.0 \
  --set mcpbroker.persistence.enabled=true
```

The default SQLite path is `/opt/mcpbroker/.sqlite/mcpbroker.db`. Persistence uses an `emptyDir` by default. Set `mcpbroker.persistence.enabled=true` for a PVC, or name an existing claim with `mcpbroker.persistence.existingClaim`. Running one API owner per workload namespace prevents multiple API instances from reconciling the same resources. Applications can use external PostgreSQL and Redis Cluster or enable the corresponding packaged dependencies. Configure `mcpbroker.config.storage` and `mcpbroker.config.cache` for the resulting endpoints, credentials and trust settings. The bundled TLS profiles require certificate Secrets at `postgresql.tls.certificatesSecret` and `redis_cluster.tls.certificatesSecret` when enabled.

Use the port-forward command in Helm's release notes to open the console. With no gateway configured, an MCP resource's `status.endpoint` points to its cluster Service. To deploy the packaged HTTPBin resource, set `mcpbroker.example.enabled=true` and allow `httpbin.org` in `mcpbroker.config.broker.allowed_upstream_hosts`. Use distinct names for resources managed by the API and other declarative sources.

## Ingress and credentials

| Resource | Values |
| --- | --- |
| Envoy Gateway | Enable `gateway.enabled` and set a concrete DNS hostname in `gateway.hostname`. Set `gateway.create=false` and point to the existing Gateway when reusing one. A chart-managed Gateway uses the configured GatewayClass. Enable `gateway.createClass` if the release should provision the class. The included Envoy Gateway chart is opt-in through `envoy_gateway.enabled`. |
| Agent routes | With ingress enabled, each Kubernetes workload gets `/mcp/<name>` and its OIDC protected-resource metadata route. Configure the public port in `gateway.publicPort` when appropriate. |
| Web console route | Enable `web.route.enabled` to expose the API and its embedded console at `/`. The Gateway listener must admit the Web route's hostname. Configure access to the console and management API with `mcpbroker.config.broker.auth.oidc` before publishing it. |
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
  kubernetes --namespace mcpbroker --dry-run
```

The cloud and Vault subcommands publish the role bundle and emit a Helm values fragment containing references. Review the plan with `--dry-run`, then pass the generated role fragments to Helm with `-f`. Both fragments use the same `secrets.provider`. Use `--help` for encryption, replication and policy options. On a chart-created ServiceAccount, set workload identity annotations under `mcpbroker.api.serviceAccount.annotations` or `mcpbroker.controller.serviceAccount.annotations`.

The API and controller read their role bundles from `/var/secret/mcpbroker/env` with `--env-file` at startup. Use `secret_ref` in `mcpbroker.config` to name an entry in the appropriate role bundle. When management OIDC is enabled and a controller bundle is configured, `mcpbroker.config.controller.secret_ref` defaults to `MCP_BROKER_CONTROLLER_TOKEN`. Restart the pod after changing an env bundle.

Dynamic Broker workloads receive a separate key-per-entry Secret through `secrets.kubernetes.workloadSecretName`. The Kubernetes bootstrap subcommand accepts `--component workload` to render this format. Use `spec.secretRef` for per-VMS credentials. The API mounts the selected Secret as a single dotenv file under `broker.secret_dir`.

## Observability

Set `mcpbroker.config.mgmt.enabled=true` to open the management port on the API and managed pods. With Prometheus Operator installed, set `mcpbroker.observability.serviceMonitor.enabled=true` to scrape the API and dynamic broker Services. Import the [Grafana dashboard](../../apm/grafana/mcpbroker-overview.json) and select the Prometheus data source.

Set `mcpbroker.config.mgmt.otel.enabled=true` and configure an OTLP/gRPC endpoint. For local clusters, `jaeger.enabled=true` supplies an in-memory collector and the chart selects its Service when the configured endpoint is empty.

## Render and update

```sh
helm lint deploy/helm/mcpbroker
helm template mcpbroker deploy/helm/mcpbroker --namespace mcpbroker --include-crds
```

Helm installs the [checked-in CRD](crds/virtualmcpservers.mcpbroker.io.yaml) on first installation. Keep shared manifest fields aligned with the [application JSON Schema](../../../etc/manifests/schema/virtualmcpserver.v1.schema.json) when either schema changes. Apply reviewed CRD updates explicitly because Helm upgrades do not update resources in `crds/`.

## AuthGuard integration

| Mode | `authguard.server.enabled` | `authguard.integration.enabled` |
| --- | --- | --- |
| Standalone console | `false` | `false` |
| Reuse an existing AuthGuard installation | `false` | `true` |
| Deploy and integrate a dedicated AuthGuard installation | `true` | `true` |

The base values use standalone mode. Apply [values-bundled-iam.yaml](values-bundled-iam.yaml) or [values-shared-iam.yaml](values-shared-iam.yaml) with your environment values. The deployment and integration switches are independent. `authguard.server.enabled` installs the pinned official AuthGuard Helm dependency. `authguard.integration.enabled` activates Hosted Login, the Access Management and Employee Profile remotes, and IAM authorization for the MCPBroker management routes. Standalone mode retains MCPBroker's own Theme and Language controls and may use its existing OIDC settings.

### Gateway and application registration

- Set `authguard.integration.applicationId` and `authguard.integration.issuer` to the registered Application and expected HTTPS issuer. The default Application ID is `mcpbroker`. Register the console hostname and HTTPS return URIs under that Application in `backend-apps`. The bundled settings live under `authguard.server.authguard.backend-apps`.
- Enable `gateway.enabled`, `gateway.tls.enabled`, `gateway.backendTLS.enabled`, and `web.route.enabled`. Configure the certificates, backend CA and listener. The console and Hosted Login use the same Gateway origin. The shell and `GET /api/config` can load before login. The management APIs use an HTTPRoute labelled `authguard.io/protected: "true"`.
- If the Envoy proxy runs outside the bundled release namespace, set `authguard.server.authguard.authz.networkPolicy.envoyProxyNamespaceSelector` to match the proxy namespace. AuthGuard uses this selector for the AuthN, AuthZ and Web ingress policies.
- The chart-managed AuthGuard Gateway validates the canonical JWT before AuthZ re-signs it. For an existing Gateway or a custom `gateway.parametersRef`, configure the referenced EnvoyProxy with `spec.filterOrder: [{name: envoy.filters.http.jwt_authn, before: envoy.filters.http.ext_authz}]`.
- For an existing AuthGuard installation, supply the AuthN, AuthZ and Web Service names, namespaces and ports under `authguard.integration.services`. The owner of those namespaces grants cross-namespace Service references and configures the AuthGuard SecurityPolicy selector and trusted BackendTLSPolicies. Ensure that the existing AuthGuard routes do not independently claim the same MCPBroker hostname and paths.
- The default Hosted Login uses a same-origin AuthGuard browser session. For a separate issuer origin, set `authguard.integration.browserSession=false` and configure `authguard.integration.clientId` if the browser client differs from the Application ID. The console derives OIDC discovery from the expected HTTPS issuer. Register the exact MCPBroker `/oidc/callback` as an Authorization Code + S256 PKCE redirect URI. The existing AuthGuard installation chooses its own authentication methods.
- The bundled profile enables local password with TOTP and disables public registration, wallet and passkey login. Its native OIDC authorization server establishes the browser session after password and TOTP. The server issuer defaults to HTTPS on the registered hostname and must match the integration issuer. To change the bundled Application ID, set `authguard.server.oidc.applicationId` and `authguard.integration.applicationId` to that ID. Provide AuthGuard's role credential bundles, canonical JWKS, PostgreSQL and Redis credentials, and cert-manager issuer according to the AuthGuard chart. Supply a RoleBinding or invite a user through AuthGuard before attempting login.
- The bundled login uses files in `files/authguard-theme/` through AuthGuard's theme ConfigMap. For an existing installation, publish those assets in that installation and register the logo and stylesheet in its Application. AuthGuard owns the login form and authentication controls.

### Authorization and workload identity

Import the [MCPBroker policy manifest](files/policy/mcpbroker.v1.policy.json) through the AuthGuard policy API in your approved partition. Bind the console scopes to authorized USER principals, the controller scopes to its WORKLOAD principal, and `mcpbroker.iam.manage` only to IAM administrators. Configure the AuthGuard SecurityPolicy and re-signer for the MCPBroker Application. MCPBroker's AuthGuard SDK verifies the signed authorization context and re-signed token against that Application.

Supply the API role's re-signing public key and context verification material using [the API credential bundle](bootstrap/mcpbroker-api.env.example). Access Management continues to call the same-origin `/auth/management/api/*` endpoint. The API checks the `mcpbroker.iam.manage` permission and proxies those requests to the private AuthGuard management endpoint over verified HTTPS, using the management credential from the API bundle.

The Employee Profile uses the canonical USER credential on AuthGuard's self-service endpoints. The Gateway rewrites those specific paths to AuthZ. The management proxy continues to require an administrator's authorized request for operations such as creating or revoking grants.

Configure `authguard.integration.management.endpoint` with the private HTTPS management API base for an existing installation. The bundled installation derives its internal Service endpoint. Set the credential and CA references under `authguard.integration.management`. Shared management credentials are never sent to the browser.

For the GitOps controller, register a separate `private_key_jwt` client with its public JWK and assign its workload RoleBinding. For a bundled installation, declare the client under `authguard.server.oidc.workloadClients`. Set `authguard.integration.controllerKeySecretName` to a Secret containing the controller's PKCS#8 `key.pem`. The controller sends requests to the authenticated Gateway with a cached short-lived token. The [controller credential bundle](bootstrap/mcpbroker-controller.env.example) names the SDK's token endpoint, client and key IDs. Do not configure the legacy controller static token or OIDC scope when IAM is enabled.

The dependency is packaged through the template-free wrapper in [../authguard-server](../authguard-server). It pins AuthGuard 6.2.0 from GHCR with OCI digest `sha256:ae024157f2d83e2f118c055cea06d8631ad072d1989e11d9fcea06d28758d5aa`. Build the wrapper before refreshing the business Chart dependencies.

```sh
helm dependency update deploy/helm/authguard-server
helm dependency update deploy/helm/mcpbroker
```

When upgrading older values, move the previous server section into `authguard.server` and the previous `authguard-integration` section into `authguard.integration`. Preserve the Helm release name and namespace. Turning off the server gate on a release removes the AuthGuard resources managed by that release.
