import { Fragment, useEffect, useMemo, useRef, useState } from 'react'
import { RefreshCw, Search } from 'lucide-react'
import { modes, type Deployment, type RequestApi } from '../../core/api'
import { useQuery } from '../../core/useQuery'
import { pageTitle, type Page } from '../../shared/contract'
import DataState from '../../shared/DataState'

type Item = Record<string, unknown>
const size = 25
const definitions: Partial<Record<Page, { path: string; columns: string[]; filter?: 'server' | 'filter' | 'status' }>> = {
  'native-tools': { path: '/catalog/native-tools', columns: ['server', 'name', 'backend_ref', 'operation_id', 'enabled'], filter: 'filter' },
  'virtual-tools': { path: '/catalog/virtual-tools', columns: ['server', 'namespace', 'name', 'description', 'enabled'], filter: 'filter' },
  backends: { path: '/catalog/backends', columns: ['server', 'name', 'kind', 'endpoint', 'transport', 'status'], filter: 'filter' },
  workloads: { path: '/deployments/workloads', columns: ['server', 'workload_name', 'deployer', 'namespace', 'status', 'endpoint', 'started_at'], filter: 'server' },
  history: { path: '/deployments/history', columns: ['server', 'workload_name', 'event_type', 'created_at'], filter: 'server' },
  transports: { path: '/relay/transports', columns: ['name', 'kind', 'status'] },
  nodes: { path: '/relay/nodes', columns: ['node_id', 'role', 'transport', 'endpoint', 'status', 'last_heartbeat_at'], filter: 'filter' },
  alerts: { path: '/observability/alerts', columns: ['rule_name', 'severity', 'message', 'status', 'triggered_at', 'resolved_at'], filter: 'status' },
}
const labels: Record<string, string> = { server: 'Server', name: 'Name', backend: 'Backend', operation_id: 'Operation ID',
  enabled: 'Enabled', kind: 'Type', node_id: 'Node', rule_name: 'Rule', workload_name: 'Workload', role: 'Role',
  event_type: 'Event', deployer: 'Deployer', namespace: 'Namespace', endpoint: 'Endpoint', transport: 'Transport', status: 'Status', description: 'Description',
  severity: 'Severity', message: 'Message', created_at: 'Created', started_at: 'Started', ended_at: 'Ended',
  last_heartbeat_at: 'Last heartbeat', triggered_at: 'Triggered', resolved_at: 'Resolved' }

export function JsonDetails({ value }: { value: unknown }) {
  return <pre className="data-block">{JSON.stringify(value, null, 2)}</pre>
}

