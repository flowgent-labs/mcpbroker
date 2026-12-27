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

export function openHostedLogin() {
  const path = window.location.pathname + window.location.search
  window.location.assign('/auth/login?' + new URLSearchParams({ return_to: path }))
}

export function useHostedSession(enabled: boolean) {
  const [signedIn, setSignedIn] = useState(false)
  const [ready, setReady] = useState(false)
  const [error, setError] = useState('')

  useEffect(() => {
    if (!enabled) return
    const abort = new AbortController()
    fetch('/auth/session', { credentials: 'same-origin', cache: 'no-store', signal: abort.signal })
      .then(async response => {
        if (response.status === 401 || response.status === 403) return false
        if (!response.ok) throw new Error('AuthGuard session is unavailable')
        return Boolean((await response.json()).principal)
      })
      .then(authenticated => {
        if (abort.signal.aborted) return
        setSignedIn(authenticated)
        if (!authenticated) openHostedLogin()
      })
      .catch(error => { if (!abort.signal.aborted) setError(String(error)) })
      .finally(() => { if (!abort.signal.aborted) setReady(true) })
    return () => abort.abort()
  }, [enabled])

  async function signOut() {
    setError('')
    try {
      const response = await fetch('/auth/logout', { method: 'POST', credentials: 'same-origin' })
      if (!response.ok) throw new Error('AuthGuard sign-out failed')
      setSignedIn(false)
      window.location.assign('/auth/login?return_to=%2F')
    } catch (error) { setError(String(error)) }
  }

  return { ready, signedIn, error, signIn: openHostedLogin, signOut }
}
