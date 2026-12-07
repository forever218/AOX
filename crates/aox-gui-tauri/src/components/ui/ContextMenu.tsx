import {
  createContext,
  useContext,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type ReactNode,
} from 'react'
import { createPortal } from 'react-dom'
import { cn } from '../../lib/cn'

export interface ContextMenuPoint {
  x: number
  y: number
}

const CloseContext = createContext<() => void>(() => {})

export function ContextMenu({
  point,
  onClose,
  children,
}: {
  point: ContextMenuPoint | null
  onClose: () => void
  children: ReactNode
}) {
  const ref = useRef<HTMLDivElement>(null)
  const [position, setPosition] = useState(point ?? { x: 0, y: 0 })

  useLayoutEffect(() => {
    if (!point || !ref.current) return
    const node = ref.current
    setPosition({
      x: Math.max(8, Math.min(point.x, window.innerWidth - node.offsetWidth - 8)),
      y: Math.max(8, Math.min(point.y, window.innerHeight - node.offsetHeight - 8)),
    })
  }, [point])

  useEffect(() => {
    if (!point) return
    const onPointerDown = () => onClose()
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') onClose()
    }
    window.addEventListener('pointerdown', onPointerDown)
    window.addEventListener('keydown', onKeyDown)
    window.addEventListener('blur', onClose)
    return () => {
      window.removeEventListener('pointerdown', onPointerDown)
      window.removeEventListener('keydown', onKeyDown)
      window.removeEventListener('blur', onClose)
    }
  }, [point, onClose])

  if (!point) return null

  return createPortal(
    <div
      ref={ref}
      role="menu"
      data-ui="context-menu"
      style={{ left: position.x, top: position.y }}
      className="fixed z-[95] min-w-[calc(var(--space)*52)] rounded-[var(--r-lg)] border border-subtle bg-popover p-[var(--gap-1)] text-primary shadow-popover animate-pop-in"
      onPointerDown={(event) => event.stopPropagation()}
      onContextMenu={(event) => event.preventDefault()}
    >
      <CloseContext.Provider value={onClose}>{children}</CloseContext.Provider>
    </div>,
    document.body,
  )
}

export function ContextMenuItem({
  children,
  icon,
  onSelect,
  disabled,
  danger,
}: {
  children: ReactNode
  icon?: ReactNode
  onSelect: () => void
  disabled?: boolean
  danger?: boolean
}) {
  const close = useContext(CloseContext)
  return (
    <button
      type="button"
      role="menuitem"
      disabled={disabled}
      onClick={() => {
        onSelect()
        close()
      }}
      className={cn(
        'flex h-[var(--menu-row-h)] w-full cursor-default select-none items-center gap-[var(--gap-2)] rounded-[var(--r-sm)] px-[var(--gap-2)] text-left text-sm-ui outline-none hover:bg-hover disabled:opacity-40',
        danger && 'text-[var(--diff-del)]',
      )}
    >
      {icon ? (
        <span className="grid w-[calc(var(--space)*4.5)] place-items-center text-secondary">
          {icon}
        </span>
      ) : null}
      <span className="min-w-0 flex-1 truncate">{children}</span>
    </button>
  )
}

export function ContextMenuSeparator() {
  return <div className="my-[var(--gap-1)] h-px bg-subtle" />
}
