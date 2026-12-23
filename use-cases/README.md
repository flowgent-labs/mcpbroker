# End-to-end use cases

| Case | Verification |
| --- | --- |
| [sonarqube-mcp](sonarqube-mcp) | OpenAPI 2 preview, OpenAPI 3 runtime import, Host deployment, upstream OIDC and pipeline aggregation |
| [gcp-logging-mcp](gcp-logging-mcp) | Time filters, relay command dispatch, stdout/stderr, artifacts and persisted offsets |
| [k8s-flink-diagnosis-mcp](k8s-flink-diagnosis-mcp) | Fixed-manifest apply/delete against a fixture, read diagnostics and rejected arguments |

## Run verification

Each Compose project owns its network and relay volume. The shared runner starts the selected services and executes the registered scenarios through the verifier container.

```sh
python3 use-cases/runner.py --list
python3 use-cases/runner.py --case sonarqube-mcp
python3 use-cases/runner.py --case sonarqube-mcp --scenario console-artifacts
```

The `runtime` build compiles the Rust binary and the locked Web bundle. The `fixtures` target adds Python and OpenSSL for the mocks, verifier, and fixture commands. Configure mirrors with `MCP_BROKER_RUST_IMAGE`, `MCP_BROKER_NODE_IMAGE`, and `MCP_BROKER_RUNTIME_IMAGE`. Set `MCP_BROKER_IMAGE` and `MCP_BROKER_FIXTURE_IMAGE` and pass `--no-build` to reuse both tagged artifacts. The Docker verifier writes `reports/latest.json` in its case.

### Kubernetes GitOps lifecycle

The Kubernetes scenario starts the local API and controller, creates a disposable namespace on the existing Colima Kubernetes context, and applies a real `VirtualMCPServer`. It verifies create, update, MCP tool calls and cleanup through the finalizer. It selects the Host deployer for the workload so an Envoy Gateway is optional for this scenario.

Install [the shared CRD](../deploy/helm/mcpbroker/crds/virtualmcpservers.mcpbroker.io.yaml) once under the `colima` context according to the [deployment guide](../deploy/README.md#kubernetes-gitops). Use the locally built binary or point `MCP_BROKER_BINARY` to a prebuilt executable.

```sh
python3 use-cases/runner.py --deployer kubernetes --case k8s-flink-diagnosis-mcp
```

The runner removes the namespace it creates and records results in `reports/kubernetes.json`. API and controller output is captured under `reports/gitops/` in the case directory.

## Migration replay

With Go, Python, PyYAML and Docker installed, build the Rust binary and the runtime image. The replay uses the local checkouts of both Go projects and runs proxies in containers with the project mounted at `/workspace`. Use `--relay-image` to select an existing local runtime image.

```sh
cargo build --locked
python3 use-cases/compare_sources.py --mcpfather ~/mcpfather --mcp-relay ~/mcp-relay
```

The replay submits identical native and pipeline calls to the generated Go server and the Rust broker. It also compares command results across Go and Rust proxy/server combinations over encrypted queue records. Session IDs and artifact paths are generated independently. The harness compares the application values and artifact bytes.

The local topology verifier runs the current Rust binary against loopback fixtures. It checks tool discovery and command execution through named Relay hops, both direct and relayed commands, and verified TLS through a two-proxy CONNECT chain.

```sh
python3 use-cases/verify_relay_topology.py
```