function Pipeline({ steps }: { steps: Item[] }) {
  const panel = useRef<HTMLDivElement>(null)
  const canvas = useRef<HTMLCanvasElement>(null)
  const [selected, setSelected] = useState('')
  const nodes = useMemo(() => {
    const seen = new Map<string, number>()
    return steps.map((step, index) => {
      const id = String(step.id)
      const parents = [...new Set(Array.from(JSON.stringify(step.spec ?? {}).matchAll(/\$([\w-]+)/g), match => match[1]))]
        .filter(parent => seen.has(parent))
      if (!parents.length && index) parents.push(String(steps[index - 1].id))
      const column = Math.max(-1, ...parents.map(parent => seen.get(parent) ?? -1)) + 1
      seen.set(id, column)
      return { id, step, parents, column }
    })
  }, [steps])
  useEffect(() => {
    const graph = panel.current
    const lines = canvas.current
    const drawing = lines?.getContext('2d')
    if (!graph || !lines || !drawing) return
    const draw = () => {
      lines.width = graph.clientWidth
      lines.height = graph.clientHeight
      const frame = graph.getBoundingClientRect()
      const boxes = new Map(Array.from(graph.querySelectorAll<HTMLElement>('[data-step]'),
        element => [element.dataset.step, element.getBoundingClientRect()]))
      drawing.strokeStyle = getComputedStyle(graph).getPropertyValue('--accent')
      drawing.lineWidth = 1.25
      for (const { id, parents } of nodes) {
        const child = boxes.get(id)
        if (!child) continue
        for (const parent of parents) {
          const previous = boxes.get(parent)
          if (!previous) continue
          const x1 = previous.right - frame.left, y1 = previous.top + previous.height / 2 - frame.top
          const x2 = child.left - frame.left, y2 = child.top + child.height / 2 - frame.top
          const mid = (x1 + x2) / 2
          drawing.beginPath(); drawing.moveTo(x1, y1); drawing.bezierCurveTo(mid, y1, mid, y2, x2, y2); drawing.stroke()
          drawing.beginPath(); drawing.moveTo(x2 - 5, y2 - 4); drawing.lineTo(x2, y2)
          drawing.lineTo(x2 - 5, y2 + 4); drawing.stroke()
        }
      }
    }
    const resize = new ResizeObserver(draw)
    resize.observe(graph); draw()
    return () => resize.disconnect()
  }, [nodes])
  const selectedNode = nodes.find(node => node.id === selected)
  const nested = (selectedNode?.step.spec as Item | undefined)?.steps
  return <section aria-label="Pipeline execution graph">
    <div className="pipeline-scroll"><div ref={panel} className="pipeline-map">
      <canvas ref={canvas} aria-hidden="true" />
      {Array.from({ length: Math.max(0, ...nodes.map(node => node.column)) + 1 }, (_, column) =>
        <div className="pipeline-column" key={column}>{nodes.filter(node => node.column === column).map(({ id, step, parents }) =>
          <button key={id} type="button" className="button pipeline-node" data-step={id} aria-pressed={selected === id}
            title={parents.length ? 'After ' + parents.join(', ') : 'Pipeline input'}
            onClick={() => setSelected(id)}>
            <strong>{id}</strong><small>{String(step.kind)}</small>
          </button>)} </div>)}
    </div></div>
    {selectedNode && <section className="detail-panel">
      <h3>{selectedNode.id}</h3>
      <p className="subtle">{selectedNode.parents.length ? 'Dependencies: ' + selectedNode.parents.join(', ') : 'Pipeline input'}</p>
      <JsonDetails value={selectedNode.step.spec} />
      {Array.isArray(nested) && <Pipeline steps={nested as Item[]} />}
    </section>}
  </section>
}

function Display({ value, field }: { value: unknown; field: string }) {
  if (field === 'status') return <span className={'status ' + String(value)}>{String(value)}</span>
  if (typeof value === 'boolean') return <span className={'status ' + (value ? 'ready' : '')}>{value ? 'Enabled' : 'Disabled'}</span>
  if (value == null || value === '') return <>—</>
  const text = String(value)
  if (field === 'deployer') return <span className="cell-token">{modes[text as Deployment]?.label ?? text}</span>
  if (['kind', 'role', 'event_type'].includes(field)) return <span className="cell-token">{text}</span>
  if (field === 'endpoint') return <span className="endpoint-text" title={text}>{text}</span>
  if (['server', 'workload_name', 'namespace'].includes(field)) return <span className="identifier-text" title={text}>{text}</span>
  if (field.endsWith('_at')) {
    const timestamp = /^(\d{4}-\d{2}-\d{2})[T ](\d{2}:\d{2}:\d{2})/.exec(text)
    if (timestamp) return <time className="table-time" title={text}>{timestamp[1]}<small>{timestamp[2]}</small></time>
  }
  return <>{text}</>
}

