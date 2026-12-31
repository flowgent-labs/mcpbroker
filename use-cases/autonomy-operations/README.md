# Autonomy operations

An internal troubleshooting agent investigates a failed settlement job. It correlates the ClickHouse ETL run, Kubernetes and Flink health, and GCP logs. It checks affected records through bounded BigQuery and Cloud SQL PostgreSQL queries, retrieves approved Cloud Storage evidence, and checks the affected release in SonarQube and Sonatype. Use the separate Flink lifecycle tool and write-scoped Relay identity for an approved recovery.

## MCP server catalog

| MCP server | Troubleshooting task |
| --- | --- |
| [ClickHouse](deploy/mcpbroker-api/config/manifests/mcpserver/clickhouse-api-query-file-relay.v1.virtualmcpserver.yaml) | Inspect table columns, group rows, and read a bounded result through a named upstream MCP tool. |
| [BigQuery](deploy/mcpbroker-api/config/manifests/mcpserver/gcp-bq-query.v1.virtualmcpserver.yaml) | Compare table metadata, trace counts, and recent ETL rows. |
| [Cloud Logging](deploy/mcpbroker-api/config/manifests/mcpserver/gcp-log-query.v1.virtualmcpserver.yaml) | Find matching workload logs and collect a JSON artifact. |
| [Cloud SQL PostgreSQL](deploy/mcpbroker-api/config/manifests/mcpserver/gcp-pg-query.v1.virtualmcpserver.yaml) | Inspect source-side records through a configured read-only BigQuery connection. |
| [Cloud Storage](deploy/mcpbroker-api/config/manifests/mcpserver/gcp-storage.v1.virtualmcpserver.yaml) | Preview release metadata or download binary evidence with a signed URL. |
| [Kubernetes](deploy/mcpbroker-api/config/manifests/mcpserver/k8s-basic-diagnosis.v1.virtualmcpserver.yaml) | Inspect workloads, pods, logs, warning events, and Gateway API resources. |
| [Flink](deploy/mcpbroker-api/config/manifests/mcpserver/k8s-flink-diagnosis.v1.virtualmcpserver.yaml) | Diagnose deployments and validate a requested application-mode recovery. |
| [SonarQube](deploy/mcpbroker-api/config/manifests/mcpserver/sonarqube.v1.virtualmcpserver.yaml) | Fetch and aggregate code findings and snippets. |
| [Sonatype IQ](deploy/mcpbroker-api/config/manifests/mcpserver/sonatype-iq.v1.virtualmcpserver.yaml) | Review release policy findings and remediation recommendations. |
| [Sonatype Nexus](deploy/mcpbroker-api/config/manifests/mcpserver/sonatype-nexus.v1.virtualmcpserver.yaml) | Resolve the release dependency versions in the artifact repository. |

The deployment folders contain the physical services. Each `<resource-name>.v1.virtualmcpserver.yaml` in `deploy/mcpbroker-api/config/manifests/mcpserver/` is a relative symlink to the [shared skill examples](../../.agents/skills/virtual-tool-creator/resources/manifests/virtualmcpserver). Kubernetes verifiers apply the manifests they need. Compose starts the broker fixtures needed by the selected regression scenarios and loads each manifest from the same catalog. The fixture launcher redirects endpoints to the private Compose network and enables SonarQube OIDC against Keycloak. The Compose Relay uses a `gcloud` fixture and denies Kubernetes commands. Scenario 01 uses host `kubectl` with namespace-scoped credentials and enables the approved Flink lifecycle tools for its own release.

Scenario 09 imports the customer configuration API from OpenAPI 2 and 3 and calls the generated MCP tool. The API returns the settlement region, currency, and time zone. [Customer API fixture](deploy/mock-business-customer-api-service/README.md)

Backend services select named HTTP credential profiles from `spec.auths` through `authRef`. Set `enabled: true`, `discoveryUrl`, `clientId`, and `clientSecretRef` to use client credentials for an HTTP backend. A remote command connects to the selected Relay using the channel's credentials. The examples keep OIDC disabled by default.

