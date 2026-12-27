import { useMemo, useState, type FormEvent } from 'react'
import { Search } from 'lucide-react'
import type { RequestApi } from '../../core/api'
import { useQuery } from '../../core/useQuery'
import { JsonDetails } from '../operations/Collections'
import DataState from '../../shared/DataState'

interface Span {
  traceId: string
  spanId: string
  parentSpanId?: string
  service: string
  name: string
  startTimeUnixNano?: string
  endTimeUnixNano?: string
  status?: { code?: string | number; message?: string }
  attributes?: unknown[]
  events?: unknown[]
}
interface Trace { trace_id: string; spans: Span[] }
const timestamp = (value?: string) => value && /^\d+$/.test(value) ? BigInt(value) : 0n
const millis = (value: bigint) => Number(value) / 1e6
const begin = (span: Span) => timestamp(span.startTimeUnixNano)
const end = (span: Span) => timestamp(span.endTimeUnixNano)
const duration = (span: Span) => Math.max(0, millis(end(span) - begin(span)))
const failed = (span: Span) => ['STATUS_CODE_ERROR', 'ERROR', 2].includes(span.status?.code || '')
const shown = (span: Span) => duration(span).toLocaleString(undefined, { maximumFractionDigits: 2 }) + ' ms'

function Waterfall({ trace }: { trace: Trace }) {
  const [folded, setFolded] = useState<Set<string>>(() => new Set())
  const [selected, setSelected] = useState<string>()
  const [zoom, setZoom] = useState(1)
  const spans = trace.spans ?? []
  const roots = useMemo(() => {
    const lookup = new Map(spans.map(span => [span.spanId, { span, children: [] as Span[] }]))
    const roots: Span[] = []
    for (const span of spans) {
      const parent = span.parentSpanId ? lookup.get(span.parentSpanId) : undefined
      if (parent && parent.span !== span) parent.children.push(span)
      else roots.push(span)
    }
    const visited = new Set<string>()
    const rows: { span: Span; depth: number; children: number }[] = []
    const visit = (span: Span, depth: number, visible: boolean) => {
      if (visited.has(span.spanId)) return
      visited.add(span.spanId)
      const children = lookup.get(span.spanId)?.children ?? []
      if (visible) rows.push({ span, depth, children: children.length })
      children.forEach(child => visit(child, depth + 1, visible && !folded.has(span.spanId)))
    }
    roots.forEach(span => visit(span, 0, true))
    spans.forEach(span => visit(span, 0, true))
    return rows
  }, [spans, folded])
  const origin = spans.reduce((min, span) => begin(span) < min ? begin(span) : min, begin(spans[0] ?? {} as Span))
  const total = Math.max(0.01, ...spans.map(span => millis(end(span) - origin)))
  const detail = spans.find(span => span.spanId === selected)
  return <section className="panel detail-panel">
    <div className="heading trace-heading"><h2>Trace waterfall</h2>
      <label>Zoom <input type="range" min={1} max={8} step={0.5} value={zoom} onChange={event => setZoom(Number(event.target.value))} /></label>
    </div>
    <p className="code trace-id">{trace.trace_id}</p>
    <div className="waterfall-scroll"><div className="waterfall" style={{ width: (100 * zoom) + '%' }}>
      <div className="waterfall-axis"><span>Span / service</span><div>{[0, 1, 2, 3, 4].map(mark =>
        <span key={mark}>{(total * mark / 4).toFixed(total < 1 ? 2 : 1)} ms</span>)}</div></div>
      {roots.map(({ span, depth, children }) => <div key={span.spanId} className={'waterfall-row' + (selected === span.spanId ? ' selected' : '')}>
        <div style={{ paddingInlineStart: Math.min(depth, 12) * 13 }}>
          {children > 0 && <button className="link-button" aria-expanded={!folded.has(span.spanId)} aria-label="Toggle child spans"
            onClick={() => setFolded(current => {
              const next = new Set(current)
              if (next.has(span.spanId)) next.delete(span.spanId); else next.add(span.spanId)
              return next
            })}>{folded.has(span.spanId) ? '▸' : '▾'}</button>}
          <button className="link-button" onClick={() => setSelected(span.spanId)}>{span.name}</button>
          <small>{span.service}</small>
        </div>
        <div className="waterfall-track"><button className={'span-bar' + (failed(span) ? ' failed' : '')}
          title={span.name + ' · ' + shown(span)} aria-label={span.name + ', ' + shown(span)}
          style={{ left: Math.max(0, 100 * millis(begin(span) - origin) / total) + '%', width: Math.max(0.35, 100 * duration(span) / total) + '%' }}
          onClick={() => setSelected(span.spanId)} /></div>
      </div>)}
    </div></div>
    {detail && <div className="span-inspector"><h2>{detail.name}</h2>
      <p>{detail.service} · {shown(detail)} · {failed(detail) ? 'Error' : 'OK'}</p>
      {detail.status?.message && <p className="notice">{detail.status.message}</p>}
      <div className="manifest-columns"><section><h3>Attributes</h3><JsonDetails value={detail.attributes ?? []} /></section>
        <section><h3>Events</h3><JsonDetails value={detail.events ?? []} /></section></div>
    </div>}
  </section>
}

