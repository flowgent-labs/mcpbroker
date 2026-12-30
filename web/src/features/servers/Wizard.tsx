import { useState, type FormEvent } from 'react'
import { ArrowLeft, ArrowRight, Box, Check, Cloud, FileUp, Monitor } from 'lucide-react'
import { modes, type Deployment, type Performance, type RequestApi, type Server, type Settings } from '../../core/api'
import type { Locale } from '../../shared/contract'
import { t } from '../../shared/i18n'

const steps = ['Basic information', 'Native tools setup', 'Deployment mode']
const performanceFields: Record<keyof Performance, string> = {
  read_timeout_seconds: 'Read timeout (s)', write_timeout_seconds: 'Write timeout (s)',
  idle_timeout_seconds: 'Idle timeout (s)', max_concurrency: 'Concurrency limit',
}
const icons = { host: Monitor, docker: Box, k8s_envoy: Cloud }

export default function Wizard({ locale, settings, request, onClose, onCreated }: {
  locale: Locale; settings: Settings; request: RequestApi; onClose: () => void; onCreated: (server: Server) => void
}) {
  const [step, setStep] = useState(0)
  const [name, setName] = useState('')
  const [description, setDescription] = useState('')
  const [secretRef, setSecretRef] = useState('')
  const [authMode, setAuthMode] = useState('inherit')
  const [discovery, setDiscovery] = useState(settings.oidc.discovery_url)
  const [audience, setAudience] = useState(settings.oidc.audience)
  const [performance, setPerformance] = useState<Partial<Performance>>({})
  const [openapi, setOpenapi] = useState('')
  const [endpoint, setEndpoint] = useState('')
  const [deployment, setDeployment] = useState<Deployment>(settings.deploymentModes[0] || 'host')
  const [manifest, setManifest] = useState<Record<string, unknown> | null>(null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const label = (text: string) => t(locale, text)
  const form = {
    name, description, secretRef: secretRef || null, openapi, endpoint: endpoint || null, deployment, performance,
    auth: authMode === 'inherit' ? null : { oidc: { enabled: authMode === 'enabled', discovery_url: discovery, audience } },
  }

  async function preview() {
    const value = await request<Record<string, unknown>>('/openapi/preview', { method: 'POST', body: JSON.stringify(form) })
    setManifest(value)
    return value
  }

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    setError('')
    if (step === 0) { setStep(1); return }
    setBusy(true)
    try {
      if (step === 1) {
        await preview()
        setStep(2)
      } else {
        const server = await request<Server>('/servers', { method: 'POST', body: JSON.stringify(form) })
        onCreated(server)
      }
    } catch (error) { setError(String(error instanceof Error ? error.message : error)) }
    finally { setBusy(false) }
  }

  return <section className="wizard">
    <button className="link-button back" onClick={onClose}><ArrowLeft size={16} />{label('MCP Servers')}</button>
    <h1>{label('Create MCP server')}</h1>
    <ol className="steps">{steps.map((item, index) => <li key={item} aria-current={index === step ? 'step' : undefined}>
      <span>{index < step ? <Check size={16} /> : index + 1}</span>{label(item)}
    </li>)}</ol>
    <form className="panel wizard-form" onSubmit={submit} aria-busy={busy}>
      <h2>{label(steps[step])}</h2>
      {step === 0 && <>
        <label>{label('Name')}<input required maxLength={63} pattern="[a-z0-9](?:[a-z0-9\x2d]*[a-z0-9])?" value={name} onChange={event => setName(event.target.value)} placeholder="my-service" /></label>
        <label>{label('Description')}<textarea rows={2} value={description} onChange={event => setDescription(event.target.value)} /></label>
        <label>{label('Secret name')}<input maxLength={63} pattern="[a-z0-9](?:[a-z0-9\x2d]*[a-z0-9])?" value={secretRef} onChange={event => setSecretRef(event.target.value)} /></label>
        <fieldset><legend>{label('Authentication')}</legend>
          <label>OIDC<select value={authMode} onChange={event => setAuthMode(event.target.value)}>
            <option value="inherit">{label('Inherit settings')}</option><option value="disabled">{label('Disabled')}</option><option value="enabled">{label('Enabled')}</option>
          </select></label>
          {authMode === 'enabled' && <div className="fields">
            <label>{label('OIDC discovery URL')}<input required type="url" value={discovery} onChange={event => setDiscovery(event.target.value)} /></label>
            <label>{label('Audience')}<input required value={audience} onChange={event => setAudience(event.target.value)} /></label>
          </div>}
        </fieldset>
        <fieldset><legend>{label('Performance')}</legend>
          <div className="fields">{Object.entries(performanceFields).map(([field, text]) => {
            const key = field as keyof Performance
            return <label key={field}>{label(text)}<input type="number" min={key === 'max_concurrency' ? 1 : 0} step={1}
              placeholder={String(settings.performance[key])} value={performance[key] ?? ''} onChange={event => {
                setPerformance({ ...performance, [key]: event.target.value === '' ? undefined : event.target.valueAsNumber })
              }} /></label>
          })}</div>
        </fieldset>
      </>}
      {step === 1 && <>
        <label className="upload"><FileUp size={20} />{label('Upload YAML or JSON')}
          <input type="file" accept=".yaml,.yml,.json,application/json" onChange={async event => {
            const file = event.target.files?.[0]
            if (file) { setOpenapi(await file.text()); setManifest(null) }
          }} />
        </label>
        <label>{label('OpenAPI schema')}<textarea required rows={10} className="code" placeholder={label('Paste OpenAPI 2 or 3 YAML / JSON')}
          value={openapi} onChange={event => { setOpenapi(event.target.value); setManifest(null) }} /></label>
        <label>{label('Upstream URL override')}<input type="url" placeholder="https://api.example.com" value={endpoint} onChange={event => setEndpoint(event.target.value)} /></label>
      </>}
      {step === 2 && <>
        <div className="mode-cards">{Object.entries(modes).map(([value, mode]) => {
          const key = value as Deployment
          const Icon = icons[key]
          const enabled = settings.deploymentModes.includes(key)
          return <label className="mode-card" key={key} data-selected={deployment === key} data-disabled={!enabled}>
            <input type="radio" name="deployment" value={key} checked={deployment === key} disabled={!enabled}
              onChange={() => setDeployment(key)} /><Icon size={21} /><strong>{mode.label}</strong><small>{label(mode.description)}</small>
          </label>
        })}</div>
        {manifest && <details className="preview"><summary>{label('Review manifest')}</summary>
          <pre>{JSON.stringify({ ...manifest, spec: { ...(manifest.spec as object), deployment } }, null, 2)}</pre>
        </details>}
      </>}
      {error && <p role="alert" className="notice">{error}</p>}
      <div className="wizard-actions">
        <button type="button" className="button" disabled={busy} onClick={() => step ? setStep(step - 1) : onClose()}>{label(step ? 'Back' : 'Cancel')}</button>
        <button className="button primary" disabled={busy || (step === 2 && !settings.deploymentModes.includes(deployment))}>
          {label(busy ? (step === 2 ? 'Creating workload…' : 'Loading…') : step === 2 ? 'Create' : step === 1 ? 'Preview manifest' : 'Next')}
          {!busy && step < 2 && <ArrowRight size={16} />}
        </button>
      </div>
    </form>
  </section>
}