The backend's `tunnelRef` selects `local` or a named relay such as `relay-bridge`. ClickHouse declares its target URL independently and sends MCP calls through the bridge. Both the upstream and the channel can declare TLS and authentication settings. [Backend and Relay configuration](../../deploy/README.md#relay)

The Cloud SQL PostgreSQL, BigQuery, and ClickHouse query tools accept `columns` from manifest-defined allowlists. Grouped queries and ordered ClickHouse reads accept `order_by` and `order_direction`. Select the sort column from `columns`. E2E databases, datasets, tables, and MongoDB collections use the `e2e_autonomy_operations_` prefix. For example, the ClickHouse API verifier queries `e2e_autonomy_operations_clickhouse_api_dev.e2e_autonomy_operations_clickhouse_api_job_runs`.

Cloud Logging, BigQuery, and Cloud SQL PostgreSQL tools pass `--project` and `--account` to `gcloud`. Cloud Storage selects the object by its `gs://` URI and passes `--account` to select credentials. Replace the applicable enums with the approved values for your deployment. The host Relay Server uses the selected account's existing credentials.

Keycloak imports the [test realm](deploy/keycloak/config/mcpbroker-e2e-realm.json) on startup. It issues signed client-credentials tokens for the management API and the SonarQube upstream. The authorization scenarios check the correct audience and scope, reject a token minted for an unrelated audience, and reject a valid token that lacks `broker.manage`. The [Keycloak Helm chart](deploy/keycloak/helm/Chart.yaml) accepts the same realm with `--set-file realmConfig=deploy/keycloak/config/mcpbroker-e2e-realm.json` and an `image` selected from the shared catalog.

## Run verification

```sh
python3 use-cases/autonomy-operations/runner.py --list
python3 use-cases/autonomy-operations/runner.py
python3 use-cases/autonomy-operations/runner.py --scenario clickhouse-settlement-job
python3 use-cases/autonomy-operations/runner.py --rounds 3 --skip-image-build --cleanup-after-run
```

To start the Compose stack separately, resolve the image catalog from this directory.

```sh
image_env=$(mktemp)
python3 verifiers/context.py --compose-env > "$image_env"
MCPBROKER_E2E_RELAY_PSK=$(openssl rand -hex 32) \
  docker compose --env-file "$image_env" -f deploy/docker-compose.yaml up -d
```

The runner supports `--no-build` with prebuilt fixture and runtime images. Reports are generated under `reports/`. The [scenario catalog](verifiers/scenarios.json) covers MCP protocol, OIDC, OpenAPI import, command permissions, artifact integrity, pipeline results, encrypted Relay offsets, and GitOps.

### Broker deployment scenarios

The host-side runner executes these independent scenarios under `--deployer kubernetes`. Each one selects its own `broker.deploy.mode`.

| Scenario | Verification |
| --- | --- |
| [S31 Docker](verifiers/deploy/s31_docker_lifecycle.py) | Start a real container with `broker -f`, call its MCP tool through the published port, and remove the container. |
| [S41 Host](verifiers/deploy/s41_host_lifecycle.py) | Start a real subprocess with `broker -f`, call it on the configured port, verify port exhaustion, and confirm the subprocess exits on deletion. |
| [S42 Kubernetes](verifiers/deploy/s42_kubernetes_lifecycle.py) | Reconcile a VMS into a Deployment, Service and Ingress, call the generated VMS path through the Service, and verify resource deletion. |

```sh
make e2e-k8s E2E_K8S_SCENARIOS=31,41,42
```

The existing Kubernetes application scenarios submit the VMS to kube-apiserver and wait for the Controller to reconcile it before running their application assertions. This includes the Flink troubleshooting workflow, PostgreSQL and MongoDB CONNECT queries, ClickHouse FILE queries, and direct ClickHouse and BigQuery SDK queries. The database scenarios record the reconciled workload command and preserve their result, ACL, and tunnel checks.

```sh
make e2e-k8s E2E_K8S_SCENARIOS=34,35,36,37,38,40 \
  MCPBROKER_E2E_NATIVE_DB_IMAGE=mcpbroker-native-db:e2e
```

Build the native verifier image with `db-clickhouse,db-bigquery` enabled for S35, S36 and S38. S34 and S40 use the default PostgreSQL and MongoDB features.

