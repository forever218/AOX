import { useEffect, useRef, useState, type ReactNode } from 'react'
import { cn } from '../../lib/cn'
import { tr } from '../../i18n'

export function SplitPane({
  first,
  second,
  ratio,
  min = 0.22,
  max = 0.78,
  reset = 0.42,
  label = tr("Resize panes"),
  orientation = 'horizontal',
  onCommit,
}: {
  first: ReactNode
  second: ReactNode
  ratio: number
  min?: number
  max?: number
  reset?: number
  label?: string
  orientation?: 'horizontal' | 'vertical'
  onCommit?: (ratio: number) => void
}) {
  const container = useRef<HTMLDivElement>(null)
  const dragging = useRef(false)
  const [active, setActive] = useState(false)
  const [live, setLive] = useState(ratio)
  const vertical = orientation === 'vertical'

  useEffect(() => {
    if (!dragging.current) setLive(ratio)
  }, [ratio])

  const clamp = (value: number) => Math.min(max, Math.max(min, value))
  const ratioAt = (clientX: number, clientY: number) => {
    const rect = container.current?.getBoundingClientRect()
    if (!rect) return live
    const size = vertical ? rect.height : rect.width
    if (size <= 0) return live
    const offset = vertical ? clientY - rect.top : clientX - rect.left
    return clamp(offset / size)
  }
  const finish = (value: number) => {
    setLive(value)
    onCommit?.(value)
  }
  const cancel = () => {
    if (!dragging.current) return
    dragging.current = false
    setActive(false)
    setLive(ratio)
  }

  return (
    <div
      ref={container}
      className={cn(
        'flex min-h-0 min-w-0 flex-1',
        vertical ? 'flex-col' : 'flex-row',
        active && (vertical ? 'cursor-row-resize' : 'cursor-col-resize'),
        active && 'select-none',
      )}
    >
      <div style={{ flexBasis: `${live * 100}%` }} className="min-h-0 min-w-0 shrink-0">
        {first}
      </div>
      <div
        data-ui="splitter"
        role="separator"
        aria-orientation={vertical ? 'horizontal' : 'vertical'}
        aria-label={label}
        aria-valuemin={Math.round(min * 100)}
        aria-valuemax={Math.round(max * 100)}
        aria-valuenow={Math.round(live * 100)}
        tabIndex={0}
        onPointerDown={(event) => {
          if (event.button !== 0) return
          event.preventDefault()
          event.currentTarget.setPointerCapture(event.pointerId)
          dragging.current = true
          setActive(true)
          setLive(ratioAt(event.clientX, event.clientY))
        }}
        onPointerMove={(event) => {
          if (!dragging.current) return
          if (event.buttons === 0) {
            cancel()
            return
          }
          setLive(ratioAt(event.clientX, event.clientY))
        }}
        onPointerUp={(event) => {
          if (!dragging.current) return
          dragging.current = false
          setActive(false)
          event.currentTarget.releasePointerCapture(event.pointerId)
          finish(ratioAt(event.clientX, event.clientY))
        }}
        onPointerCancel={cancel}
        onLostPointerCapture={cancel}
        onDoubleClick={() => finish(reset)}
        onKeyDown={(event) => {
          if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return
          const decrease = vertical ? event.key === 'ArrowUp' : event.key === 'ArrowLeft'
          const increase = vertical ? event.key === 'ArrowDown' : event.key === 'ArrowRight'
          if (!decrease && !increase) return
          event.preventDefault()
          finish(clamp(live + (decrease ? -0.02 : 0.02)))
        }}
        className={cn(
          'group relative shrink-0 touch-none',
          vertical
            ? 'h-[calc(var(--space)*2.5)] w-full cursor-row-resize'
            : 'w-[calc(var(--space)*2.5)] cursor-col-resize',
        )}
      >
        <span
          aria-hidden
          className={cn(
            'absolute bg-[var(--border-default)] transition-colors duration-100 group-hover:bg-[var(--accent-focus)]',
            vertical
              ? 'inset-x-0 top-1/2 h-[calc(var(--hairline)*2)] -translate-y-1/2'
              : 'inset-y-0 left-1/2 w-[calc(var(--hairline)*2)] -translate-x-1/2',
            active && 'bg-[var(--accent-focus)]',
          )}
        />
      </div>
      <div className="min-h-0 min-w-0 flex-1">{second}</div>
    </div>
  )
}
