# GCP Logging MCP

The jq node validates the time window and builds a fixed fixture Cloud Logging filter. The command node sends JSON-RPC over an encrypted mailbox. The server provisions the shared key on startup, and the proxy reads it from the VM mount. The host fixture produces a JSON artifact. A second command checks stdout and stderr separately as well as the merged artifact, stdout-only output, refusal of oversized stdout artifacts, and persisted mailbox offsets.

```sh
python3 use-cases/runner.py --case gcp-logging-mcp
```

The mock `gcloud` handles only the supplied fixture operations. The verifier reads artifacts through the VM-side volume. The workload-filter and artifact pipeline follows MCPFather's GCP example. [Scenarios](verifier/scenarios.json)

The same fixture also exercises the fixed BigQuery and Cloud SQL PostgreSQL queries, bounded GCS text previews and signed, byte-exact binary downloads. The mock `gcloud` verifies the query arguments without contacting GCP. The broker reads artifact files from the read-only relay volume. [GCP manifest](deploy/gcp-logging-mcp/manifest.yaml)