### Reports and evidence

The runner uses its local start time and numeric UTC offset as the run ID (`yyyyMMddTHHmmss+zone`). Open `reports/summary.md` for the latest run, its scenario reports, and links to other dated runs.

```text
reports/
  20261227T091500+0800/
    evidence/
      s32/
        result.md
        result.json
        grafana-overview.png
      s33/
        result.md
        result.json
        dashboard.png
        dashboard-light.png
        dashboard-mobile.png
        virtual-mcp-servers.png
        native-tools.png
        traces.png
        wizard-native-tools.png
        applied-revision.png
  summary.md
```

Every selected scenario gets Markdown and JSON results with its steps, status and available evidence. With multiple rounds, each `sNN` directory contains `round-01`, `round-02` and so on. S32 captures the Grafana dashboard. S33 exercises each console section after its queries settle, then captures real broker inventory, deployment history, Relay state, Prometheus curves, Jaeger spans, and the wizard under distinct file names. The verifier also checks light theme rendering and horizontal overflow on narrow screens. It saves `failure.png` separately when a browser check fails. S10 verifies the console bundle and federation entry through HTTP.

### Runtime and cleanup

The local run defaults to Colima. Set `MCPBROKER_E2E_DOCKER_CONTEXT` and `MCPBROKER_E2E_KUBE_CONTEXT` for a CI runner that shares the Docker image store with its Kubernetes node. `MCPBROKER_E2E_KEYCLOAK_IMAGE` can select a native image for the test host's architecture.

The API and Broker fixture configurations are relative symlinks to the shared [mcpbroker.yaml](../../etc/mcpbroker.yaml). Their Compose definitions supply role-specific listeners, authentication, storage limits, and artifact settings through environment overrides.

The runner uses the `deploy`, `init`, and `execute` lifecycle for each verifier and records step results per round. Select IDs with `-s 01,02`, repeat with `--rounds`, and use `--skip-image-build` to reuse fixture images. Run `python3 use-cases/autonomy-operations/runner.py --cleanup` to remove test-owned Kubernetes namespaces, their Helm releases and Envoy workloads, and the case's Docker Compose projects. Add `--deployer kubernetes` or `--deployer docker` to clean a single mode. `--cleanup-after-run` removes the Compose project when a run finishes.

Kubernetes runs use fixed, test-owned namespaces so the workloads are easy to find in k9s. Run one Kubernetes verification at a time per cluster context.

| Namespace | Workloads |
| --- | --- |
| `e2e-mcpbroker-system` | MCPBroker API, controller, dynamically deployed brokers, Gateway routes, Prometheus and Grafana. |
| `e2e-mcpbroker-relay` | Relay Bridge and the Relay Server used by observability verification. S01 runs its Relay Server on the host to exercise the VM-to-host file queue. |
| `e2e-mcpbroker-mock` | Cloud Logging, Cloud Storage and OpenAI fixtures, real ClickHouse and ClickHouse MCP, Flink Operator and the OpenCode repair Job. |
| `e2e-mcpbroker-gateway` | Dedicated Envoy Gateway installation when the test suite supplies the GatewayClass. An existing externally managed class can also be selected. |

Virtual server manifests live in the [API catalog](deploy/mcpbroker-api/config/manifests/mcpserver). Their Relay backends explicitly select `tunnel.type: FILE`, the file-queue default. Scenario 02 selects `CONNECT` in its own manifest. Native tool groups reference OpenAPI files under the catalog's `openapi/` directory. The API fixture mounts the schema directory and imports the manifests selected by each verifier. SonarQube and Nexus keep their pipeline-only native operations out of `tools/list` through `expose.excludes`.

Scenario 01 deploys V1 first and confirms the parsing failure. It checks that invalid Base64 repair requests leave V1 unchanged. OpenCode then examines the source and logs, writes the V2 source, requests a build and an upload, and applies the reviewed V2 manifest through real `kubectl`. It verifies recovery before deleting the fixture resource. [FlinkDeployment fixture](deploy/mcpbroker-relay-server/config/flink-deployment.yaml)