export default function TracesPage({ request }: { request: RequestApi }) {
  const [search, setSearch] = useState<string | null>(null)
  const [traceId, setTraceId] = useState<string>()
  const results = useQuery<Trace[]>(request, search)
  const trace = useQuery<Trace[]>(request, traceId ? '/observability/traces/' + encodeURIComponent(traceId) : null)
  function apply(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    const params = new URLSearchParams()
    for (const [name, entry] of new FormData(event.currentTarget)) {
      if (!entry) continue
      if (name === 'start' || name === 'end') params.set(name, String(Math.floor(new Date(String(entry)).getTime() / 1000)))
      else params.set(name, String(entry))
    }
    setTraceId(undefined)
    const path = '/observability/traces?' + params
    if (path === search) results.refresh()
    else setSearch(path)
  }
  return <section aria-busy={results.loading || trace.loading}>
    <h1>Traces</h1>
    <form className="panel trace-filters" onSubmit={apply}>
      {[['trace_id', 'Trace ID'], ['server', 'Virtual MCP server'], ['tool', 'Tool'], ['service', 'Service'], ['operation', 'Operation']].map(([name, label]) =>
        <label key={name}>{label}<input name={name} /></label>)}
      <label>Status<select name="status"><option value="">Any</option><option value="success">Success</option><option value="error">Error</option></select></label>
      <label>Minimum duration (ms)<input type="number" name="min_ms" min="0" /></label>
      <label>Start<input type="datetime-local" name="start" /></label><label>End<input type="datetime-local" name="end" /></label>
      <button className="button primary" type="submit" disabled={results.loading}><Search size={15} aria-hidden="true" />Search traces</button>
    </form>
    {(results.error || trace.error) && <p role="alert" className="notice">{results.error || trace.error}</p>}
    {(results.loading || trace.loading) && <DataState state="loading">Loading traces…</DataState>}
    {results.data && <div className="panel trace-results"><table><thead><tr><th>Trace ID</th><th>Operation</th><th>Spans</th><th>Status</th></tr></thead>
      <tbody>{results.data.map(result => <tr key={result.trace_id} data-selected={traceId === result.trace_id}>
        <td><button className="link-button code" aria-pressed={traceId === result.trace_id} onClick={() => setTraceId(result.trace_id)}>{result.trace_id}</button></td>
        <td>{result.spans[0]?.name}</td><td>{result.spans.length}</td><td>
          <span className={'status ' + (result.spans.some(failed) ? 'error' : 'ready')}>{result.spans.some(failed) ? 'Error' : 'OK'}</span>
        </td>
      </tr>)}{results.data.length === 0 && <tr><td colSpan={4}><DataState state="empty">No traces match this search</DataState></td></tr>}</tbody></table></div>}
    {!search && <div className="panel"><DataState state="empty">Search to see matching traces</DataState></div>}
    {(trace.data?.[0] ?? (results.data?.length === 1 ? results.data[0] : undefined)) && <Waterfall key={traceId ?? results.data?.[0]?.trace_id}
      trace={(trace.data?.[0] ?? results.data?.[0])!} />}
  </section>
}
