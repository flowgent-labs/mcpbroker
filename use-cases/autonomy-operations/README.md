# Autonomy operations

An internal troubleshooting agent investigates a failed settlement job. It correlates the ClickHouse ETL run, Kubernetes and Flink health, and GCP logs. It checks affected records through bounded BigQuery and Cloud SQL PostgreSQL queries, retrieves approved Cloud Storage evidence, and checks the affected release in SonarQube and Sonatype. Use the separate Flink lifecycle tool and write-scoped Relay identity for an approved recovery.

## MCP server catalog

| MCP server | Troubleshooting task |
| --- | --- |
| [ClickHouse](deploy/mcpbroker-api/config/manifests/mcpserver/clickhouse-proxy.v1.virtualmcpserver.yaml) | Inspect table columns, group rows, and read a bounded result through a named upstream MCP tool. |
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

Each backend declares `auth.oidc`. Set `enabled: true`, `discovery_url`, `client_id`, and a client secret reference to use client credentials for an HTTP backend. A remote command connects to the selected Relay using the channel's credentials. The examples keep OIDC disabled by default.

The backend's `transport` selects `local` or a named channel such as `relay-bridge`. ClickHouse declares its target URL independently and sends MCP calls through the bridge. Both the upstream and the channel can declare TLS and authentication settings. [Backend and Relay configuration](../../deploy/README.md#relay)

The Cloud SQL PostgreSQL, BigQuery, and ClickHouse query tools accept `columns` from manifest-defined allowlists. Grouped queries and ordered ClickHouse reads accept `order_by` and `order_direction`. Select the sort column from `columns`. The generic ClickHouse tools take a database and table. The `_platdev` tools default to `etl_dev.job_runs` and accept only the `etl_dev` database.

Keycloak imports the [test realm](deploy/keycloak/config/mcpbroker-e2e-realm.json) on startup. It issues signed client-credentials tokens for the management API and the SonarQube upstream. The authorization scenarios check the correct audience and scope, reject a token minted for an unrelated audience, and reject a valid token that lacks `broker.manage`. The [Keycloak Helm chart](deploy/keycloak/helm/Chart.yaml) accepts the same realm with `--set-file realmConfig=deploy/keycloak/config/mcpbroker-e2e-realm.json`.

## Run verification

```sh
python3 use-cases/autonomy-operations/runner.py --list
python3 use-cases/autonomy-operations/runner.py
python3 use-cases/autonomy-operations/runner.py --scenario clickhouse-settlement-job
python3 use-cases/autonomy-operations/runner.py --rounds 3 --skip-image-build --cleanup-after-run
```

Use `docker compose -f deploy/docker-compose.yaml up -d` in this directory to start the stack separately. The runner supports `--no-build` with prebuilt fixture and runtime images. Reports are generated under `reports/`. The [scenario catalog](verifier/scenarios.json) covers MCP protocol, OIDC, OpenAPI import, command permissions, artifact integrity, pipeline results, encrypted Relay offsets, and GitOps.

The runner uses the `deploy`, `init`, and `execute` lifecycle for each verifier and records step results per round. Select IDs with `-s 01,02`, repeat with `--rounds`, and remove test-owned resources with `--cleanup-after-run` or `cleanup`. Use `--skip-image-build` to reuse fixture images and `--timeout` to bound commands.

Scenario 01 deploys V1 first and confirms the parsing failure. It checks that invalid Base64 repair requests leave V1 unchanged, applies the reviewed V2 manifest through real `kubectl`, and checks recovery before deleting the fixture resource. [FlinkDeployment fixture](deploy/mcpbroker-relay-server/config/flink-deployment.yaml)

The Kubernetes workload listing, lifecycle, and stdin checks previously registered as scenarios 21, 22, and 25 run in scenario 01 against its disposable namespace.

## Live scenarios on Colima

| ID | Scenario | Verification |
| --- | --- | --- |
| 01 | Flink troubleshooting and recovery | Helm installs the Broker API, controller, ClickHouse, ClickHouse MCP, and Flink Operator. The controller provisions the MCP workloads. OpenCode requests logs through the encrypted file Relay, fetches the signed artifact, checks live Flink status, submits a Base64 V2 `FlinkDeployment`, polls the recovery, and queries ClickHouse. The verifier checks both 12-row visit windows and the recovered growth rate of `0.25`. |
| 02 | CONNECT command | The Broker sends `tools/call` over TLS through an allowlisted CONNECT tunnel directly to Relay Server. A loopback TLS terminator forwards to Relay Server's MCP listener. The verifier checks the exact output of an approved `echo` call. |
| 32 | Grafana live metrics | The controller provisions two virtual servers. Prometheus scrapes both servers and the four daemon workloads. Playwright verifies all overview curves against the data issued by Grafana, including tool success and latency quantiles. |
| 33 | Console browser preview | Python Playwright opens the live console, imports the customer OpenAPI document, checks the generated tools and deployment mode, and saves a screenshot. |

