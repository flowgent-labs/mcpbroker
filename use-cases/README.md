# End-to-end use cases

[Autonomy operations](autonomy-operations) brings MCP servers together to diagnose settlement and ETL failures across ClickHouse, Kubernetes, Flink, GCP and release tooling.

## Run verification

The case owns one Compose project, a shared encrypted Relay volume, and a scenario catalog under `verifier/`. Each deployment has its own directory under `deploy/`. Mock services follow `mock<N>-<role>-service`. Shared verification helpers live in `use-cases/autonomy-operations/util/`.

```sh
python3 use-cases/autonomy-operations/runner.py --list
python3 use-cases/autonomy-operations/runner.py
python3 use-cases/autonomy-operations/runner.py --scenario console-artifacts
```

The `runtime` build compiles the Rust binary and the locked Web bundle. The `fixtures` target adds Python and OpenSSL for the mocks, verifier, and fixture commands. Configure mirrors with `MCP_BROKER_RUST_IMAGE`, `MCP_BROKER_NODE_IMAGE`, and `MCP_BROKER_RUNTIME_IMAGE`. Set `MCP_BROKER_IMAGE` and `MCP_BROKER_FIXTURE_IMAGE` and pass `--no-build` to reuse both tagged artifacts. Open `reports/summary.md` in the case directory for the latest run. Each dated run contains scenario reports and artifacts in `evidence/sNN/`.

### Kubernetes GitOps lifecycle

The Kubernetes scenario starts the local API and controller, creates a disposable namespace on the existing Colima Kubernetes context, and applies a real `VirtualMCPServer`. It verifies create, update, MCP tool calls and cleanup through the finalizer. It selects the Host deployer for the workload so an Envoy Gateway is optional for this scenario.

Install [the shared CRD](../deploy/helm/mcpbroker/crds/virtualmcpservers.mcpbroker.io.yaml) once under the `colima` context according to the [deployment guide](../deploy/README.md#kubernetes-gitops). Use the locally built binary or point `MCP_BROKER_BINARY` to a prebuilt executable.

```sh
python3 use-cases/autonomy-operations/runner.py --deployer kubernetes
```

The runner removes its Kubernetes workloads after each scenario. The GitOps verifier captures API and controller output in `evidence/s23/` within its dated run directory.

## Fixture images

[The verifier context](autonomy-operations/verifiers/context.py) defines `BaseVerifier` and the
`official_mirror_images` and `china_mirror_images` catalogs used by Compose, Helm, and CI.

`make e2e` honors an explicit `IN_CN_GFW=true` or `false` first. GitHub Actions selects the official
registry by default. Local runs without an override probe Docker Hub directly with a five-second
timeout and use Aliyun when the registry is unreachable. Run `make image-source` to see the choice.
The existing `MCPBROKER_E2E_IMAGE_REGION` setting still selects a region when `IN_CN_GFW` is unset
outside GitHub Actions.

```sh
make image-source IN_CN_GFW=true
make e2e IN_CN_GFW=false E2E_K8S_SCENARIOS=02
python3 use-cases/autonomy-operations/verifiers/context.py --region domestic clickhouse flink-operator
```

For a one-off replacement, set `MCPBROKER_E2E_<COMPONENT>_IMAGE`, for example
`MCPBROKER_E2E_CLICKHOUSE_NATIVE_IMAGE`. Existing runtime and database overrides also work.
Kubernetes verifiers pull missing published catalog images from the selected source. Locally built
workload and fixture images are prepared by their build targets. The native ClickHouse case uses the
pinned patch version under `clickhouse-native`.
