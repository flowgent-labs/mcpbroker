# MCP Broker console

The console runs independently at the root of the API origin. For development, run `npm ci` and `npm run dev` in this directory. Vite proxies `/api` to `MCP_BROKER_API_TARGET`, which defaults to `http://127.0.0.1:8081`. The API serves the output of `npm run build` from `broker.web_root`.

## Source layout

- **core/** provides the management API client and OIDC session.
- **features/servers/** owns server listing, manifest editing and the creation wizard.
- **features/operations/** owns catalog, deployment and Relay record views.
- **features/observability/** owns dashboard charts, metric views and trace search.
- **shared/** contains navigation components, translations and styles.
- **federation/** adapts the shared components for remote consumers and loads the AuthGuard remote.

## Module Federation contract

| Field | Value |
| --- | --- |
| Remote name | `mcpbroker` |
| Entry | `/assets/mcpbroker-remoteEntry.js` |
| Sidebar | `mcpbroker/SidebarMenu`, default React component |
| Profile | `mcpbroker/ProfileMenu`, default React component |
| Shared singletons | `react`, `react-dom`, `react/jsx-runtime` |

The sidebar accepts `page`, `locale`, and `onNavigate(page)`. It emits page IDs for the dashboard, catalog, deployments, Relay and observability. The profile accepts `locale`, `theme`, and callbacks for language, theme, and access management. Its optional `accessItem` slot takes a configured AuthGuard menu item. Both components manage their own presentation and take the host's navigation or settings through props. See [the TypeScript contract](src/shared/contract.ts).

The standalone profile has local Theme and Language controls. Enable `authguard.integration.enabled` in Helm to use AuthGuard Hosted Login and the lazy same-origin ESM remote at `/auth/assets/authguard-remoteEntry.js`. The profile then renders Theme, Languages and Access Management in that order. Access Management keeps the MCPBroker header and mounts only the AuthGuard management sidebar and pages. The return action restores the prior MCPBroker route. During Vite development, `MCP_BROKER_AUTHGUARD_TARGET` proxies the AuthGuard paths through the development origin. [Helm and IAM setup](../deploy/helm/mcpbroker/README.md#authguard-integration)

Select a virtual server to view its applied and desired YAML. Inventory pages link to that editor, and the workload page supports operator actions for console-managed deployments. Dashboard, Queue Monitor, Metrics, Traces and Alerts read through the authenticated management API. Use the deployment guide to configure the optional Prometheus, Jaeger and Alertmanager endpoints.
