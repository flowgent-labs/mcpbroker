import type { ReactNode } from 'react'

export const locales = { en_US: 'EN', zh_CN: '中', zh_TW: '繁', ja_JP: '日語', ko_KR: '한글', de_DE: 'DE', fr_FR: 'FR' } as const
export type Locale = keyof typeof locales
export type Theme = 'light' | 'dark' | 'system'
export const pageTitle = {
  dashboard: 'Dashboard', servers: 'Virtual MCP Servers', 'native-tools': 'Native Tools', 'virtual-tools': 'Virtual Tools', backends: 'Backends', secrets: 'Secrets',
  workloads: 'Workloads', history: 'Deploy History', transports: 'Transports', queue: 'Queue Monitor', nodes: 'Relay Nodes',
  traces: 'Traces', metrics: 'Metrics', alerts: 'Alerts',
} as const
export type Page = keyof typeof pageTitle

export interface SidebarMenuProps {
  page: Page
  locale: Locale
  onNavigate: (page: Page) => void
}

export interface ProfileMenuProps {
  locale: Locale
  theme: Theme
  onLocale: (locale: Locale) => void
  onTheme: (theme: Theme) => void
  items?: ReactNode
  sessionItem?: ReactNode
}
