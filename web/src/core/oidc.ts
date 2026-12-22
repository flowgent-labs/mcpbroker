import { useEffect, useMemo, useState } from 'react'
import { UserManager, WebStorageStateStore, type User } from 'oidc-client-ts'
import type { Oidc } from './api'

export function useSession(oidc?: Oidc) {
  const [user, setUser] = useState<User | null>(null)
  const [ready, setReady] = useState(false)
  const [error, setError] = useState('')
  const manager = useMemo(() => {
    if (!oidc?.enabled || !oidc.client_id || !oidc.discovery_url) return null
    return new UserManager({
      authority: oidc.discovery_url.replace(/\/\.well-known\/openid-configuration\/?$/, ''),
      metadataUrl: oidc.discovery_url,
      client_id: oidc.client_id,
      redirect_uri: `${window.location.origin}/oidc/callback`,
      response_type: 'code',
      scope: oidc.scopes || 'openid profile',
      userStore: new WebStorageStateStore({ store: window.sessionStorage }),
      automaticSilentRenew: false,
      loadUserInfo: false,
    })
  }, [oidc])
  useEffect(() => {
    if (!manager) { setReady(true); return }
    const expired = () => setUser(null)
    manager.events.addAccessTokenExpired(expired)
    const callback = window.location.pathname === '/oidc/callback'
    const operation = callback ? manager.signinRedirectCallback() : manager.getUser()
    operation.then(value => {
      setUser(value && !value.expired ? value : null)
      if (callback) window.location.replace('/servers')
    }).catch(error => setError(String(error))).finally(() => setReady(true))
    return () => manager.events.removeAccessTokenExpired(expired)
  }, [manager])
  return {
    ready, user, error,
    signIn: manager ? () => { manager.signinRedirect().catch(error => setError(String(error))) } : undefined,
    signOut: manager ? () => { manager.removeUser().then(() => setUser(null)).catch(error => setError(String(error))) } : undefined,
  }
}
