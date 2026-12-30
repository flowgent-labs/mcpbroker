import { Activity, Boxes, LayoutDashboard, Radio, Server, ShieldCheck } from 'lucide-react'
import { pageTitle, type Page, type SidebarMenuProps } from './contract'
import { t } from './i18n'
import './menus.css'

const groups = [
  { name: 'MCP Servers', icon: Server, pages: ['servers', 'native-tools', 'virtual-tools', 'backends', 'secrets'] },
  { name: 'Deployments', icon: Boxes, pages: ['workloads', 'history'] },
  { name: 'Relay', icon: Radio, pages: ['transports', 'queue', 'nodes'] },
  { name: 'Observability', icon: Activity, pages: ['traces', 'metrics', 'alerts'] },
] as const

export default function SidebarMenu({ page, locale, onNavigate, onAccessManagement }: SidebarMenuProps & { onAccessManagement?: () => void }) {
  const label = (value: string) => t(locale, value)
  const button = (value: Page, text: string) =>
    <button type="button" aria-current={page === value ? 'page' : undefined}
      onClick={() => onNavigate(value)}>{label(text)}</button>
  return <nav aria-label={label('Management')}>
    <ul className="mb-sidebar-menu">
      <li><button type="button" aria-current={page === 'dashboard' ? 'page' : undefined} onClick={() => onNavigate('dashboard')}>
        <LayoutDashboard size={17} />{label('Dashboard')}
      </button></li>
      {groups.map(({ name, icon: Icon, pages }) => <li key={name} className="mb-menu-group">
        <button type="button" onClick={() => onNavigate(pages[0])}><Icon size={17} />{label(name)}</button>
        <ul className="mb-menu-children" aria-label={label(name)}>
          {pages.map(value => <li key={value}>{button(value, pageTitle[value])}</li>)}
        </ul>
      </li>)}
      {onAccessManagement && <li><button type="button" onClick={onAccessManagement}>
        <ShieldCheck size={17} />{label('Access management')}
      </button></li>}
    </ul>
  </nav>
}
