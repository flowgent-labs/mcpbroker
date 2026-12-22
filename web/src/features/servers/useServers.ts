import { useCallback, useEffect, useState } from 'react'
import type { RequestApi, Server } from '../../core/api'

export function useServers(request: RequestApi, enabled: boolean) {
  const [servers, setServers] = useState<Server[]>([])
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [search, setSearch] = useState('')
  const [selection, setSelection] = useState<Server | null>(null)

  const refresh = useCallback(async () => {
    setError('')
    setBusy(true)
    try {
      setServers(await request<Server[]>('/servers'))
    } catch (error) {
      setError(error instanceof Error ? error.message : String(error))
    } finally {
      setBusy(false)
    }
  }, [request])

  useEffect(() => {
    if (enabled) void refresh()
  }, [enabled, refresh])

  async function remove() {
    if (!selection) return
    setBusy(true)
    try {
      await request('/servers/' + encodeURIComponent(selection.name), { method: 'DELETE' })
      setSelection(null)
      await refresh()
    } catch (error) {
      setSelection(null)
      setError(error instanceof Error ? error.message : String(error))
    } finally {
      setBusy(false)
    }
  }

  return { servers, busy, error, search, setSearch, selection, setSelection, refresh, remove }
}
