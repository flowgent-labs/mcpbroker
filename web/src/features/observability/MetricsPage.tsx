import { useEffect, useRef, useState } from 'react'
import { RefreshCw } from 'lucide-react'
import type { RequestApi } from '../../core/api'
import { useQuery } from '../../core/useQuery'
import DataState from '../../shared/DataState'

interface Series {
  metric: Record<string, string>
  values?: [number, string][]
  value?: [number, string]
}
interface Prometheus { result?: Series[] }

const colors = ['#528ef0', '#36ae92', '#be8741', '#ac7be0', '#409bb3', '#d67183']
const regular = new Intl.NumberFormat(undefined, { maximumFractionDigits: 2 })
const small = new Intl.NumberFormat(undefined, { maximumSignificantDigits: 2 })
const unit = (value: number, suffix: string) => Number.isFinite(value)
  ? (Math.abs(value) < 0.01 ? small : regular).format(value) + suffix : '—'

export function MetricChart({ name, title, suffix, request, range, scale = 1, showLegend = false }: {
  name: string; title: string; suffix: string; request: RequestApi; range: string; scale?: number; showLegend?: boolean
}) {
  const query = useQuery<Prometheus>(request, '/observability/metrics/' + name + range)
  const canvas = useRef<HTMLCanvasElement>(null)
  const series = query.data?.result ?? []
  const samples = series.reduce((total, line) => total + (line.values?.filter(([, value]) => Number.isFinite(Number(value))).length ?? 0), 0)
  const hasData = samples > 0
  const latest = series.length === 1 ? series[0].values?.filter(([, value]) => Number.isFinite(Number(value))).at(-1) : undefined
  useEffect(() => {
    if (!hasData || !canvas.current) return
    const plot = canvas.current
    const context = plot.getContext('2d')
    if (!context) return
    const series = query.data?.result ?? []
    const points = series.flatMap(line => line.values ?? [])
    const maximum = Math.max(0, ...points.map(([, y]) => Number(y) * scale).filter(Number.isFinite)) || 1
    const start = Math.min(...points.map(([x]) => x))
    const end = Math.max(...points.map(([x]) => x))
    const draw = () => {
      const width = plot.clientWidth
      const height = plot.clientHeight
      const ratio = window.devicePixelRatio || 1
      plot.width = width * ratio
      plot.height = height * ratio
      context.scale(ratio, ratio)
      const css = getComputedStyle(plot)
      const left = 62, right = width - 12, top = 12, bottom = height - 26
      const sx = (x: number) => left + (x - start) / Math.max(1, end - start) * (right - left)
      const sy = (y: number) => bottom - y / maximum * (bottom - top)
      context.font = '11px system-ui'
      context.fillStyle = css.getPropertyValue('--muted')
      context.strokeStyle = css.getPropertyValue('--border')
      for (const part of [0, 0.5, 1]) {
        const y = sy(maximum * part)
        context.beginPath(); context.moveTo(left, y); context.lineTo(right, y); context.stroke()
        context.fillText(unit(maximum * part, suffix), 2, y + 3)
      }
      const stamp = (time: number) => new Date(time * 1000).toLocaleTimeString([], {
        hour: '2-digit', minute: '2-digit', second: end - start < 120 ? '2-digit' : undefined,
      })
      context.fillText(stamp(start), left, height - 5)
      if (end > start) {
        context.textAlign = 'right'; context.fillText(stamp(end), right, height - 5); context.textAlign = 'left'
      }
      series.forEach((line, index) => {
        const color = colors[index % colors.length]
        context.strokeStyle = color
        context.lineWidth = 2.3
        context.lineJoin = 'round'
        const linePath = new Path2D()
        const areaPath = new Path2D()
        let first: [number, number] | undefined
        let last: [number, number] | undefined
        const closeArea = () => {
          if (!first || !last) return
          areaPath.lineTo(last[0], bottom)
          areaPath.lineTo(first[0], bottom)
          areaPath.closePath()
          first = undefined
        }
        for (const [x, value] of line.values ?? []) {
          const y = Number(value) * scale
          if (!Number.isFinite(y)) { closeArea(); continue }
          last = [sx(x), sy(y)]
          if (!first) {
            first = last
            linePath.moveTo(...last)
            areaPath.moveTo(...last)
          } else {
            linePath.lineTo(...last)
            areaPath.lineTo(...last)
          }
        }
        closeArea()
        if (series.length === 1) {
          const fill = context.createLinearGradient(0, top, 0, bottom)
          fill.addColorStop(0, color + '40')
          fill.addColorStop(1, color + '00')
          context.fillStyle = fill
          context.fill(areaPath)
        }
        context.stroke(linePath)
        context.fillStyle = color
        if (last) { context.beginPath(); context.arc(...last, 3.1, 0, Math.PI * 2); context.fill() }
      })
    }
    const resize = new ResizeObserver(draw)
    const theme = new MutationObserver(draw)
    theme.observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme'] })
    resize.observe(plot); draw()
    return () => { resize.disconnect(); theme.disconnect() }
  }, [hasData, query.data, scale, suffix])
  return <article className="panel metric-panel" aria-busy={query.loading}>
    <header className="metric-heading"><h2>{title}</h2>
      {latest && <span className="metric-value">{unit(Number(latest[1]) * scale, suffix)}</span>}</header>
    <div className="chart-frame">
      {query.error ? <DataState state="error">{query.error}</DataState>
        : hasData ? <canvas ref={canvas} className="metric-chart" role="img" aria-label={title}
          aria-description={`${samples} ${samples === 1 ? 'sample' : 'samples'}`} />
          : query.loading ? <DataState state="loading">Loading samples…</DataState>
            : <DataState state="empty">No samples for this period</DataState>}
    </div>
    {hasData && showLegend && <ul className="chart-legend">{series.map((line, index) =>
      <li key={index} style={{ '--series': colors[index % colors.length] } as React.CSSProperties}>
        {line.metric.queue || line.metric.outcome || line.metric.virtual_server || 'Total'}</li>)}</ul>}
  </article>
}