The Kubernetes workload listing, lifecycle, and stdin checks previously registered as scenarios 21, 22, and 25 run in scenario 01 against its disposable namespace.

## Live scenarios on Colima

| ID | Scenario | Verification |
| --- | --- | --- |
| 01 | Flink troubleshooting and recovery | The Controller starts the Flink VMS before OpenCode receives the real V1 error excerpt. The model fixture drives the repair, build, upload, and Relay-backed apply. OpenCode calls the Flink log tool to verify V2, then checks both 12-row visit windows and the recovered growth rate of `0.25`. |
| 02 | CONNECT command | The Broker sends a namespaced `tools/call` over TLS through an allowlisted CONNECT tunnel. The verifier checks the exact request and command output and confirms that untrusted TLS and non-allowlisted origins cannot reach the destination. Included in the default Kubernetes run. |
| 32 | Grafana live metrics | The controller provisions two virtual servers. Prometheus scrapes both servers and the four daemon workloads. Playwright verifies all overview curves against the data issued by Grafana, including tool success and latency quantiles. |
| 33 | Console deployment and revision | Python Playwright creates a broker from OpenAPI, applies an edited manifest, and checks real tool traffic, deployment history, FILE Relay nodes, metrics, alerts and traces before capturing evidence. |

```sh
python3 use-cases/autonomy-operations/runner.py --deployer kubernetes --list
python3 use-cases/autonomy-operations/runner.py --deployer kubernetes -s 02
MCP_BROKER_E2E_IMAGE=mcpbroker:local \
MCP_BROKER_E2E_GATEWAY_CLASS=<existing-envoy-class> \
python3 use-cases/autonomy-operations/runner.py --deployer kubernetes -s 01,02,23,31,32,33 --rounds 3
```

