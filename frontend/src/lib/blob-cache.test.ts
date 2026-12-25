import { afterEach, expect, it, vi } from 'vitest'
import { clearBlobCache, fetchBlob } from './blob-cache'

afterEach(() => {
  clearBlobCache()
  vi.unstubAllGlobals()
})

it('serves cached blobs until the cache is cleared', async () => {
  let version = 0
  vi.stubGlobal(
    'fetch',
    vi.fn(async () => new Response(`v${(version += 1)}`)),
  )
  expect(await fetchBlob('HEAD', '/repo', 'a')).toBe('v1')
  expect(await fetchBlob('HEAD', '/repo', 'a')).toBe('v1')
  clearBlobCache()
  expect(await fetchBlob('HEAD', '/repo', 'a')).toBe('v2')
})
