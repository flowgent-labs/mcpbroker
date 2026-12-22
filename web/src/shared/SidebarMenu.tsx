import { LayoutDashboard, Server } from 'lucide-react'
import type { SidebarMenuProps } from './contract'
import { t } from './i18n'
import './menus.css'

export default function SidebarMenu({ page, locale, onNavigate }: SidebarMenuProps) {
  return <nav className="mb-sidebar-menu" aria-label={t(locale, 'Dashboard')}>
    <button type="button" aria-current={page === 'dashboard' ? 'page' : undefined} onClick={() => onNavigate('dashboard')}>
      <LayoutDashboard size={17} />{t(locale, 'Dashboard')}
    </button>
    <button type="button" aria-current={page === 'servers' ? 'page' : undefined} onClick={() => onNavigate('servers')}>
      <Server size={17} />{t(locale, 'MCP Servers')}
    </button>
  </nav>
}
