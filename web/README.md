# MCP Broker console

The console runs independently at the root of the API origin. For development, run `npm ci` and `npm run dev` in this directory. Vite proxies `/api` to `MCP_BROKER_API_TARGET`, which defaults to `http://127.0.0.1:8081`. The API serves the output of `npm run build` from `server.web_root`.

## Source layout

- **core/** provides the management API client and OIDC session.
- **features/servers/** owns server listing, deployment and the creation wizard.
- **shared/** contains navigation components, translations and styles.
- **federation/** adapts the shared components for remote consumers and loads the AuthGuard remote.

## Module Federation contract

| Field | Value |
| --- | --- |
| Remote name | `mcp_broker` |
| Entry | `/assets/mcp-broker-remoteEntry.js` |
| Sidebar | `mcp_broker/SidebarMenu`, default React component |
| Profile | `mcp_broker/ProfileMenu`, default React component |
| Shared singletons | `react`, `react-dom`, `react/jsx-runtime` |

The sidebar accepts `page`, `locale`, and `onNavigate(page)`. Pages are `dashboard` and `servers`. The profile accepts `locale`, `theme`, and callbacks for language, theme, and access management. Its optional `accessItem` slot takes a configured AuthGuard menu item. Both components manage their own presentation and take the host's navigation or settings through props. See [the TypeScript contract](src/shared/contract.ts).

Set `server.authguard_remote` to an AuthGuard entry URL to enable the standalone console's Access Management menu and page. They mount `authguard/AccessManagementMenuItem` and `authguard/AccessManagement` through Module Federation. The AuthGuard gateway serves the remote assets and APIs. Route `/auth/*` and `/.well-known/authn.json` to that gateway on the console origin when using the standard AuthGuard remote build. During Vite development, set `MCP_BROKER_AUTHGUARD_TARGET` to configure the same routes. If the remote build uses absolute API URLs, configure its cross-origin resource permissions for the broker site. [Module Federation Vite guide](https://module-federation.io/integrations/build-tool/vite)
