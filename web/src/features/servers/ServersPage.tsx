import { ExternalLink, Plus, RefreshCw, Search, Trash2 } from 'lucide-react'
import { useState } from 'react'
import { modes } from '../../core/api'
import type { Locale } from '../../shared/contract'
import { t } from '../../shared/i18n'
import DataState from '../../shared/DataState'
import type { useServers } from './useServers'

export default function ServersPage({ model, locale, onCreate, onOpen }: {
  model: ReturnType<typeof useServers>
  locale: Locale
  onCreate: () => void
  onOpen: (name: string) => void
}) {
  const { servers, busy, error, search, setSearch, selection, setSelection, refresh, remove } = model
  const label = (message: string) => t(locale, message)
  const [page, setPage] = useState(0)
  const filtered = servers.filter(server => server.name.toLowerCase().includes(search.toLowerCase()))
  const pageSize = 25
  const last = Math.max(0, Math.ceil(filtered.length / pageSize) - 1)
  const active = Math.min(page, last)

  return <>
    <div className="heading">
      <h1>{label('Virtual MCP Servers')}</h1>
      <button className="button primary" onClick={onCreate}><Plus size={18} />{label('Create')}</button>
    </div>
    <section className="panel server-list" aria-label={label('MCP Servers')} aria-busy={busy}>
      <div className="list-toolbar">
        <label className="search">
          <Search size={17} />
          <input type="search" aria-label={label('Search by name')} placeholder={label('Search by name')}
            value={search} onChange={event => { setSearch(event.target.value); setPage(0) }} />
        </label>
        <button className="button" onClick={refresh} disabled={busy}><RefreshCw size={16} />{label('Refresh')}</button>
      </div>
      <div className="table-scroll"><table>
        <thead><tr>{['Name', 'Deployment', 'Status', 'Endpoint', 'Actions'].map(column => <th key={column}>{label(column)}</th>)}</tr></thead>
        <tbody>
          {filtered.slice(active * pageSize, (active + 1) * pageSize).map(server => <tr key={server.name}>
            <td><button className="link-button" onClick={() => onOpen(server.name)}><strong>{server.name}</strong></button>
              {server.description && <small>{server.description}</small>}</td>
            <td>{modes[server.deployment].label}</td>
            <td><span className={'status ' + server.status}>{label(server.status)}</span></td>
            <td>{server.endpoint ? <a href={server.endpoint} target="_blank" rel="noreferrer">
              <span className="endpoint-text" title={server.endpoint}>{server.endpoint}</span><ExternalLink size={13} aria-hidden="true" />
            </a> : '—'}</td>
            <td className="action-cell">{server.source === 'online' && !server.management_origin &&
              <button className="link-button danger" disabled={busy} onClick={() => setSelection(server)}>
                <Trash2 size={15} />{label('Delete')}
              </button>}
            </td>
          </tr>)}
          {filtered.length === 0 && !error && <tr>
            <td colSpan={5}><DataState state={busy ? 'loading' : 'empty'}>
              {busy ? label('Loading…') : label('No MCP servers found')}</DataState></td>
          </tr>}
        </tbody>
      </table></div>
      {last > 0 && <div className="list-toolbar" aria-label="Pagination">
        <button className="button" disabled={active === 0} onClick={() => setPage(active - 1)}>Previous</button>
        <span>{active + 1} / {last + 1}</span>
        <button className="button" disabled={active === last} onClick={() => setPage(active + 1)}>Next</button>
      </div>}
    </section>
    {selection && <div className="dialog-backdrop" onKeyDown={event => { if (event.key === 'Escape' && !busy) setSelection(null) }}>
      <section className="panel dialog" role="alertdialog" aria-modal="true" aria-labelledby="delete-title">
        <h2 id="delete-title">{label('Delete MCP server?')}</h2>
        <p>{selection.name}</p>
        <div className="wizard-actions">
          <button className="button" autoFocus disabled={busy} onClick={() => setSelection(null)}>{label('Cancel')}</button>
          <button className="button destructive" disabled={busy} onClick={remove}>{label('Delete workload')}</button>
        </div>
      </section>
    </div>}
  </>
}
