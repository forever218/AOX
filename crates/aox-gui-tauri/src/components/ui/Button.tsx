import { forwardRef, type ButtonHTMLAttributes } from 'react'
import * as TooltipPrimitive from '@radix-ui/react-tooltip'
import { cn } from '../../lib/cn'

export function TooltipProvider({ children }: { children: React.ReactNode }) {
  return (
    <TooltipPrimitive.Provider delayDuration={500} skipDelayDuration={200}>
      {children}
    </TooltipPrimitive.Provider>
  )
}

export function Tooltip({
  label,
  children,
  side = 'bottom',
}: {
  label: string
  children: React.ReactNode
  side?: 'top' | 'right' | 'bottom' | 'left'
}) {
  return (
    <TooltipPrimitive.Root>
      <TooltipPrimitive.Trigger asChild>{children}</TooltipPrimitive.Trigger>
      <TooltipPrimitive.Portal>
        <TooltipPrimitive.Content
          side={side}
          sideOffset={6}
          className="z-[80] max-w-[calc(var(--space)*70)] rounded-[var(--r-sm)] border border-subtle bg-raised px-[var(--gap-2)] py-[var(--gap-1)] text-xs-ui text-secondary shadow-popover"
        >
          {label}
        </TooltipPrimitive.Content>
      </TooltipPrimitive.Portal>
    </TooltipPrimitive.Root>
  )
}

export const IconButton = forwardRef<
  HTMLButtonElement,
  ButtonHTMLAttributes<HTMLButtonElement> & {
    label: string
    tooltip?: string
    active?: boolean
    tone?: 'default' | 'danger'
  }
>(function IconButton(
  { label, tooltip, active, tone = 'default', className, children, ...props },
  ref,
) {
  const button = (
    <button
      ref={ref}
      type="button"
      aria-label={label}
      aria-pressed={active}
      className={cn(
        'grid h-[var(--icon-btn)] w-[var(--icon-btn)] shrink-0 place-items-center rounded-[var(--r-sm)] text-secondary transition-colors duration-100 hover:bg-hover hover:text-primary disabled:pointer-events-none disabled:opacity-40',
        active && 'bg-selected text-primary',
        tone === 'danger' && 'hover:bg-[var(--window-close)] hover:text-white',
        className,
      )}
      {...props}
    >
      {children}
    </button>
  )
  if (!tooltip) return button
  return <Tooltip label={tooltip}>{button}</Tooltip>
})

export const Button = forwardRef<
  HTMLButtonElement,
  ButtonHTMLAttributes<HTMLButtonElement> & {
    variant?: 'default' | 'primary' | 'ghost' | 'danger'
    size?: 'sm' | 'md'
  }
>(function Button({ variant = 'default', size = 'md', className, children, ...props }, ref) {
  return (
    <button
      ref={ref}
      type="button"
      className={cn(
        'inline-flex items-center justify-center gap-[var(--gap-1)] rounded-[var(--r-md)] border font-medium transition-colors duration-100 disabled:pointer-events-none disabled:opacity-40',
        size === 'sm'
          ? 'h-[calc(var(--icon-btn)-4px)] px-[var(--gap-2)] text-sm-ui'
          : 'h-[var(--toolbar-h)] px-[var(--gap-3)] text-sm-ui',
        variant === 'default' &&
          'border-border bg-raised text-primary hover:bg-hover',
        variant === 'primary' &&
          'border-transparent bg-[var(--text-primary)] text-[var(--bg-canvas)] hover:opacity-90',
        variant === 'ghost' && 'border-transparent text-secondary hover:bg-hover hover:text-primary',
        variant === 'danger' &&
          'border-transparent bg-[var(--diff-del)] text-white hover:opacity-90',
        className,
      )}
      {...props}
    >
      {children}
    </button>
  )
})
