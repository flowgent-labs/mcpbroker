import { useState } from 'react'
import { Activity, Box, ChartNoAxesCombined, Clock3, Layers, Server } from 'lucide-react'
import type { RequestApi } from '../../core/api'
import { useQuery } from '../../core/useQuery'
import type { Locale } from '../../shared/contract'
import { t } from '../../shared/i18n'
import DataState from '../../shared/DataState'
import { MetricChart, metricRange, MetricWindow } from './MetricsPage'

interface DashboardData {
  servers: number
  running: number
  requests: number | null
  error_rate: number | null
  p95: number | null
  queue_depth: number | null
  events: { id: string; server: string; event_type: string; created_at: string }[]
  alerts: { id: string; rule_name: string; severity: string; message: string }[]
  top_tools: { result?: { metric: { tool?: string }; value?: [number, string] }[] } | null
}

const number = new Intl.NumberFormat(undefined, { maximumFractionDigits: 1 })
const fmt = (value?: number | null, suffix = '', scale = 1) => value == null ? '—' : number.format(value * scale) + suffix

export default function Dashboard({ request, locale }: { request: RequestApi; locale: Locale }) {
  const query = useQuery<DashboardData>(request, '/dashboard')
  const [minutes, setMinutes] = useState(60)
  const [range, setRange] = useState(() => metricRange(60))
  const data = query.data
  const stats = [
    [Server, 'Virtual MCP servers', fmt(data?.servers)], [Box, 'Running workloads', fmt(data?.running)],
    [Activity, 'Requests · last hour', fmt(data?.requests)], [ChartNoAxesCombined, 'Tool errors', fmt(data?.error_rate, '%', 100)],
    [Clock3, 'Tool latency p95', fmt(data?.p95, ' ms', 1000)], [Layers, 'Relay queue depth', fmt(data?.queue_depth)],
  ] as const
  return <>
    <div className="heading"><h1>{t(locale, 'Dashboard')}</h1>
      <MetricWindow minutes={minutes} onChange={value => { setMinutes(value); setRange(metricRange(value)) }}
        onRefresh={() => { query.refresh(); setRange(metricRange(minutes)) }} /></div>
    <section aria-label="Overview" aria-busy={query.loading}>
      {query.error && <p className="notice" role="alert">{query.error}</p>}
      {query.loading && !data && <div className="panel"><DataState state="loading">{t(locale, 'Loading…')}</DataState></div>}
      {data && <div className="overview-stats">{stats.map(([Icon, label, value]) => <article key={label} className="panel stat">
        <span>{t(locale, label)}</span><div className="tile-icon"><Icon size={17} aria-hidden="true" /></div><strong>{value}</strong>
      </article>)}</div>}
    </section>
    <div className="metric-grid">
      <MetricChart name="requests" title="Request volume" suffix="/s" {...{request, range}} />
      <MetricChart name="p95" title="Tool latency p95" suffix=" ms" scale={1000} {...{request, range}} />
      <MetricChart name="errors" title="Tool error ratio" suffix="%" scale={100} {...{request, range}} />
      <MetricChart name="queue-lag" title="Relay queue lag" suffix=" B" {...{request, range}} showLegend />
    </div>
    {data && <div className="overview-lists">
      <section className="panel detail-panel"><h2>Top tools · last hour</h2>
        {data?.top_tools?.result?.length ? <ul>{data.top_tools.result.map((tool, index) => <li key={index}>
          <strong>{tool.metric.tool ?? 'Unknown tool'}</strong><span>{fmt(Number(tool.value?.[1]))}</span></li>)}</ul> : <p className="subtle">No tool samples</p>}
      </section>
      <section className="panel detail-panel"><h2>Recent deployments</h2>
        {data?.events.length ? <ul>{data.events.map(event => <li key={event.id}><strong>{event.server}</strong>
          <span>{event.event_type}</span></li>)}</ul> : <p className="subtle">No deployment events</p>}
      </section>
      <section className="panel detail-panel"><h2>Active alerts</h2>
        {data?.alerts.length ? <ul>{data.alerts.map(alert => <li key={alert.id}><strong>{alert.rule_name}</strong>
          <span>{alert.message}</span></li>)}</ul> : <p className="subtle">No active alerts</p>}
      </section>
    </div>}
  </>
}
