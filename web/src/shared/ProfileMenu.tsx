import { useEffect, useRef, useState } from 'react'
import { ChevronDown, CircleUserRound, Languages, Monitor } from 'lucide-react'
import { locales, type ProfileMenuProps } from './contract'
import { t } from './i18n'
import './menus.css'

export default function ProfileMenu({ locale, theme, onLocale, onTheme, items, sessionItem }: ProfileMenuProps) {
  const [open, setOpen] = useState(false)
  const root = useRef<HTMLDetailsElement>(null)
  const trigger = useRef<HTMLElement>(null)
  useEffect(() => {
    if (!open) return
    const close = (event: PointerEvent) => {
      if (root.current && !event.composedPath().includes(root.current)) root.current.open = false
    }
    const escape = (event: KeyboardEvent) => {
      if (event.key === 'Escape' && root.current?.open) {
        root.current.open = false
        trigger.current?.focus()
      }
    }
    document.addEventListener('pointerdown', close)
    document.addEventListener('keydown', escape)
    return () => { document.removeEventListener('pointerdown', close); document.removeEventListener('keydown', escape) }
  }, [open])
  return <details ref={root} className="mb-profile" onToggle={event => setOpen(event.currentTarget.open)}>
    <summary ref={trigger}><CircleUserRound size={19} />{t(locale, 'Profile')}<ChevronDown size={14} /></summary>
    {open && <div className="mb-profile-items">
      {items ?? <>
        <div className="mb-preference">
          <span><Monitor size={16} />{t(locale, 'Theme')}</span>
          <div role="group" aria-label={t(locale, 'Theme')}>
            {(['light', 'dark', 'system'] as const).map(choice =>
              <button key={choice} type="button" aria-pressed={choice === theme} onClick={() => onTheme(choice)}>
                {t(locale, choice[0].toUpperCase() + choice.slice(1))}
              </button>)}
          </div>
        </div>
        <div className="mb-preference">
          <span><Languages size={16} />{t(locale, 'Language')}</span>
          <div role="group" aria-label={t(locale, 'Language')}>
            {Object.entries(locales).map(([choice, name]) => {
              const value = choice as keyof typeof locales
              return <button key={value} type="button" aria-pressed={value === locale} onClick={() => onLocale(value)}>{name}</button>
            })}
          </div>
        </div>
      </>}
      {sessionItem}
    </div>}
  </details>
}
