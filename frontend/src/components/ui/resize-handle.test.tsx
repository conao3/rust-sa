// @vitest-environment jsdom
import { cleanup, fireEvent, render } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { ResizeHandle } from './resize-handle'

afterEach(cleanup)

function setup() {
  const onWidthChange = vi.fn()
  const view = render(
    <ResizeHandle width={400} onWidthChange={onWidthChange} ariaLabel="Resize pane" />,
  )
  return { handle: view.getByRole('slider', { name: 'Resize pane' }), onWidthChange }
}

describe('ResizeHandle', () => {
  it('allows keyboard focus and resizes by 16 pixels with the arrow keys', () => {
    const { handle, onWidthChange } = setup()
    expect(handle.tabIndex).toBe(0)
    fireEvent.keyDown(handle, { key: 'ArrowLeft' })
    expect(onWidthChange).toHaveBeenLastCalledWith(384)
    fireEvent.keyDown(handle, { key: 'ArrowRight' })
    expect(onWidthChange).toHaveBeenLastCalledWith(416)
  })

  it('uses the drag distance and clamps the width to the pane limits', () => {
    const { handle, onWidthChange } = setup()
    fireEvent.pointerDown(handle, { clientX: 500 })
    fireEvent.pointerMove(window, { clientX: 525 })
    fireEvent.pointerMove(window, { clientX: 100 })
    fireEvent.pointerMove(window, { clientX: 1100 })
    fireEvent.pointerUp(window)
    fireEvent.pointerMove(window, { clientX: 600 })
    expect(onWidthChange.mock.calls).toEqual([[425], [200], [900]])
  })
})
