import { useEffect, useState } from 'react'

export interface ViewedState {
  viewed: Set<string>
  isViewed: (path: string) => boolean
  toggle: (path: string) => void
}

interface StoredViewed {
  key: string
  viewed: Set<string>
}

function load(key: string): StoredViewed {
  if (typeof window === 'undefined') return { key, viewed: new Set() }
  try {
    const raw = window.localStorage.getItem(key)
    return { key, viewed: new Set(raw ? (JSON.parse(raw) as string[]) : []) }
  } catch {
    return { key, viewed: new Set() }
  }
}

/** Viewed marks for one review. `scope` is the repository path or patch id. */
export function useViewed(scope: string, rev: string): ViewedState {
  const key = `rust-sa:viewed:${JSON.stringify([scope, rev])}`
  const [stored, setStored] = useState(() => load(key))
  let current = stored
  if (stored.key !== key) {
    current = load(key)
    setStored(current)
  }
  const { viewed } = current

  useEffect(() => {
    if (stored.viewed.size === 0) window.localStorage.removeItem(stored.key)
    else window.localStorage.setItem(stored.key, JSON.stringify([...stored.viewed]))
  }, [stored])

  return {
    viewed,
    isViewed: (path) => viewed.has(path),
    toggle: (path) =>
      setStored((prev) => {
        const next = new Set(prev.viewed)
        if (next.has(path)) next.delete(path)
        else next.add(path)
        return { key: prev.key, viewed: next }
      }),
  }
}
