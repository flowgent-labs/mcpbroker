import { Activity, Boxes, ExternalLink, Network, Plus, RefreshCw, Search, Server as ServerIcon, Trash2 } from 'lucide-react'
import { modes } from '../../core/api'
import type { Locale, Page } from '../../shared/contract'
import { t } from '../../shared/i18n'
import type { useServers } from './useServers'

export default function ServersPage({ page, model, locale, onCreate }: {
  page: Page
  model: ReturnType<typeof useServers>
  locale: Locale
  onCreate: () => void
}) {
  const { servers, busy, search, setSearch, selection, setSelection, refresh, remove } = model
  const label = (message: string) => t(locale, message)
  const filtered = servers.filter(server => server.name.toLowerCase().includes(search.toLowerCase()))

  return <>
    <div className="heading">
      <h1>{label(page === 'dashboard' ? 'Dashboard' : 'MCP Servers')}</h1>
      <button className="button primary" onClick={onCreate}><Plus size={18} />{label('Create')}</button>
    </div>
    {page === 'dashboard' && <div className="stats">
      {[
        { icon: ServerIcon, title: 'Virtual MCP servers', value: servers.length },
        { icon: Activity, title: 'Running', value: servers.filter(server => server.status === 'ready').length },
        { icon: Boxes, title: 'Native tools', value: servers.reduce((sum, server) => sum + server.native_tools, 0) },
        { icon: Network, title: 'Virtual tools', value: servers.reduce((sum, server) => sum + server.virtual_tools, 0) },
      ].map(({ icon: Icon, title, value }) => <article className="panel stat" key={title}>
        <Icon size={18} /><span>{label(title)}</span><strong>{value}</strong>
      </article>)}
    </div>}
    <section className="panel server-list" aria-label={label('MCP Servers')}>
      <div className="list-toolbar">
        <label className="search">
          <Search size={17} />
          <input type="search" aria-label={label('Search by name')} placeholder={label('Search by name')}
            value={search} onChange={event => setSearch(event.target.value)} />
        </label>
        <button className="button" onClick={refresh} disabled={busy}><RefreshCw size={16} />{label('Refresh')}</button>
      </div>
      <div className="table-scroll"><table>
        <thead><tr>{['Name', 'Deployment', 'Status', 'Endpoint', 'Actions'].map(column => <th key={column}>{label(column)}</th>)}</tr></thead>
        <tbody>
          {filtered.map(server => <tr key={server.name}>
            <td><strong>{server.name}</strong>{server.description && <small>{server.description}</small>}</td>
            <td>{modes[server.deployment].label}</td>
            <td><span className={'status ' + server.status}>{label(server.status)}</span></td>
            <td>{server.endpoint ? <a href={server.endpoint} target="_blank" rel="noreferrer">
              {server.endpoint}<ExternalLink size={14} />
            </a> : '—'}</td>
            <td>{server.source === 'online' && !server.management_origin &&
              <button className="link-button danger" disabled={busy} onClick={() => setSelection(server)}>
                <Trash2 size={15} />{label('Delete')}
              </button>}
            </td>
          </tr>)}
          {filtered.length === 0 && <tr>
            <td className="empty" colSpan={5} role="status">{busy ? label('Loading…') : label('No MCP servers found')}</td>
          </tr>}
        </tbody>
      </table></div>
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
