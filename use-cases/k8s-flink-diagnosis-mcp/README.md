# Flink diagnosis MCP

The local broker calls a mock `kubectl` through the relay to read deployment details, operator logs, and warning events. A dedicated fixture-only rule can apply and delete the checked-in FlinkDeployment. The read rule rejects writes, and the verifier checks namespace, resource name, and manifest path restrictions.

```sh
python3 use-cases/runner.py --case k8s-flink-diagnosis-mcp
```

The fixture keeps its deployment state in the Compose volume. A real installation must supply its own approved manifest and separately scoped read and lifecycle identities. The original MCPFather lifecycle examples were disabled by default. [Scenarios](verifier/scenarios.json)

For the separate live controller scenario, use `runner.py --deployer kubernetes --case k8s-flink-diagnosis-mcp` from the repository root. [Kubernetes prerequisites](../README.md#kubernetes-gitops-lifecycle)
