import { useEffect, useRef, useState } from 'react'
import { ArrowLeft, Check, RefreshCw } from 'lucide-react'
import type { RequestApi } from '../../core/api'
import { useQuery } from '../../core/useQuery'
import DataState from '../../shared/DataState'

interface ManifestState {
  status: string
  editable: boolean
  desired_generation: number
  applied_generation: number
  applied_manifest: string
  desired_manifest: string | null
  editable_manifest: string
}

export default function ManifestPage({ name, request, onBack }: { name: string; request: RequestApi; onBack: () => void }) {
  const path = '/servers/' + encodeURIComponent(name) + '/manifest'
  const query = useQuery<ManifestState>(request, path)
  const [draft, setDraft] = useState<{ generation: number; yaml: string }>()
  const [saving, setSaving] = useState(false)
  const [message, setMessage] = useState('')
  const [error, setError] = useState('')
  const editor = useRef<HTMLTextAreaElement>(null)
  const data = query.data
  useEffect(() => {
    if (!data || data.desired_generation === data.applied_generation || data.status === 'stopped' || data.status === 'failed') return
    const timer = window.setTimeout(query.refresh, 2000)
    return () => window.clearTimeout(timer)
  }, [data, query.refresh])
  async function save() {
    if (!draft) return
    setSaving(true); setError(''); setMessage('')
    try {
      await request(path, { method: 'PUT', body: JSON.stringify(draft) })
      setDraft(undefined); setMessage('Desired manifest saved'); editor.current?.scrollTo(0, 0); query.refresh()
    } catch (error) { setError(String(error)) }
    finally { setSaving(false) }
  }
  return <>
    <button className="link-button back" onClick={onBack}><ArrowLeft size={15} aria-hidden="true" />Virtual MCP Servers</button>
    <div className="heading"><h1>{name}</h1><button className="button" onClick={query.refresh} disabled={query.loading}>
      <RefreshCw size={15} aria-hidden="true" />Refresh</button></div>
    {(query.error || error) && <p className="notice" role="alert">{query.error || error}</p>}
    {message && <p role="status" className="confirmation"><Check size={15} aria-hidden="true" />{message}</p>}
    <section aria-busy={query.loading || saving}>
    {query.loading && !data && <div className="panel"><DataState state="loading">Loading manifest…</DataState></div>}
    {data && <>
      <div className="manifest-state"><span className={'status ' + data.status}>{data.status}</span>
        <span>Applied revision {data.applied_generation}</span><span>Desired revision {data.desired_generation}</span>
      </div>
      <div className="manifest-columns">
        <section className="panel detail-panel manifest-card"><h2>Applied manifest</h2>
          <pre className="data-block">{data.applied_manifest}</pre>
        </section>
        <section className="panel detail-panel manifest-card"><h2>Desired manifest</h2>
          {data.editable ? <>
            <label htmlFor="manifest-yaml" className="sr-only">Desired manifest YAML</label>
            <textarea ref={editor} id="manifest-yaml" className="code manifest-editor" spellCheck={false} wrap="soft"
              value={draft?.yaml ?? data.editable_manifest} onChange={event => setDraft({
                generation: draft?.generation ?? data.desired_generation, yaml: event.target.value,
              })} />
          </> : <pre className="data-block">{data.desired_manifest ?? 'Managed by the resource owner'}</pre>}
        </section>
      </div>
      {data.editable && <div className="wizard-actions">
        <button className="button primary" disabled={!draft || saving} onClick={() => void save()}>{saving ? 'Saving…' : 'Save desired manifest'}</button>
      </div>}
    </>}
    </section>
  </>
}
