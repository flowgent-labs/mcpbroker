# Bash, jq, and yq patterns for MCPBroker

Translate each operation into a pipeline step and carry structured values through step references. Use the [shared examples](../SKILL.md#shared-examples) for complete manifests.

## Native calls and direct HTTP

A sequence of API requests that extracts an ID and uses it in the next request maps to chained `call` steps:

```yaml
- id: app
  kind: call
  spec:
    backendRef: sonatype-iq
    tool: get_application
    parse: json
    args: {applicationId: $input.applicationId}
- id: details
  kind: call
  spec:
    backendRef: sonatype-iq
    tool: get_application_details
    parse: json
    args: {internalAppId: $app.id}
- id: done
  kind: return
  spec: {from: $details}
```

When the manifest has a named HTTP backend, refer to it from `spec.backendRef`. Configure credentials in the backend's `auth` block.

```yaml
- id: fetch
  kind: call
  spec:
    backendRef: sonatype-iq
    method: GET
    path: /api/v2/components
    query: {applicationId: $input.applicationId}
    parse: json
- id: done
  kind: return
  spec: {from: $fetch.body}
```

HTTP replies contain `body` and `headers`. A single header value is a string and repeated values form an array. JSON bodies parse automatically. Set `parse: json` to require a valid JSON response. A non-success status fails the step.

## Iterate, enrich, and collect

Set `forEach` on the action to run it for each element of an array. Read an HTTP response array from `$fetch.body.items` or a native response array from `$app.items`. The optional `select` expression can combine the item with the action result.

```yaml
- id: enrich
  forEach:
    in: $app.items
    as: item
    concurrency: 4
    preserveOrder: true
    result: details
    select:
      from: $item
      vars: {detail: $details}
      expr: '. + {detail: $detail}'
  kind: call
  spec:
    backendRef: sonatype-iq
    tool: get_item_detail
    args: {id: $item.id}
    parse: json
- id: done
  kind: return
  spec: {from: $enrich}
```

## Transform and validate

Put a jq transformation in `spec.expr` on a `jq` or `return` step. Use `spec.from` for the expression input and `spec.vars` for other data sources. Translate yq-style field extraction and projection to jq expressions over parsed values.

| Operation | jq expression |
| --- | --- |
| Filter by a typed value | `[.[] \| select(.policyThreatLevel >= $min)]` |
| Project and rename fields | `[.[] \| {display_name: .displayName, url: .packageUrl}]` |
| Remove unused fields | `del(.internal, ._links)` |
| Pick a matching result or default | `([.reports[] \| select(.scanId == $scanId) \| .stage][0] // null)` |
| Construct a summary | `{app: $app, items: ., count: length}` |
| Apply a conditional | `if .count > 0 then .components else [] end` |

Use `require` on a top-level step when its result must be present before continuing.

```yaml
- id: applicationId
  kind: jq
  spec:
    from: $policy
    expr: .application.id
  require:
    nonEmpty: true
    message: Cannot find application id in policy response.
```

## Commands and MCP tools

Convert a script's supported CLI invocation to a `command` step with fixed command and argv structure under `spec.invoke`. Move data processing to subsequent jq steps. The [Cloud Logging manifest](../resources/manifests/virtualmcpserver/gcp-log-query.v1.virtualmcpserver.yaml) builds a single filter argument from structured inputs. The [Cloud Storage manifest](../resources/manifests/virtualmcpserver/gcp-storage.v1.virtualmcpserver.yaml) builds an exact object URI and returns file artifacts.

Convert an existing MCP tool call to a `call` step with explicit `vars`. Use `tunnelRef: local` for a direct MCP connection or a named relay channel to forward the namespaced call. The [ClickHouse manifest](../resources/manifests/virtualmcpserver/clickhouse-api-query-file-relay.v1.virtualmcpserver.yaml) builds a bounded query, passes it to `run_query`, and projects its result.
