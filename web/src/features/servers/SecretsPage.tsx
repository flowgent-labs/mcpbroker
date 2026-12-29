import { useEffect, useState, type FormEvent } from 'react'
import type { RequestApi } from '../../core/api'
import type { Locale } from '../../shared/contract'
import { t } from '../../shared/i18n'

type Secret = { name: string; status: string }
type Entry = { id: number; key: string; value: string }

export default function SecretsPage({ request, locale }: { request: RequestApi; locale: Locale }) {
  const label = (text: string) => t(locale, text)
  const [secrets, setSecrets] = useState<Secret[]>([])
  const [name, setName] = useState('')
  const [entries, setEntries] = useState<Entry[]>([{ id: 0, key: '', value: '' }])
  const [nextId, setNextId] = useState(1)
  const [error, setError] = useState('')
  const [saving, setSaving] = useState(false)

  useEffect(() => {
    let active = true
    request<Secret[]>('/secrets').then(
      items => { if (active) setSecrets(items) },
      problem => { if (active) setError(String(problem.message || problem)) },
    )
    return () => { active = false }
  }, [request])

  function change(id: number, field: 'key' | 'value', value: string) {
    setEntries(items => items.map(item => item.id === id ? { ...item, [field]: value } : item))
  }

  async function create(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    setError('')
    setSaving(true)
    try {
      const values = Object.fromEntries(entries.map(entry => [entry.key, entry.value]))
      if (Object.keys(values).length !== entries.length) throw new Error(label('Environment variable names must be unique'))
      await request('/secrets', { method: 'POST', body: JSON.stringify({ name, values }) })
      setName('')
      setEntries([{ id: 0, key: '', value: '' }])
      setSecrets(await request<Secret[]>('/secrets'))
    } catch (problem) {
      setError(problem instanceof Error ? problem.message : String(problem))
    } finally {
      setSaving(false)
    }
  }

  return <section>
    <h1>{label('Secrets')}</h1>
    <form className="panel wizard-form" onSubmit={create}>
      <h2>{label('Create secret')}</h2>
      <label>{label('Secret name')}<input required maxLength={63} pattern="[a-z0-9](?:[a-z0-9\x2d]*[a-z0-9])?"
        value={name} onChange={event => setName(event.target.value)} /></label>
      <fieldset disabled={saving}>
        <legend>{label('Environment variables')}</legend>
        {entries.map(entry => <div className="fields" key={entry.id}>
          <label>{label('Variable name')}<input required maxLength={128} pattern="[A-Z_][A-Z0-9_]*"
            value={entry.key} onChange={event => change(entry.id, 'key', event.target.value)} /></label>
          <label>{label('Value')}<input type="password" autoComplete="new-password"
            value={entry.value} onChange={event => change(entry.id, 'value', event.target.value)} /></label>
          {entries.length > 1 && <button className="button" type="button"
            onClick={() => setEntries(items => items.filter(item => item.id !== entry.id))}>{label('Remove')}</button>}
        </div>)}
        <button className="button" type="button" disabled={entries.length >= 256} onClick={() => {
          setEntries(items => [...items, { id: nextId, key: '', value: '' }])
          setNextId(id => id + 1)
        }}>{label('Add variable')}</button>
      </fieldset>
      {error && <p role="alert" className="notice">{error}</p>}
      <button className="button primary" disabled={saving}>{label('Create')}</button>
    </form>
    {secrets.length > 0 && <div className="panel"><table>
      <thead><tr><th>{label('Name')}</th><th>{label('Status')}</th></tr></thead>
      <tbody>{secrets.map(secret => <tr key={secret.name}><td>{secret.name}</td><td>{label(secret.status)}</td></tr>)}</tbody>
    </table></div>}
  </section>
}
