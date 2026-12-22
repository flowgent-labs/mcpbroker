import { defineConfig, loadEnv } from 'vite'
import react from '@vitejs/plugin-react'
import { federation } from '@module-federation/vite'

export default defineConfig(({ mode }) => {
  const env = loadEnv(mode, '.', '')
  return {
    plugins: [react(), federation({
      name: 'mcp_broker',
      filename: 'assets/mcp-broker-remoteEntry.js',
      exposes: {
        './SidebarMenu': './src/federation/SidebarMenu.tsx',
        './ProfileMenu': './src/federation/ProfileMenu.tsx',
      },
      shared: {
        react: { singleton: true },
        'react-dom': { singleton: true },
        'react/jsx-runtime': { singleton: true },
      },
      shareStrategy: 'loaded-first',
      dts: false,
    })],
    build: { target: 'esnext' },
    server: {
      port: 4174,
      proxy: {
        '/api': env.MCP_BROKER_API_TARGET || 'http://127.0.0.1:8081',
        ...(env.MCP_BROKER_AUTHGUARD_TARGET ? {
          '/auth': env.MCP_BROKER_AUTHGUARD_TARGET,
          '/.well-known/authn.json': env.MCP_BROKER_AUTHGUARD_TARGET,
        } : {}),
      },
    },
  }
})
