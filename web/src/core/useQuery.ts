import { useCallback, useEffect, useState } from 'react'
import type { RequestApi } from './api'

export function useQuery<T>(request: RequestApi, path: string | null) {
  const [revision, setRevision] = useState(0)
  const [result, setResult] = useState<{ path: string; data?: T; error?: string }>()
  const refresh = useCallback(() => setRevision(value => value + 1), [])
  useEffect(() => {
    if (!path) return
    const abort = new AbortController()
    request<T>(path, { signal: abort.signal })
      .then(data => { if (!abort.signal.aborted) setResult({ path, data }) })
      .catch(error => { if (!abort.signal.aborted) setResult({ path, error: error.message || String(error) }) })
    return () => abort.abort()
  }, [request, path, revision])
  const current = path === result?.path ? result : undefined
  return { data: current?.data, error: current?.error, loading: Boolean(path && !current), refresh }
}
