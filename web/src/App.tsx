import { Suspense, useCallback, useEffect, useMemo, useState } from 'react'
import { Network } from 'lucide-react'
import { api, type Settings } from './core/api'
import { authguard, RemoteBoundary } from './federation/authguard'
import type { Locale, Page, Theme } from './shared/contract'
import { t } from './shared/i18n'
import { useSession } from './core/oidc'
import ProfileMenu from './shared/ProfileMenu'
import SidebarMenu from './shared/SidebarMenu'
import Wizard from './features/servers/Wizard'
import ServersPage from './features/servers/ServersPage'
import { useServers } from './features/servers/useServers'

type Route = Page | 'create' | 'access'
const routes: Record<Route, string> = { dashboard: '/', servers: '/servers', create: '/servers/create', access: '/access-management' }
const currentRoute = () => (Object.keys(routes) as Route[]).find(key => routes[key] === window.location.pathname) || 'dashboard'

export default function App() {
  const [route, setRoute] = useState<Route>(currentRoute)
  const [settings, setSettings] = useState<Settings>()
  const [error, setError] = useState('')
  const [locale, setLocale] = useState<Locale>(() => localStorage.getItem('mcp-broker.locale') === 'zh_CN' ? 'zh_CN' : 'en_US')
  const [theme, setTheme] = useState<Theme>(() => {
    const saved = localStorage.getItem('mcp-broker.theme')
    return saved === 'dark' || saved === 'light' ? saved : 'system'
  })
  const [systemDark, setSystemDark] = useState(() => matchMedia('(prefers-color-scheme: dark)').matches)
  const session = useSession(settings?.oidc)
  const request = useMemo(() => api(session.user?.access_token), [session.user?.access_token])
  const authorized = Boolean(settings && (!settings.oidc.enabled || session.user))
  const servers = useServers(request, authorized)
  const label = (message: string) => t(locale, message)
  const remote = useMemo(() => authguard(settings?.authguardRemote || ''), [settings?.authguardRemote])
  const remoteProps = { authguard_locale: locale, authguard_theme: theme }

  const navigate = useCallback((route: Route) => {
    window.history.pushState(null, '', routes[route])
    setRoute(route)
  }, [])
  useEffect(() => {
    const pop = () => setRoute(currentRoute())
    const media = matchMedia('(prefers-color-scheme: dark)')
    const set = () => setSystemDark(media.matches)
    media.addEventListener('change', set)
    window.addEventListener('popstate', pop)
    return () => { media.removeEventListener('change', set); window.removeEventListener('popstate', pop) }
  }, [])
  useEffect(() => {
    document.documentElement.lang = locale === 'zh_CN' ? 'zh-CN' : 'en'
    document.documentElement.dataset.theme = theme === 'system' ? (systemDark ? 'dark' : 'light') : theme
    localStorage.setItem('mcp-broker.locale', locale)
    localStorage.setItem('mcp-broker.theme', theme)
  }, [locale, theme, systemDark])
  useEffect(() => { api()<Settings>('/config').then(setSettings).catch(error => setError(String(error))) }, [])
  const page: Page = route === 'dashboard' ? 'dashboard' : 'servers'
  const accessButton = <button onClick={() => navigate('access')}>{label('Access management')}</button>

  return <div className="shell">
    <aside className="sidebar">
      <a href="/" className="brand"><span><Network size={22} /></span><strong>MCP Broker</strong></a>
      <SidebarMenu page={page} locale={locale} onNavigate={navigate} />
    </aside>
    <div className="workspace">
      <header className="topbar">
        <div>{label(page === 'dashboard' ? 'Dashboard' : 'MCP Servers')}</div>
        <ProfileMenu locale={locale} theme={theme} onLocale={setLocale} onTheme={setTheme}
          onAccessManagement={() => navigate('access')}
          accessItem={remote && <RemoteBoundary fallback={accessButton}><Suspense fallback={accessButton}>
            <remote.Menu {...remoteProps} authguard_on_access_management={() => navigate('access')} />
          </Suspense></RemoteBoundary>}
          sessionItem={session.user && session.signOut && <button onClick={session.signOut}>{label('Sign out')}</button>} />
      </header>
      <main>
        {(error || session.error || servers.error) && <p role="alert" className="notice">{error || session.error || servers.error}</p>}
        {route === 'access' ? <section>
          <h1>{label('Access management')}</h1>
          {remote ? <RemoteBoundary fallback={<p className="notice">{label('AuthGuard is unavailable')}</p>}>
            <Suspense fallback={<p role="status">{label('Loading…')}</p>}>
              <remote.Access {...remoteProps} authguard_on_return={() => navigate('servers')} />
            </Suspense>
          </RemoteBoundary> : <p>{label('AuthGuard remote is not configured')}</p>}
        </section> : !settings || !session.ready ? <p role="status">{label('Loading…')}</p> : !authorized ? <section className="panel sign-in">
          <h1>{label('Sign in')}</h1>
          {session.signIn ? <button className="button primary" onClick={session.signIn}>OIDC {label('Sign in')}</button> : <p className="notice">OIDC client_id is required.</p>}
        </section> : route === 'create' ? <Wizard locale={locale} settings={settings} request={request}
          onClose={() => navigate('servers')} onCreated={() => { navigate('servers'); void servers.refresh() }} />
        : <ServersPage page={page} model={servers} locale={locale}
          onCreate={() => navigate('create')} />}
      </main>
    </div>
  </div>
}
