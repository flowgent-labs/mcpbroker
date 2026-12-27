export type Deployment = 'host' | 'docker' | 'k8s_envoy'

export interface Oidc {
  enabled: boolean
  discovery_url: string
  audience: string
  client_id?: string
  scopes?: string
}

export interface Performance {
  read_timeout_seconds: number
  write_timeout_seconds: number
  idle_timeout_seconds: number
  max_concurrency: number
}

export interface Settings {
  mode: 'local' | 'online'
  oidc: Oidc
  deploymentModes: Deployment[]
  authguardRemote: string
  authguardIntegration: boolean
  authguardBrowserSession: boolean
  performance: Performance
}

export interface Server {
  name: string
  description: string
  deployment: Deployment
  status: string
  source: 'local' | 'online'
  management_origin?: 'migration' | 'kubernetes' | null
  endpoint: string | null
  native_tools: number
  virtual_tools: number
}

export type RequestApi = <T>(path: string, init?: RequestInit) => Promise<T>

export function api(token?: string, onUnauthorized?: () => void): RequestApi {
  let challenged = false
  return async <T,>(path: string, init: RequestInit = {}) => {
    const headers = new Headers(init.headers)
    if (init.body && !headers.has('content-type')) headers.set('content-type', 'application/json')
    if (token) headers.set('authorization', `Bearer ${token}`)
    const response = await fetch(`/api${path}`, { ...init, headers })
    if (!response.ok) {
      if (response.status === 401 && onUnauthorized && !challenged) {
        challenged = true
        onUnauthorized()
      }
      const text = await response.text()
      let message = text
      try { message = JSON.parse(text).error || text } catch { /* The API can return plain HTTP errors. */ }
      throw new Error(message || `HTTP ${response.status}`)
    }
    return (response.status === 204 ? undefined : await response.json()) as T
  }
}

export const modes: Record<Deployment, { label: string; description: string }> = {
  host: { label: 'Host', description: 'Host process' },
  docker: { label: 'Docker', description: 'Docker container' },
  k8s_envoy: { label: 'K8S-Envoy', description: 'Kubernetes with Envoy Gateway' },
}
