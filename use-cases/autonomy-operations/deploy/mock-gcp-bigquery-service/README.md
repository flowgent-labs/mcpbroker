# BigQuery REST v2 fixture

The service mirrors the BigQuery wire format for the query-job methods used by MCPBroker.

| Method | Path |
| --- | --- |
| `jobs.query` | `POST /bigquery/v2/projects/{projectId}/queries` |
| `jobs.getQueryResults` | `GET /bigquery/v2/projects/{projectId}/queries/{jobId}` |
| `jobs.get` | `GET /bigquery/v2/projects/{projectId}/jobs/{jobId}` |

The fixture preserves the distinct resource kinds, numeric strings for BigQuery counters, named and numeric job creation modes, `jobReference`, location, result schema, `f/v` cells, nested and repeated values, pagination, and Google API error envelopes. Both omitted and empty SDK page tokens request the first page. A poll with `maxResults=0` returns metadata without rows. [jobs.query](https://docs.cloud.google.com/bigquery/docs/reference/rest/v2/jobs/query) · [jobs.getQueryResults](https://docs.cloud.google.com/bigquery/docs/reference/rest/v2/jobs/getQueryResults) · [jobs.get](https://docs.cloud.google.com/bigquery/docs/reference/rest/v2/jobs/get)

The fixture runs deterministic SELECT queries against a 40-row `e2e_autonomy_operations_bigquery.e2e_autonomy_operations_bigquery_events` table. It supports projections, equality with literal or named scalar parameters, sorting, limits, and `COUNT(*)`. The SQL engine, IAM administration, storage APIs, and billing behavior are outside the fixture's scope. Set `MOCK_BIGQUERY_PENDING=true` to exercise polling and `MOCK_BIGQUERY_TOKEN` to require a fixture bearer token.

Run the wire-contract tests from the repository root.

```sh
python3 -m unittest discover -s use-cases/autonomy-operations/deploy/mock-gcp-bigquery-service/source -p server_test.py
```

Scenario 36 installs the mock in an isolated Colima namespace. It drives the feature-enabled Broker through MCP, checks the SQL ACL before submission, and verifies that the BigQuery SDK polls and reads every result page.

```sh
cargo build --locked --features db-bigquery
python3 use-cases/autonomy-operations/runner.py --deployer kubernetes --scenario 36 --skip-clean
```
