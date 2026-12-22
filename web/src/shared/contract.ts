import type { ReactNode } from 'react'

export type Locale = 'en_US' | 'zh_CN'
export type Theme = 'light' | 'dark' | 'system'
export type Page = 'dashboard' | 'servers'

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
  onAccessManagement: () => void
  accessItem?: ReactNode
  sessionItem?: ReactNode
}
