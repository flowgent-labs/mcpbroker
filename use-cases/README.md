# End-to-end use cases

[Autonomy troubleshooting operations](autonomy-troubleshooting-operations) brings MCP servers together to diagnose settlement and ETL failures across ClickHouse, Kubernetes, Flink, GCP and release tooling.

## Run verification

The case owns one Compose project, a shared encrypted Relay volume, and a scenario catalog under `verifier/`. Each deployment has its own directory under `deploy/`. Mock services follow `mock<N>-<role>-service`. Shared verification helpers live in `use-cases/autonomy-troubleshooting-operations/util/`.

```sh
python3 use-cases/autonomy-troubleshooting-operations/runner.py --list
python3 use-cases/autonomy-troubleshooting-operations/runner.py
python3 use-cases/autonomy-troubleshooting-operations/runner.py --scenario console-artifacts
```

The `runtime` build compiles the Rust binary and the locked Web bundle. The `fixtures` target adds Python and OpenSSL for the mocks, verifier, and fixture commands. Configure mirrors with `MCP_BROKER_RUST_IMAGE`, `MCP_BROKER_NODE_IMAGE`, and `MCP_BROKER_RUNTIME_IMAGE`. Set `MCP_BROKER_IMAGE` and `MCP_BROKER_FIXTURE_IMAGE` and pass `--no-build` to reuse both tagged artifacts. The Docker verifier writes `reports/latest.json` in its case.

### Kubernetes GitOps lifecycle

The Kubernetes scenario starts the local API and controller, creates a disposable namespace on the existing Colima Kubernetes context, and applies a real `VirtualMCPServer`. It verifies create, update, MCP tool calls and cleanup through the finalizer. It selects the Host deployer for the workload so an Envoy Gateway is optional for this scenario.

Install [the shared CRD](../deploy/helm/mcpbroker/crds/virtualmcpservers.mcpbroker.io.yaml) once under the `colima` context according to the [deployment guide](../deploy/README.md#kubernetes-gitops). Use the locally built binary or point `MCP_BROKER_BINARY` to a prebuilt executable.

```sh
python3 use-cases/autonomy-troubleshooting-operations/runner.py --deployer kubernetes
```

The runner removes the namespace it creates and records results in `reports/kubernetes.json`. API and controller output is captured under `reports/gitops/` in the case directory.
