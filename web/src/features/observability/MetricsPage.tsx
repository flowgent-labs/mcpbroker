import { useEffect, useRef, useState } from 'react'
import type { RequestApi } from '../../core/api'
import { useQuery } from '../../core/useQuery'

interface Series {
  metric: Record<string, string>
  values?: [number, string][]
  value?: [number, string]
}
interface Prometheus { result?: Series[] }

const colors = ['#168575', '#4976c9', '#ab6e24', '#9164af', '#437883', '#a75055']
const unit = (value: number, suffix: string) => Number.isFinite(value) ? new Intl.NumberFormat(undefined, { maximumFractionDigits: 3 }).format(value) + suffix : '—'

export function MetricChart({ name, title, suffix, request, range, showLegend = false }: {
  name: string; title: string; suffix: string; request: RequestApi; range: string; showLegend?: boolean
}) {
  const query = useQuery<Prometheus>(request, '/observability/metrics/' + name + range)
  const canvas = useRef<HTMLCanvasElement>(null)
  const hasData = query.data?.result?.some(series => series.values?.some(([, value]) => Number.isFinite(Number(value))))
  useEffect(() => {
    if (!hasData || !canvas.current) return
    const plot = canvas.current
    const context = plot.getContext('2d')
    if (!context) return
    const series = query.data?.result ?? []
    const points = series.flatMap(line => line.values ?? [])
    const maximum = Math.max(0.001, ...points.map(([, y]) => Number(y)).filter(Number.isFinite))
    const start = Math.min(...points.map(([x]) => x))
    const end = Math.max(...points.map(([x]) => x))
    const draw = () => {
      const width = plot.clientWidth
      const height = 170
      const ratio = window.devicePixelRatio || 1
      plot.width = width * ratio
      plot.height = height * ratio
      context.scale(ratio, ratio)
      const css = getComputedStyle(plot)
      const left = 62, right = width - 12, top = 12, bottom = height - 23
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
      const stamp = (time: number) => new Date(time * 1000).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })
      context.fillText(stamp(start), left, height - 5)
      context.textAlign = 'right'; context.fillText(stamp(end), right, height - 5); context.textAlign = 'left'
      series.forEach((line, index) => {
        context.strokeStyle = colors[index % colors.length]; context.lineWidth = 2
        context.beginPath()
        let first = true
        for (const [x, value] of line.values ?? []) {
          const y = Number(value)
          if (!Number.isFinite(y)) { first = true; continue }
          if (first) context.moveTo(sx(x), sy(y)); else context.lineTo(sx(x), sy(y))
          first = false
        }
        context.stroke()
      })
    }
    const resize = new ResizeObserver(draw)
    resize.observe(plot); draw()
    return () => resize.disconnect()
  }, [hasData, query.data, suffix])
  return <article className="panel metric-panel"><h2>{title}</h2>
    {query.error ? <p className="subtle" role="status">{query.error}</p> : query.loading ? <p className="subtle">Loading…</p>
      : !hasData ? <p className="subtle">No samples for this period</p>
        : <canvas ref={canvas} className="metric-chart" role="img" aria-label={title} />}
    {showLegend && query.data?.result?.length ? <ul className="chart-legend">{query.data.result.map((series, index) =>
      <li key={index} style={{ '--series': colors[index % colors.length] } as React.CSSProperties}>
        {series.metric.queue || series.metric.outcome || series.metric.virtual_server || 'Total'}</li>)}</ul> : null}
  </article>
}

const metrics = [
  ['requests', 'MCP request rate', '/s'], ['errors', 'Tool error ratio', ''], ['p95', 'Tool latency p95', ' s'],
  ['p99', 'Tool latency p99', ' s'], ['timeouts', 'MCP timeouts', '/s'], ['backend-calls', 'Backend calls', '/s'],
  ['relay', 'Relay requests', '/s'], ['relay-timeouts', 'Relay timeouts', '/s'],
]
const queue = [
  ['queue-depth', 'Queued records', ''], ['queue-lag', 'Unread queue bytes', ' B'], ['queue-offset', 'Read offset', ' B'],
]

export function metricRange(minutes: number) {
  const end = Math.floor(Date.now() / 1000)
  return '?start=' + (end - minutes * 60) + '&end=' + end
}

export default function MetricsPage({ request, queueOnly }: { request: RequestApi; queueOnly: boolean }) {
  const [minutes, setMinutes] = useState(60)
  const [range, setRange] = useState(() => metricRange(60))
  return <section><div className="heading"><h1>{queueOnly ? 'Queue Monitor' : 'Metrics'}</h1>
    <div className="row-actions"><label>Time range <select value={minutes} onChange={event => {
      const value = Number(event.target.value); setMinutes(value); setRange(metricRange(value))
    }}><option value={15}>Last 15 minutes</option><option value={60}>Last hour</option><option value={1440}>Last 24 hours</option></select></label>
    <button className="button" onClick={() => setRange(metricRange(minutes))}>Refresh</button></div>
  </div>
    {queueOnly && <p className="subtle">Offsets and lag use bytes. The record count is sampled from the first unread MiB per mailbox.</p>}
    <div className="metric-grid">{(queueOnly ? queue : metrics).map(([name, title, suffix]) =>
      <MetricChart key={name} {...{ name, title, suffix, request, range }} showLegend />)}</div>
  </section>
}