```sh
python3 use-cases/autonomy-operations/runner.py --deployer kubernetes --list
python3 use-cases/autonomy-operations/runner.py --deployer kubernetes -s 02
MCP_BROKER_E2E_IMAGE=mcpbroker:local \
MCP_BROKER_E2E_GATEWAY_CLASS=<existing-envoy-class> \
python3 use-cases/autonomy-operations/runner.py --deployer kubernetes -s 01,02,23,31,32,33 --rounds 3
```

Scenario 01 uses a disposable namespace and requires the Broker image, an existing Envoy GatewayClass, and the official images pinned in the verifier. Fetch missing images through `~/mirror-pull.sh`. The installed OpenCode image is `ghcr.io/anomalyco/opencode:2.0.0`. The OpenAI-compatible provider scripts the troubleshooting turns, including streaming tool calls, against the prompt and observed tool results. Cloud Logging and GCS mocks implement the REST operations used by the scenario. [Cloud Logging entries.list](https://docs.cloud.google.com/logging/docs/reference/v2/rest/v2/entries/list) · [Cloud Storage Objects get](https://docs.cloud.google.com/storage/docs/json_api/v1/objects/get) · [OpenAI Chat Completions](https://developers.openai.com/api/reference/resources/chat/completions/methods/create)

The OpenAI fixture matches prompts with `prompt_pattern` in [`mock-resps.json`](deploy/mock-openai-service/source/mock-resps.json). The troubleshooting prompt ends in `namespace/deployment/pod`, and the fixture checks the captured names against the verifier's runtime values. The same JSON defines diagnostic, repair, and verification turns, expected intermediate results, and retry rules. The fixture associates each tool result with the corresponding assistant call ID. The OpenCode transcript and model request counts are written under `reports/`. The Flink Relay uses a short-lived namespace-scoped service account and shares a disposable workspace with the broker workloads.

The [website growth job](deploy/mock-etl-flink/source/pom.xml) uses JDK 22 and Flink 2.2.2. Run `mvn -f deploy/mock-etl-flink/source/pom.xml package` with JDK 22 to build `website-growth-v1.jar` and `website-growth-v2.jar`. V1 fails when the ClickHouse visit count contains a thousands separator. V2 validates and normalizes the formatted count before writing growth results. The verifier stages both JARs through GCS and submits a new release through the Flink lifecycle tool.

The OpenCode Job uses ready EndpointSlice addresses for the fixture, ClickHouse MCP, and Envoy. It retains the Envoy hostname in MCP and download URLs so the Gateway routes both requests to the right virtual server.

### Grafana verification

Run `python -m pip install -r requirements.txt` and `python -m playwright install chromium`. Run `python runner.py --deployer kubernetes -s 32` from this directory. Set `MCP_BROKER_PLAYWRIGHT_CHANNEL=chrome` to use installed Google Chrome. The verifier installs the [Prometheus chart](deploy/prometheus/helm/Chart.yaml) and the [Grafana chart](deploy/grafana/helm/Chart.yaml) into its own namespace. Load the shared [dashboard](../../deploy/apm/grafana/mcpbroker-overview.json) with Grafana's `--set-file dashboard=...` Helm option.

Each registered scenario owns one `sNN_*.py` file under `verifier/infra/`, `verifier/virtualmcpserver/`, `verifier/web/`, or `verifier/otel/`. The runner executes default scenarios in numeric order. Shared release, browser, and telemetry classes live in `util/`. Compose definitions and broker startup files live under `deploy/` with the workloads that use them. Scenario 01 records the ordered OpenCode tool calls in `reports/s01-tool-calls.json`. Run scenario 33 with the same browser installation to verify and capture the console's OpenAPI preview.

Infrastructure panels show CPU, resident memory, and scrape availability per daemon pod. The virtual-server panels show replica CPU, memory and concurrency, plus tool throughput and latency by virtual server. Success-rate percentiles summarize rolling success ratios over time. Latency percentiles come from the tool-call histogram across replicas. The verifier creates successful calls and expected failures through two registered servers, then checks timestamps, labels and values returned by the rendered dashboard.
