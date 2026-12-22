import * as React from 'react'
import * as ReactDOM from 'react-dom'
import * as jsxRuntime from 'react/jsx-runtime'
import { createInstance } from '@module-federation/runtime'
import type { Locale, Theme } from '../shared/contract'

type UiProps = {
  authguard_locale: Locale
  authguard_theme: Theme
}

type MenuProps = UiProps & { authguard_on_access_management: () => void }
type AccessProps = UiProps & { authguard_on_return: () => void }

const modules = new Map<string, ReturnType<typeof makeModules>>()

function makeModules(entry: string) {
  const runtime = createInstance({
    name: 'mcp_broker_authguard',
    remotes: [{ name: 'authguard', entry, type: 'module', entryGlobalName: 'authguard' }],
    shared: {
      react: { version: React.version, lib: () => React, shareConfig: { singleton: true, requiredVersion: false } },
      'react-dom': { version: React.version, lib: () => ReactDOM, shareConfig: { singleton: true, requiredVersion: false } },
      'react/jsx-runtime': { version: React.version, lib: () => jsxRuntime, shareConfig: { singleton: true, requiredVersion: false } },
    },
  })
  const load = <T,>(name: string) => React.lazy(async () => {
    const module = await runtime.loadRemote<{ default: React.ComponentType<T> }>(`authguard/${name}`)
    if (!module?.default) throw new Error('AuthGuard remote export is unavailable')
    return module
  })
  return { Menu: load<MenuProps>('AccessManagementMenuItem'), Access: load<AccessProps>('AccessManagement') }
}

export function authguard(entry: string) {
  if (!entry) return undefined
  const absolute = new URL(entry, window.location.origin).href
  let result = modules.get(absolute)
  if (!result) { result = makeModules(absolute); modules.set(absolute, result) }
  return result
}

export class RemoteBoundary extends React.Component<{ fallback: React.ReactNode; children: React.ReactNode }, { failed: boolean }> {
  state = { failed: false }
  static getDerivedStateFromError() { return { failed: true } }
  render() { return this.state.failed ? this.props.fallback : this.props.children }
}
