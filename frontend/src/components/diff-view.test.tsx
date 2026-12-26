// @vitest-environment jsdom
import { cleanup, render, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { DiffView } from './diff-view'

vi.mock('@pierre/diffs/react', () => ({ FileDiff: () => null, PatchDiff: () => null }))

const requests: URL[] = []

beforeEach(() => {
  requests.length = 0
  vi.stubGlobal(
    'IntersectionObserver',
    class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  )
  vi.stubGlobal('fetch', async (input: string) => {
    const url = new URL(input)
    requests.push(url)
    const path = url.searchParams.get('path')
    return new Response(
      path
        ? patch(path)
        : files(25)
            .map((f) => patch(f.path))
            .join(''),
    )
  })
})

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

const files = (count: number) => Array.from({ length: count }, (_, i) => ({ path: `f${i}.txt` }))

const patch = (name: string) => `diff --git a/${name} b/${name}\n@@ -0,0 +1 @@\n+needle\n`

const blobs = () =>
  requests
    .filter((url) => url.pathname === '/api/blob')
    .map((url) => [url.searchParams.get('rev'), url.searchParams.get('path')])

it('searches every file of a shared link without the deferred load', async () => {
  const view = render(
    <DiffView
      rev="working"
      repo="/repo"
      refreshKey={0}
      files={files(25)}
      search={{ query: 'needle', hit: 0 }}
    />,
  )
  await waitFor(() => expect(view.getByText('1 / 25')).toBeTruthy(), { timeout: 1000 })
  expect(requests).toHaveLength(21)
})

it('loads the old side of a renamed file from its old path', async () => {
  render(
    <DiffView
      rev="HEAD"
      repo="/repo"
      refreshKey={0}
      files={[{ path: 'new.txt', oldPath: 'old.txt', status: 'renamed' }]}
    />,
  )
  await waitFor(() =>
    expect(blobs()).toEqual([
      ['HEAD^', 'old.txt'],
      ['HEAD', 'new.txt'],
    ]),
  )
})