Scenario 01 uses the VirtualMCPServer CRD shipped with the MCPBroker chart. Update the CRD before running on a cluster with an older schema. The scenario requires the Broker image, an Envoy GatewayClass and the official images pinned in the verifier. The default class is `e2e-mcpbroker`. CI installs the official Envoy chart with the [E2E Helm post-renderer](deploy/envoy-gateway/helm/post_renderer.py). Fetch missing images through `~/mirror-pull.sh`. The installed OpenCode image is `ghcr.io/anomalyco/opencode:2.0.0`. The OpenAI-compatible provider scripts the troubleshooting turns, including streaming tool calls, against the prompt and observed tool results. Cloud Logging and GCS mocks implement the REST operations used by the scenario. [Cloud Logging entries.list](https://docs.cloud.google.com/logging/docs/reference/v2/rest/v2/entries/list) · [Cloud Storage Objects get](https://docs.cloud.google.com/storage/docs/json_api/v1/objects/get) · [OpenAI Chat Completions](https://developers.openai.com/api/reference/resources/chat/completions/methods/create)

The OpenAI fixture matches `namespace/deployment`, `namespace/pod`, or `namespace/deployment/pod` against the verifier's runtime values. The [Flink conversation](deploy/mock-openai-service/source/mockdata/mock-resps-e2e-flink-troubleshooting.json) checks advertised tool names, the order and arguments of assistant calls, and the paired tool results. Valid retries reuse the same call ID. The session disables automatic compaction and source formatting so each request carries the complete tool history and the write tool preserves the supplied source. The model returns the final summary after the build, upload, apply, recovery-log, and query evidence is confirmed. The transcript and confirmed call IDs are stored in the run's `evidence/s01/` directory. The Flink Relay uses a short-lived namespace-scoped service account and shares a disposable workspace with the broker workloads.

The [website growth job](deploy/mock-etl-flink/source/pom.xml) uses JDK 22 and Flink 2.2.2. The starter workspace contains V1 and the [developer repair request](deploy/mock-etl-flink/config/repair-request.md). The business prompt includes the captured V1 error excerpt. OpenCode first enumerates the Maven project with `glob`. The model fixture checks that the listing includes every visible source path and rejects truncated results. OpenCode reads V1 from the discovered path, keeping the directory listing and V1 contents in the same conversation. After diagnosis, it reads the repair request. The model returns the complete V2 source in a `write` call to the discovered package directory, then requests `mvn -Djob.version=v2 clean package`. The build container runs Maven against its bundled dependency cache and uploads the JAR through the fixture `gcloud storage cp` command. The verifier checks the JAR's source digest. After applying V2, OpenCode calls `k8s_flink_deployment_logs` with the application name. The report correlates the Relay's `kubectl apply` and JobManager log requests with their responses and records the V2 startup marker. [OpenCode tools](https://opencode.ai/docs/tools/#glob)

Run `mvn clean package` from the Flink `source/` directory to create `target/website-growth-v1.jar`. For any positive integer `N`, `mvn -Djob.version=vN clean package` selects `VisitGrowthFlinkJobVN.java` and packages it with the shared sources as `target/website-growth-vN.jar`. For example, the S01 repair uses `-Djob.version=v2` once the V2 source exists. Maven validates the version and entry-point source before packaging.

The OpenCode Job starts in `/work/use-cases/autonomy-operations/deploy/mock-etl-flink/source`, a disposable copy of the Maven project on the Pod's shared volume. Tool discovery, the recovery session, and the repair build use this project root. Git and the Docker starter build exclude locally generated `VisitGrowthFlinkJobV2.java`. The Job uses ready EndpointSlice addresses for the fixture, ClickHouse MCP, and Envoy. It retains the Envoy hostname in MCP and download URLs so the Gateway routes both requests to the right virtual server. [OpenCode CLI](https://opencode.ai/docs/cli/)

### Grafana verification

Run `python -m pip install -r requirements.txt` and `python -m playwright install chromium`. Run `python runner.py --deployer kubernetes -s 32` from this directory. Set `MCP_BROKER_PLAYWRIGHT_CHANNEL=chrome` to use installed Google Chrome. The verifier installs the [Prometheus chart](deploy/prometheus/helm/Chart.yaml) and the [Grafana chart](deploy/grafana/helm/Chart.yaml) into `e2e-mcpbroker-system`. Prometheus also scrapes the Relay namespace. Load the shared [dashboard](../../deploy/apm/grafana/mcpbroker-overview.json) with Grafana's `--set-file dashboard=...` Helm option.

### Verifier layout

Each scenario has a numbered `sNN_*.py` module registered in the [scenario catalog](verifiers/scenarios.json). Canonical VMS examples are assigned once across the business workflows. The runner checks this mapping when it loads the catalog.

| Directory | E2E coverage |
| --- | --- |
| `verifiers/virtualmcpserver/` | The complete business workflow. The Controller reconciles a canonical VMS into an independent `mcpbroker broker -f` Deployment. OpenCode receives an initial prompt and exchanges tool results with its OpenAI-compatible fixture. The verifier checks the final outcome and records the actual model and MCP messages. |
| `verifiers/infra/` | Management APIs, import, upstream identity, engine behavior and service dependencies. |
| `verifiers/otel/` | Metrics production, scraping and dashboard rendering. |
| `verifiers/relay/` | Tunnel routing, authorization and artifact boundaries. |
| `verifiers/deploy/` | Host, Docker and Kubernetes workload lifecycle and credential projection. |
| `verifiers/web/` | Console behavior across the browser, management API and database, including encrypted credential storage. |

The partial workflows verify specific stages and failure cases of the same system. Shared fixture and evidence classes live in `util/`. Workload configurations live in `deploy/`. Scenario 01 records the ordered OpenCode calls in `evidence/s01/tool-calls.json`. Scenario 33 captures the console's OpenAPI preview. Scenario 39 verifies encrypted persistence of a secret created in the browser, and scenario 48 verifies single-file delivery to each deployment mode.

Infrastructure panels show CPU, resident memory, and scrape availability per daemon pod. The virtual-server panels show replica CPU, memory and concurrency, plus tool throughput and latency by virtual server. Success-rate percentiles summarize rolling success ratios over time. Latency percentiles come from the tool-call histogram across replicas. The verifier creates successful calls and expected failures through two registered servers, then checks timestamps, labels and values returned by the rendered dashboard.


### Native database E2E

Scenarios `34` and `40` start real PostgreSQL and MongoDB in separate Kubernetes namespaces. OpenCode calls each canonical VMS through the Broker, Relay Bridge, and Relay Server. PostgreSQL uses mTLS on both Relay network hops and verifies two distinct client identities. MongoDB uses `NONE` on both hops inside its isolated namespace. Each verifier checks exact query rows, both directions of native TCP traffic, and destination rejection. PostgreSQL also verifies that both listeners reject clients without a certificate.

Preload PostgreSQL, MongoDB, OpenCode, and Python from the E2E image catalog and provide a current MCPBroker runtime image. The model fixture resolves each `e2e-*` scenario directly to its own [mockdata](deploy/mock-openai-service/source/mockdata) conversation. The harness reads the actual MCP tool result from the OpenCode transcript.

For the canonical VMS workflows, `model-http.jsonl` contains the model request bodies and emitted SSE frames. `mcp-http.jsonl` contains the request and response bodies that OpenCode exchanged with the configured MCP endpoints. `tool-receipts.json` links each tool call ID to its arguments, output, and model receipt. FILE scenarios export decoded control requests and responses. Native database transport logs record protocol, peer identities when authenticated, and byte counts.

```sh
python3 use-cases/autonomy-operations/runner.py --deployer kubernetes --scenario 34,40 --no-build --skip-clean
```

Scenario `35` runs ClickHouse over its native socket and verifies SQL ACL denial, row counts, and a sanitized authentication failure. Build with `cargo build --locked --features db-clickhouse` and run the same command with `--scenario 35`. Its fixture image is `registry.cn-shenzhen.aliyuncs.com/wl4g/clickhouse_clickhouse-server:25.8.33.6`.

Scenario `36` loads the BigQuery mock into the reconciled Broker pod so anonymous SDK calls stay on loopback. The Broker's BigQuery SDK submits a query, polls the pending job, and reads all 40 rows over paginated v2 responses. The verifier separately checks that a rejected SQL query causes zero upstream calls. Build the Kubernetes Broker image with `db-bigquery` and select it with `MCPBROKER_E2E_NATIVE_DB_IMAGE`. Run the same command with `--scenario 36`. [BigQuery wire contract and fixture](deploy/mock-gcp-bigquery-service/README.md)

### ClickHouse over FILE Relay

Scenario `37` starts with OpenCode and sends the canonical query through the Broker and FILE Relay Bridge. The Bridge and host Relay Server exchange records with explicit `PSK` mode. The Server reaches the official ClickHouse MCP service over verified HTTPS, and that service queries ClickHouse on port 8123. The verifier decrypts both queue files with `mcpbroker console relay`, correlates the SQL request and returned rows by JSON-RPC ID, and checks ClickHouse's own query log and wrong-key rejection.

The same scenario also calls ClickHouse using a separate VMS API service with an explicit endpoint and no static Relay Server registration. Scenario `38` enables dynamic routing for native TCP and checks the database address carried in the FILE session.

Use the ClickHouse image from scenario `35`, `ghcr.io/clickhouse/mcp-clickhouse:0.7`, and a locally available MCPBroker runtime image. Set `MCP_BROKER_E2E_IMAGE` to select the runtime image and `MCP_BROKER_BINARY` to select the host Relay executable when needed.

```sh
python3 use-cases/autonomy-operations/runner.py --deployer kubernetes --scenario 37 --no-build --skip-clean
```

### Native ClickHouse over FILE Relay

Scenario `38` sends the OpenCode request to the reconciled Broker. A NetworkPolicy limits its workload traffic to the separate FILE Relay Bridge. The shared volume uses explicit `PSK` mode and carries the native TCP stream to a host Relay Server, which connects to ClickHouse on port 9000. The verifier uses `mcpbroker console relay` to pair the decrypted TCP opening and acknowledgment with the payload session, checks both payload directions and query rows, and verifies wrong-key rejection and live following.

Preload the ClickHouse image from scenario `35`. Build the runtime image and host broker with `db-clickhouse` enabled.

```sh
make build-image MCPBROKER_CARGO_FEATURES=db-clickhouse
make e2e-k8s E2E_K8S_SCENARIOS=38
```
