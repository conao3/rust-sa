import { useEffect, useState } from 'react'
import { getApiOrigin } from '#/lib/api-origin'
import { isTauri } from '#/lib/apollo'
import { createPatchBatch } from '#/lib/patch-batch'

export interface DiffState {
  patch: string
  loading: boolean
  error: Error | null
}

async function requestDiff(
  rev: string,
  repo: string,
  path?: string,
  w?: boolean,
  patch?: string,
): Promise<string> {
  if (isTauri()) {
    const { invoke } = await import('@tauri-apps/api/core')
    return invoke<string>('diff', {
      rev,
      repo,
      path: path ?? null,
      w: w ?? false,
    })
  }
  const params = new URLSearchParams({ rev })
  if (repo) params.set('repo', repo)
  if (patch) params.set('patch', patch)
  if (path) params.set('path', path)
  if (w) params.set('w', '1')
  const url = `${getApiOrigin()}/api/diff?${params.toString()}`
  const r = await fetch(url)
  if (!r.ok) throw new Error(`${r.status} ${await r.text()}`)
  return r.text()
}

const batches = new Map<string, ReturnType<typeof createPatchBatch>>()

function fetchDiff(
  rev: string,
  repo: string,
  path: string,
  oldPath?: string | null,
  w?: boolean,
  patch?: string,
): Promise<string> {
  const key = JSON.stringify([rev, repo, w, patch])
  let load = batches.get(key)
  if (!load) {
    load = createPatchBatch((single) => requestDiff(rev, repo, single, w, patch))
    batches.set(key, load)
  }
  return load(path, oldPath)
}

interface RevPair {
  base: string
  head: string
}

function isSpecialRev(rev: string): boolean {
  const u = rev.toUpperCase()
  return u === 'WORKING' || u === 'STAGING' || u === 'STDIN'
}

function resolveRevPair(rev: string): RevPair | null {
  if (isSpecialRev(rev)) return null
  const tripleIdx = rev.indexOf('...')
  if (tripleIdx >= 0) {
    // The backend resolves an "A...B" blob rev to merge-base(A, B), which is
    // the old side a triple-dot diff compares against.
    const base = rev.slice(0, tripleIdx)
    const head = rev.slice(tripleIdx + 3)
    if (isSpecialRev(base) || isSpecialRev(head)) return null
    return { base: rev, head: head || 'HEAD' }
  }
  const doubleIdx = rev.indexOf('..')
  if (doubleIdx >= 0) {
    const base = rev.slice(0, doubleIdx)
    const head = rev.slice(doubleIdx + 2)
    if (isSpecialRev(base) || isSpecialRev(head)) return null
    return { base: base || 'HEAD', head: head || 'HEAD' }
  }
  return { base: `${rev}^`, head: rev }
}

async function fetchBlob(rev: string, repo: string, path: string): Promise<string | null> {
  if (isTauri()) {
    const { invoke } = await import('@tauri-apps/api/core')
    try {
      return await invoke<string>('blob', { rev, repo, path })
    } catch {
      return null
    }
  }
  const params = new URLSearchParams({ rev, repo, path })
  const url = `${getApiOrigin()}/api/blob?${params.toString()}`
  const r = await fetch(url)
  if (r.status === 404) return null
  if (!r.ok) throw new Error(`${r.status} ${await r.text()}`)
  return r.text()
}

export interface FileBlobsState {
  oldText: string | null
  newText: string | null
  available: boolean
  loading: boolean
  error: Error | null
}

export function useFileBlobs(
  rev: string,
  repo: string,
  path: string,
  oldPath: string | null | undefined,
  refreshKey: number = 0,
  patch?: string,
  enabled = true,
): FileBlobsState {
  const [state, setState] = useState<FileBlobsState>({
    oldText: null,
    newText: null,
    available: false,
    loading: true,
    error: null,
  })

  useEffect(() => {
    if (!enabled) {
      setState((s) => ({ ...s, loading: false, error: null }))
      return
    }
    const pair = patch ? null : resolveRevPair(rev)
    if (!pair) {
      setState({
        oldText: null,
        newText: null,
        available: false,
        loading: false,
        error: null,
      })
      return
    }
    let cancelled = false
    setState((s) => ({ ...s, loading: true, error: null }))
    Promise.all([fetchBlob(pair.base, repo, oldPath ?? path), fetchBlob(pair.head, repo, path)])
      .then(([oldText, newText]) => {
        if (cancelled) return
        setState({
          oldText,
          newText,
          available: true,
          loading: false,
          error: null,
        })
      })
      .catch((err: unknown) => {
        if (cancelled) return
        setState({
          oldText: null,
          newText: null,
          available: false,
          loading: false,
          error: err instanceof Error ? err : new Error(String(err)),
        })
      })
    return () => {
      cancelled = true
    }
  }, [rev, repo, refreshKey, path, oldPath, patch, enabled])

  return state
}

export function useDiff(
  rev: string,
  repo: string,
  refreshKey: number,
  path: string,
  oldPath?: string | null,
  w?: boolean,
  patch?: string,
  enabled = true,
): DiffState {
  const [state, setState] = useState<DiffState>({ patch: '', loading: true, error: null })

  useEffect(() => {
    if (!enabled) {
      setState((s) => ({ ...s, loading: false, error: null }))
      return
    }
    let cancelled = false
    setState((s) => ({ ...s, loading: true, error: null }))
    fetchDiff(rev, repo, path, oldPath, w, patch)
      .then((text) => {
        if (cancelled) return
        setState({ patch: text, loading: false, error: null })
      })
      .catch((err: unknown) => {
        if (cancelled) return
        setState({
          patch: '',
          loading: false,
          error: err instanceof Error ? err : new Error(String(err)),
        })
      })
    return () => {
      cancelled = true
    }
  }, [rev, repo, refreshKey, path, oldPath, w, patch, enabled])

  return state
}
