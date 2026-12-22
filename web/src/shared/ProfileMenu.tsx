import { ChevronDown, CircleUserRound, Languages, Monitor, ShieldCheck } from 'lucide-react'
import type { ProfileMenuProps, Locale, Theme } from './contract'
import { t } from './i18n'
import './menus.css'

export default function ProfileMenu({ locale, theme, onLocale, onTheme, onAccessManagement, accessItem, sessionItem }: ProfileMenuProps) {
  return <details className="mb-profile">
    <summary><CircleUserRound size={19} />{t(locale, 'Profile')}<ChevronDown size={14} /></summary>
    <div className="mb-profile-items">
      {accessItem ?? <button type="button" onClick={onAccessManagement}><ShieldCheck size={16} />{t(locale, 'Access management')}</button>}
      <label><Languages size={16} /><span>{t(locale, 'Language')}</span>
        <select value={locale} onChange={event => onLocale(event.target.value as Locale)}>
          <option value="en_US">English</option><option value="zh_CN">简体中文</option>
        </select>
      </label>
      <label><Monitor size={16} /><span>{t(locale, 'Theme')}</span>
        <select value={theme} onChange={event => onTheme(event.target.value as Theme)}>
          <option value="light">{t(locale, 'Light')}</option><option value="dark">{t(locale, 'Dark')}</option>
          <option value="system">{t(locale, 'System')}</option>
        </select>
      </label>
      {sessionItem}
    </div>
  </details>
}