const metrics = [
  ['requests', 'MCP request rate', '/s'], ['errors', 'Tool error ratio', '%', 100], ['p95', 'Tool latency p95', ' ms', 1000],
  ['p99', 'Tool latency p99', ' ms', 1000], ['timeouts', 'MCP timeouts', '/s'], ['backend-calls', 'Backend calls', '/s'],
  ['relay', 'Relay requests', '/s'], ['relay-timeouts', 'Relay timeouts', '/s'],
] as const
const queue = [
  ['queue-depth', 'Queued records', ''], ['queue-lag', 'Unread queue bytes', ' B'], ['queue-offset', 'Read offset', ' B'],
] as const

export function metricRange(minutes: number) {
  const end = Math.floor(Date.now() / 1000)
  return '?start=' + (end - minutes * 60) + '&end=' + end
}

export function MetricWindow({ minutes, onChange, onRefresh }: {
  minutes: number; onChange: (minutes: number) => void; onRefresh: () => void
}) {
  return <div className="row-actions"><label><span>Time range</span> <select value={minutes} onChange={event => onChange(Number(event.target.value))}>
    <option value={5}>Last 5 minutes</option><option value={15}>Last 15 minutes</option>
    <option value={60}>Last hour</option><option value={1440}>Last 24 hours</option></select></label>
    <button className="button" onClick={onRefresh}><RefreshCw size={15} aria-hidden="true" />Refresh</button>
  </div>
}

export default function MetricsPage({ request, queueOnly }: { request: RequestApi; queueOnly: boolean }) {
  const [minutes, setMinutes] = useState(60)
  const [range, setRange] = useState(() => metricRange(60))
  return <section><div className="heading"><h1>{queueOnly ? 'Queue Monitor' : 'Metrics'}</h1>
    <MetricWindow minutes={minutes} onChange={value => { setMinutes(value); setRange(metricRange(value)) }}
      onRefresh={() => setRange(metricRange(minutes))} />
  </div>
    {queueOnly && <p className="subtle page-note">Offsets and lag use bytes. The record count is sampled from the first unread MiB per mailbox.</p>}
    <div className="metric-grid">{(queueOnly ? queue : metrics).map(metric =>
      <MetricChart key={metric[0]} name={metric[0]} title={metric[1]} suffix={metric[2]} scale={metric.length === 4 ? metric[3] : 1}
        request={request} range={range} showLegend />)}</div>
  </section>
}
