import { useCallback, useEffect, useState } from 'react'
import type { RequestApi } from './api'

export function useQuery<T>(request: RequestApi, path: string | null) {
  const [revision, setRevision] = useState(0)
  const [result, setResult] = useState<{ path: string; revision: number; request: RequestApi; data?: T; error?: string }>()
  const refresh = useCallback(() => setRevision(value => value + 1), [])
  useEffect(() => {
    if (!path) return
    const abort = new AbortController()
    request<T>(path, { signal: abort.signal })
      .then(data => { if (!abort.signal.aborted) setResult({ path, revision, request, data }) })
      .catch(error => { if (!abort.signal.aborted) setResult({ path, revision, request, error: error.message || String(error) }) })
    return () => abort.abort()
  }, [request, path, revision])
  const current = path === result?.path && request === result.request ? result : undefined
  const loading = Boolean(path && current?.revision !== revision)
  return { data: current?.data, error: loading ? undefined : current?.error, loading, refresh }
}
