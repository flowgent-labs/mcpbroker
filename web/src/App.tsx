import { Suspense, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { ChevronRight, Menu, Network, X } from 'lucide-react'
import { api, type Settings } from './core/api'
import { authguard, RemoteBoundary } from './federation/authguard'
import { locales, pageTitle, type Locale, type Page, type Theme } from './shared/contract'
import { t } from './shared/i18n'
import { openHostedLogin, useHostedSession, useSession } from './core/oidc'
import ProfileMenu from './shared/ProfileMenu'
import SidebarMenu from './shared/SidebarMenu'
import DataState from './shared/DataState'
import Wizard from './features/servers/Wizard'
import ServersPage from './features/servers/ServersPage'
import { useServers } from './features/servers/useServers'
import ManifestPage from './features/servers/ManifestPage'
import SecretsPage from './features/servers/SecretsPage'
import Collections from './features/operations/Collections'
import Dashboard from './features/observability/Dashboard'
import MetricsPage from './features/observability/MetricsPage'
import TracesPage from './features/observability/TracesPage'

type Route = Page | 'create' | 'access' | 'profile' | 'detail'
const routes: Record<Exclude<Route, 'detail'>, string> = {
  dashboard: '/', servers: '/servers', create: '/servers/create', access: '/access-management', profile: '/profile',
  'native-tools': '/console/native-tools', 'virtual-tools': '/console/virtual-tools', backends: '/console/backends',
  secrets: '/console/secrets',
  workloads: '/console/workloads', history: '/console/deploy-history', transports: '/console/transports',
  queue: '/console/queue', nodes: '/console/relay-nodes', traces: '/console/traces', metrics: '/console/metrics', alerts: '/console/alerts',
}
const currentRoute = (path: string): Route => (Object.keys(routes) as Array<keyof typeof routes>).find(key => routes[key] === path)
  ?? (/^\/servers\/[a-z0-9-]+$/.test(path) ? 'detail' : 'dashboard')

export default function App() {
  const [path, setPath] = useState(() => window.location.pathname)
  const route = currentRoute(path)
  const [settings, setSettings] = useState<Settings>()
  const [error, setError] = useState('')
  const [navigationOpen, setNavigationOpen] = useState(false)
  const [locale, setLocale] = useState<Locale>(() => {
    const saved = localStorage.getItem('mcpbroker.locale')
    return saved && Object.hasOwn(locales, saved) ? saved as Locale : 'en_US'
  })
  const [theme, setTheme] = useState<Theme>(() => {
    const saved = localStorage.getItem('mcpbroker.theme')
    return saved === 'dark' || saved === 'light' ? saved : 'system'
  })
  const [systemDark, setSystemDark] = useState(() => matchMedia('(prefers-color-scheme: dark)').matches)
  const integration = settings?.authguardIntegration === true
  const hosted = integration && settings?.authguardBrowserSession === true
  const session = useSession(hosted ? undefined : settings?.oidc)
  const hostedSession = useHostedSession(hosted)
  const auth = hosted ? hostedSession : session
  const authorized = Boolean(settings && (hosted ? hostedSession.signedIn : !settings.oidc.enabled || session.user))
  const request = useMemo(() => api(session.user?.access_token, hosted ? openHostedLogin : undefined), [hosted, session.user?.access_token])
  const servers = useServers(request, authorized)
  const label = (message: string) => t(locale, message)
  const remote = useMemo(() => integration ? authguard(settings?.authguardRemote || '') : undefined, [integration, settings?.authguardRemote])
  const remoteProps = { authguard_locale: locale, authguard_theme: theme }

  const previousWorkspace = useRef('/servers')
  const navigate = useCallback((next: Exclude<Route, 'detail'>) => {
    if ((next === 'access' || next === 'profile') && path !== routes.access && path !== routes.profile) {
      previousWorkspace.current = path
    }
    window.history.pushState(null, '', routes[next])
    setPath(routes[next])
    setNavigationOpen(false)
  }, [path])
  const returnToWorkspace = () => {
    window.history.pushState(null, '', previousWorkspace.current)
    setPath(previousWorkspace.current)
  }
  const openServer = useCallback((name: string) => {
    const url = '/servers/' + encodeURIComponent(name)
    window.history.pushState(null, '', url)
    setPath(url)
  }, [])
  useEffect(() => {
    const pop = () => setPath(window.location.pathname)
    const media = matchMedia('(prefers-color-scheme: dark)')
    const set = () => setSystemDark(media.matches)
    media.addEventListener('change', set)
    window.addEventListener('popstate', pop)
    return () => { media.removeEventListener('change', set); window.removeEventListener('popstate', pop) }
  }, [])
  useEffect(() => {
    document.documentElement.lang = locale.replace('_', '-')
    document.documentElement.dataset.theme = theme === 'system' ? (systemDark ? 'dark' : 'light') : theme
    localStorage.setItem('mcpbroker.locale', locale)
    localStorage.setItem('mcpbroker.theme', theme)
  }, [locale, theme, systemDark])
  useEffect(() => { api()<Settings>('/config').then(setSettings).catch(error => setError(String(error))) }, [])
  const iamPage = route === 'access' || route === 'profile'
  const page: Page = iamPage || route === 'detail' || route === 'create' ? 'servers' : route
  const accessMode = route === 'access' && integration && authorized
  const AuthGuardPage = route === 'profile' ? remote?.Profile : remote?.Access
  const unavailable = <p role="status">{label('AuthGuard is unavailable')}</p>
  const loading = <DataState state="loading">{label('Loading…')}</DataState>
  const menuItems = integration && (remote ? <>
    <RemoteBoundary fallback={unavailable}><Suspense fallback={loading}>
      <remote.Theme {...remoteProps} authguard_on_theme_change={setTheme} />
    </Suspense></RemoteBoundary>
    <RemoteBoundary fallback={unavailable}><Suspense fallback={loading}>
      <remote.Language {...remoteProps} authguard_on_locale_change={setLocale} />
    </Suspense></RemoteBoundary>
    <RemoteBoundary fallback={unavailable}><Suspense fallback={loading}>
      <remote.Menu {...remoteProps} authguard_disabled={!authorized} authguard_on_access_management={() => navigate('access')} />
    </Suspense></RemoteBoundary>
    <RemoteBoundary fallback={unavailable}><Suspense fallback={loading}>
      <remote.ProfileMenu {...remoteProps} authguard_disabled={!authorized} authguard_on_profile={() => navigate('profile')} />
    </Suspense></RemoteBoundary>
  </> : unavailable)

  return <div className={'shell' + (accessMode ? ' access-shell' : '')}>
    {!accessMode && <aside className="sidebar" id="console-navigation" data-open={navigationOpen}
      onKeyDown={event => { if (event.key === 'Escape') setNavigationOpen(false) }}>
      <div className="sidebar-header">
        <a href="/" className="brand"><span><Network size={20} aria-hidden="true" /></span><strong>MCPBroker</strong></a>
        <button className="navigation-toggle" type="button" aria-expanded={navigationOpen} aria-controls="console-navigation"
          aria-label={navigationOpen ? 'Close navigation' : 'Open navigation'} onClick={() => setNavigationOpen(open => !open)}>
          {navigationOpen ? <X size={20} /> : <Menu size={20} />}
        </button>
      </div>
      <SidebarMenu page={page} locale={locale} onNavigate={navigate}
        onAccessManagement={integration && authorized ? () => navigate('access') : undefined} />
    </aside>}
    <div className="workspace">
      <header className="topbar">
        <div className="topbar-location">
          {!accessMode && <><button className="link-button" onClick={() => navigate('dashboard')}>Console</button><ChevronRight size={14} aria-hidden="true" /></>}
          <span>{label(accessMode ? 'Access management' : route === 'profile' && integration ? 'Profile' : pageTitle[page])}</span>
        </div>
        <ProfileMenu key={path} locale={locale} theme={theme} onLocale={setLocale} onTheme={setTheme}
          items={menuItems || undefined}
          sessionItem={authorized && auth.signOut && <button onClick={auth.signOut}>{label('Sign out')}</button>} />
      </header>
      <main>
        {(error || auth.error || servers.error) && <p role="alert" className="notice">{error || auth.error || servers.error}</p>}
        {!settings || !auth.ready ? (error ? null : loading) : !authorized ? <section className="panel sign-in">
          <h1>{label('Sign in')}</h1>
          {auth.signIn ? <button className="button primary" onClick={auth.signIn}>{label('Sign in')}</button> : <p className="notice">OIDC client_id is required.</p>}
        </section> : iamPage ? <section>
          {integration && AuthGuardPage ? <RemoteBoundary fallback={<>{unavailable}<button className="button" onClick={returnToWorkspace}>{label('Back')}</button></>}>
            <Suspense fallback={loading}>
              <AuthGuardPage {...remoteProps} authguard_access_token={session.user?.access_token} authguard_on_return={returnToWorkspace} />
            </Suspense>
          </RemoteBoundary> : <><h1>{label('MCP Servers')}</h1><button className="button" onClick={() => navigate('servers')}>{label('Back')}</button></>}
        </section> : route === 'create' ? <Wizard locale={locale} settings={settings} request={request}
          onClose={() => navigate('servers')} onCreated={() => { navigate('servers'); void servers.refresh() }} />
        : route === 'detail' ? <ManifestPage key={path} name={path.slice('/servers/'.length)} request={request} onBack={() => navigate('servers')} />
        : route === 'servers' ? <ServersPage model={servers} locale={locale} onCreate={() => navigate('create')} onOpen={openServer} />
        : route === 'secrets' ? <SecretsPage request={request} locale={locale} />
        : route === 'dashboard' ? <Dashboard request={request} locale={locale} />
        : route === 'traces' ? <TracesPage request={request} />
        : route === 'metrics' || route === 'queue' ? <MetricsPage key={route} request={request} queueOnly={route === 'queue'} />
        : <Collections key={page} page={page} request={request} openServer={openServer} />}
      </main>
    </div>
  </div>
}