export default function Collections({ page, request, openServer }: { page: Page; request: RequestApi; openServer: (name: string) => void }) {
  const config = definitions[page]!
  const [filter, setFilter] = useState('')
  const [offset, setOffset] = useState(0)
  const [expanded, setExpanded] = useState('')
  const [pending, setPending] = useState('')
  const [error, setError] = useState('')
  const [external, setExternal] = useState(false)
  const params = new URLSearchParams({ limit: String(size), offset: String(offset) })
  if (config.filter && filter) params.set(config.filter, filter)
  const query = useQuery<Item[]>(request, page === 'transports' ? config.path : config.path + '?' + params)
  const externalAlerts = useQuery<Item[]>(request, page === 'alerts' && external ? '/observability/alerts/external' : null)
  async function act(id: string, action: string) {
    setPending(id); setError('')
    try { await request('/deployments/workloads/' + encodeURIComponent(id) + '/' + action, { method: 'POST' }); query.refresh() }
    catch (error) { setError(String(error)) }
    finally { setPending('') }
  }
  return <section>
    <div className="heading"><h1>{pageTitle[page]}</h1><button className="button" onClick={query.refresh} disabled={query.loading}>
      <RefreshCw size={15} aria-hidden="true" />Refresh</button></div>
    {error && <p className="notice" role="alert">{error}</p>}
    <div className="panel" aria-busy={query.loading}>
      {config.filter && <div className="list-toolbar"><label className="search"><Search size={15} aria-hidden="true" /><input type="search"
        aria-label={config.filter === 'server' ? 'Filter by server' : 'Filter results'}
        placeholder={config.filter === 'server' ? 'Filter by exact server name' : page === 'alerts' ? 'firing or resolved' : 'Filter results'}
        value={filter} onChange={event => { setFilter(event.target.value); setOffset(0); setExpanded('') }} /></label></div>}
      {query.error && <DataState state="error">{query.error}</DataState>}
      {query.loading && !query.data && <DataState state="loading">Loading…</DataState>}
      {query.data && <div className="table-scroll"><table data-page={page}>
        <thead><tr>{config.columns.map(column => <th key={column} data-column={column}>{labels[column]}</th>)}<th className="action-cell">Actions</th></tr></thead>
        <tbody>{query.data.map((item, index) => {
          const key = String(item.id ?? item.name ?? item.node_id ?? index) + String(item.server ?? '') + ':' + index
          const canManage = page === 'workloads' && item.status !== 'deleted' && item.source === 'online' && !item.management_owner
          return <Fragment key={key}><tr>{config.columns.map(field => <td key={field} data-column={field}><Display value={item[field]} field={field} /></td>)}
            <td className="action-cell"><div className="row-actions">
              <button className="link-button" aria-expanded={expanded === key} onClick={() => setExpanded(expanded === key ? '' : key)}>Details</button>
            </div></td></tr>
            {expanded === key && <tr className="table-details"><td colSpan={config.columns.length + 1}><div className="detail-content">
              {canManage && <div className="row-actions" aria-label="Workload actions">
                {(item.status === 'running' || item.status === 'failed') && <button className="button" disabled={pending !== ''}
                  onClick={() => { if (window.confirm('Stop this workload?')) void act(String(item.id), 'stop') }}>Stop</button>}
                <button className="button" disabled={pending !== ''} onClick={() => void act(String(item.id), 'restart')}>Restart</button>
                <button className="button" disabled={pending !== ''} onClick={() => {
                  if (window.confirm('Restore the last successfully applied manifest?')) void act(String(item.id), 'rollback')
                }}>Restore applied configuration</button>
              </div>}
              {Array.isArray(item.pipeline) && <Pipeline steps={item.pipeline} />}
              {page === 'backends' && item.kind === 'command' && <section><h3>Command permissions</h3>
                <JsonDetails value={(item.config as Item | undefined)?.permissions} /></section>}
              <JsonDetails value={item} />
              {typeof item.server === 'string' && ['virtual-tools', 'native-tools', 'backends'].includes(page) &&
                <div className="row-actions"><button className="button" onClick={() => openServer(String(item.server))}>
                  {page === 'virtual-tools' ? 'Edit in server manifest' : 'Open server manifest'}</button></div>}
            </div></td></tr>}
          </Fragment>
        })}{!query.data.length && <tr><td colSpan={config.columns.length + 1}><DataState state="empty">No records found</DataState></td></tr>}</tbody>
      </table></div>}
      {page !== 'transports' && (offset > 0 || (query.data?.length ?? 0) === size) && <div className="list-toolbar" aria-label="Pagination">
        <button className="button" disabled={offset === 0 || query.loading} onClick={() => setOffset(offset - size)}>Previous</button>
        <button className="button" disabled={query.loading || (query.data?.length || 0) < size} onClick={() => setOffset(offset + size)}>Next</button>
      </div>}
    </div>
    {page === 'alerts' && <details className="panel detail-panel collection-external" onToggle={event => setExternal(event.currentTarget.open)}>
      <summary>Alertmanager</summary>
      {externalAlerts.loading && <DataState state="loading">Loading alerts…</DataState>}
      {externalAlerts.error && <p className="notice" role="alert">{externalAlerts.error}</p>}
      {externalAlerts.data && (externalAlerts.data.length ? <JsonDetails value={externalAlerts.data} /> : <p>No external alerts</p>)}
    </details>}
  </section>
}
