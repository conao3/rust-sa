import { useEffect, useState, type PointerEvent } from 'react'
import { clsx } from 'clsx'

export interface ResizeHandleProps {
  width: number
  onWidthChange: (next: number) => void
  min?: number
  max?: number
  ariaLabel: string
}

export function ResizeHandle({
  width,
  onWidthChange,
  min = 200,
  max = 900,
  ariaLabel,
}: ResizeHandleProps) {
  const [dragging, setDragging] = useState(false)

  useEffect(() => {
    if (!dragging) return
    const body = document.body
    const prevCursor = body.style.cursor
    const prevUserSelect = body.style.userSelect
    body.style.cursor = 'col-resize'
    body.style.userSelect = 'none'
    return () => {
      body.style.cursor = prevCursor
      body.style.userSelect = prevUserSelect
    }
  }, [dragging])

  const onPointerDown = (e: PointerEvent<HTMLInputElement>) => {
    e.preventDefault()
    const startX = e.clientX
    const startW = width
    setDragging(true)
    const onMove = (ev: globalThis.PointerEvent) => {
      const next = Math.max(min, Math.min(max, startW + (ev.clientX - startX)))
      onWidthChange(next)
    }
    const onUp = () => {
      setDragging(false)
      window.removeEventListener('pointermove', onMove)
      window.removeEventListener('pointerup', onUp)
    }
    window.addEventListener('pointermove', onMove)
    window.addEventListener('pointerup', onUp)
  }

  return (
    <input
      type="range"
      aria-label={ariaLabel}
      min={min}
      max={max}
      value={Math.round(width)}
      onChange={(e) => onWidthChange(e.currentTarget.valueAsNumber)}
      onPointerDown={onPointerDown}
      onKeyDown={(e) => {
        if (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight') return
        e.preventDefault()
        const delta = e.key === 'ArrowLeft' ? -16 : 16
        onWidthChange(Math.max(min, Math.min(max, width + delta)))
      }}
      className={clsx(
        'm-0 w-1 min-w-0 touch-none appearance-none self-stretch cursor-col-resize select-none transition-colors',
        '[&::-webkit-slider-thumb]:appearance-none [&::-moz-range-thumb]:opacity-0',
        dragging ? 'bg-rust' : 'bg-hairline-soft hover:bg-rust',
      )}
    />
  )
}
