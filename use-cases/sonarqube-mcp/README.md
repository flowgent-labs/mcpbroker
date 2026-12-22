# SonarQube MCP

The local manifest verifies native query/path inputs, upstream client-credentials OIDC, and the original SonarQube composition pattern. An HTTP node queries issues, jq selects entries, and foreach calls the hidden native snippet tool and emits each result. The online case previews Swagger 2, creates a workload from OpenAPI 3 through the signed management API, calls the deployed native tool, and deletes the workload.

```sh
python3 use-cases/runner.py --case sonarqube-mcp
```

The fixture provides deterministic SonarQube responses and an ephemeral OIDC signing key. [Scenarios](verifier/scenarios.json)
