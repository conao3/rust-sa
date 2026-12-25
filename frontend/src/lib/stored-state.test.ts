// @vitest-environment jsdom
import { act, cleanup, renderHook } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { usePreference } from './preference'
import { useViewed } from './viewed'

beforeEach(() => window.localStorage.clear())
afterEach(cleanup)

describe('useViewed', () => {
  it('keeps marks separate per scope and rev when the review changes in place', () => {
    const { result, rerender } = renderHook(({ scope, rev }) => useViewed(scope, rev), {
      initialProps: { scope: '/a', rev: 'HEAD' },
    })
    act(() => result.current.toggle('x.ts'))
    expect(result.current.isViewed('x.ts')).toBe(true)
    rerender({ scope: '/b', rev: 'HEAD' })
    expect(result.current.isViewed('x.ts')).toBe(false)
    rerender({ scope: '/a', rev: 'main' })
    expect(result.current.isViewed('x.ts')).toBe(false)
    rerender({ scope: '/a', rev: 'HEAD' })
    expect(result.current.isViewed('x.ts')).toBe(true)
  })
})

describe('usePreference', () => {
  it('reads a stored value and writes only when it is set', () => {
    window.localStorage.setItem('k', 'split')
    const { result } = renderHook(() => usePreference('k', 'unified'))
    expect(result.current[0]).toBe('split')
    renderHook(() => usePreference('unset', 'fallback'))
    expect(window.localStorage.getItem('unset')).toBeNull()
    act(() => result.current[1]('unified'))
    expect(window.localStorage.getItem('k')).toBe('unified')
  })
})
