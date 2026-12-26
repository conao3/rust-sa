import { describe, expect, it, vi } from 'vitest'
import { createPatchBatch, splitPatch } from './patch-batch'

const section = (oldPath: string, path: string, body = '+x\n') =>
  `diff --git a/${oldPath} b/${path}\n@@ -0,0 +1 @@\n${body}`

describe('splitPatch', () => {
  it('keeps every byte and joins sections of the same file', () => {
    const first = section('a b/c', 'a b/c', '+diff --git a/x b/x\n')
    const second = section('old', 'new')
    const sections = splitPatch(first + second + first)
    expect([...sections.values()]).toEqual([first + first, second])
  })

  it('skips text before the first file and accepts CRLF and empty input', () => {
    const crlf = 'diff --git a/a b/a\r\nnew file mode 100644\r\n'
    expect([...splitPatch(`Subject: x\n\n${crlf}`)]).toEqual([['diff --git a/a b/a', crlf]])
    expect(splitPatch('').size).toBe(0)
    expect(splitPatch('no diff here\n').size).toBe(0)
  })
})

describe('createPatchBatch', () => {
  const paths = Array.from({ length: 50 }, (_, i) => `f${i}`)

  it('shares one request beyond the first 20 files', async () => {
    const whole = paths.map((path) => section(path, path)).join('')
    const fetchPatch = vi.fn(async (path?: string) => (path ? section(path, path) : whole))
    const load = createPatchBatch(fetchPatch)
    expect(await Promise.all(paths.map((path) => load(path)))).toEqual(
      paths.map((path) => section(path, path)),
    )
    expect(fetchPatch.mock.calls).toEqual([...paths.slice(0, 20).map((path) => [path]), []])
  })

  it('finds renames and requests files missing from the whole diff', async () => {
    const fetchPatch = vi.fn(async (path?: string) => path ?? section('old', 'new'))
    const load = createPatchBatch(fetchPatch)
    const [renamed, missing] = await Promise.all([
      ...paths.slice(0, 20).map((path) => load(path)),
      load('new', 'old'),
      load('missing'),
    ]).then((patches) => patches.slice(20))
    expect(renamed).toBe(section('old', 'new'))
    expect(missing).toBe('missing')
  })

  it('falls back to single requests when the whole diff fails', async () => {
    const load = createPatchBatch(async (path) => {
      if (!path || path === 'f30') throw new Error(`failed: ${path}`)
      return path
    })
    const results = await Promise.allSettled(paths.map((path) => load(path)))
    expect(results.filter((result) => result.status === 'rejected')).toHaveLength(1)
    expect(results[49]).toEqual({ status: 'fulfilled', value: 'f49' })
  })
})
