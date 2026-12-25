# Docker Compose

The stack runs the management API and Web console alongside a standalone HTTPBin broker. Use the same runtime image for both roles.

```sh
docker build -f deploy/docker/Dockerfile -t mcpbroker:local .
docker compose -f deploy/docker/docker-compose.yaml up -d
```

Open the console at `http://127.0.0.1:8081/` and connect the MCP client to `http://127.0.0.1:8082/mcp`. The broker reads the bundled [HTTPBin manifest](../../etc/manifests/mcpserver/httpbin.v1.virtualmcpserver.yaml). The API volume stores SQLite at `/opt/mcpbroker/.sqlite/mcpbroker.db`. Host workloads created by the API run inside the API container and publish container-local loopback endpoints. Use the [Helm chart](../helm/mcpbroker/README.md) for dynamically provisioned endpoints that clients can reach across workloads.

The stack uses shared [runtime configuration](config/mcpbroker.yaml). Copy the relevant commented settings from [.env.example](.env.example) into a local `.env` for deployment variables, and use [mcpbroker-api.env.example](mcpbroker-api.env.example) or [mcpbroker-broker.env.example](mcpbroker-broker.env.example) for role-specific settings.

| Compose profile | Configuration |
| --- | --- |
| `envoy` | Publishes a loopback gateway at `127.0.0.1:8080`, with `/mcp` routed to the sample and the remaining paths routed to the API. Use this HTTP listener for local development. |
| `postgresql` | Requires `postgresql/tls.crt` and `postgresql/tls.key` under `MCPBROKER_TLS_DIR`, with a certificate for `postgresql`. Supply the same `MCPBROKER_STORAGE_POSTGRES_PASSWORD` in the deployment and API env files. Select the Postgres provider in the API env file. Mount the issuing CA into the API container and set `sslrootcert` in `storage.postgres.url`. |
| `redis` | Requires `redis/{ca.crt,tls.crt,tls.key}` under `MCPBROKER_TLS_DIR`, with a certificate for `redis`. Supply the same `MCPBROKER_CACHE_REDIS_PASSWORD` in the deployment and relevant role env files, select the Redis provider, and trust the issuing CA in the role containers. |
| `jaeger` | Runs an in-memory trace collector and binds its query UI at `127.0.0.1:16686`. Enable `MCPBROKER__MGMT__OTEL__ENABLED=true` in the relevant role env files to export OTLP/gRPC. |

For a Redis CA that the base image does not already trust, set `MCPBROKER_RUNTIME_TLS_CA_BASE64` in the role env file to the base64-encoded public PEM. The entrypoint appends it to the runtime trust bundle.
