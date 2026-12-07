import { useEffect, useRef, type ReactNode } from 'react'
import * as DropdownMenu from '@radix-ui/react-dropdown-menu'
import * as PopoverPrimitive from '@radix-ui/react-popover'
import * as DialogPrimitive from '@radix-ui/react-dialog'
import { Check, ChevronRight } from 'lucide-react'
import { cn } from '../../lib/cn'

export function Menu({
  trigger,
  children,
  open,
  onOpenChange,
  align = 'start',
  side = 'bottom',
  sideOffset = 6,
  className,
  disabled,
}: {
  trigger: ReactNode
  children: ReactNode
  open?: boolean
  onOpenChange?: (open: boolean) => void
  align?: 'start' | 'center' | 'end'
  side?: 'top' | 'right' | 'bottom' | 'left'
  sideOffset?: number
  className?: string
  disabled?: boolean
}) {
  if (disabled) return <>{trigger}</>
  return (
    <DropdownMenu.Root open={open} onOpenChange={onOpenChange} modal={false}>
      <DropdownMenu.Trigger asChild>{trigger}</DropdownMenu.Trigger>
      <DropdownMenu.Portal>
        <DropdownMenu.Content
          data-ui="menu"
          align={align}
          side={side}
          sideOffset={sideOffset}
          className={cn(
            'z-[70] min-w-[calc(var(--space)*50)] rounded-[var(--r-lg)] border border-subtle bg-popover p-[var(--gap-1)] text-primary shadow-popover animate-pop-in',
            className,
          )}
        >
          {children}
        </DropdownMenu.Content>
      </DropdownMenu.Portal>
    </DropdownMenu.Root>
  )
}

export function MenuItem({
  children,
  icon,
  shortcut,
  onSelect,
  disabled,
  danger,
  submenu,
  title,
}: {
  children: ReactNode
  icon?: ReactNode
  shortcut?: string
  onSelect?: () => void
  disabled?: boolean
  danger?: boolean
  submenu?: boolean
  title?: string
}) {
  return (
    <DropdownMenu.Item
      title={title}
      disabled={disabled}
      onSelect={onSelect}
      className={cn(
        'flex h-[var(--menu-row-h)] cursor-default select-none items-center gap-[var(--gap-2)] rounded-[var(--r-sm)] px-[var(--gap-2)] text-sm-ui outline-none data-[disabled]:opacity-40 data-[highlighted]:bg-hover',
        danger && 'text-[var(--diff-del)]',
      )}
    >
      {icon ? <span className="grid w-[calc(var(--space)*4.5)] place-items-center text-secondary">{icon}</span> : null}
      <span className="min-w-0 flex-1 truncate">{children}</span>
      {shortcut ? <span className="text-xs-ui text-tertiary">{shortcut}</span> : null}
      {submenu ? <ChevronRight size={14} className="text-tertiary" /> : null}
    </DropdownMenu.Item>
  )
}

export function MenuCheckboxItem({
  children,
  checked,
  onCheckedChange,
}: {
  children: ReactNode
  checked: boolean
  onCheckedChange?: (checked: boolean) => void
}) {
  return (
    <DropdownMenu.CheckboxItem
      checked={checked}
      onCheckedChange={onCheckedChange}
      className="flex h-[var(--menu-row-h)] cursor-default select-none items-center gap-[var(--gap-2)] rounded-[var(--r-sm)] px-[var(--gap-2)] text-sm-ui outline-none data-[highlighted]:bg-hover"
    >
      <span className="grid w-[calc(var(--space)*4.5)] place-items-center text-accent">
        {checked ? <Check size={14} /> : null}
      </span>
      <span className="min-w-0 flex-1 truncate">{children}</span>
    </DropdownMenu.CheckboxItem>
  )
}

export function MenuLabel({ children }: { children: ReactNode }) {
  return (
    <DropdownMenu.Label className="px-[var(--gap-2)] py-[var(--gap-1)] text-xs-ui font-medium text-tertiary">
      {children}
    </DropdownMenu.Label>
  )
}

export function MenuSeparator() {
  return <DropdownMenu.Separator className="my-[var(--gap-1)] h-px bg-subtle" />
}

export function Popover({
  trigger,
  children,
  open,
  onOpenChange,
  align = 'end',
  side = 'top',
  sideOffset = 8,
  className,
  ariaLabel,
  onEscapeKeyDown,
}: {
  trigger: ReactNode
  children: ReactNode
  open?: boolean
  onOpenChange?: (open: boolean) => void
  align?: 'start' | 'center' | 'end'
  side?: 'top' | 'right' | 'bottom' | 'left'
  sideOffset?: number
  className?: string
  ariaLabel?: string
  onEscapeKeyDown?: (event: KeyboardEvent) => void
}) {
  return (
    <PopoverPrimitive.Root open={open} onOpenChange={onOpenChange} modal={false}>
      <PopoverPrimitive.Trigger asChild>{trigger}</PopoverPrimitive.Trigger>
      <PopoverPrimitive.Portal>
        <PopoverPrimitive.Content
          data-ui="popover"
          aria-label={ariaLabel}
          onEscapeKeyDown={onEscapeKeyDown}
          align={align}
          side={side}
          sideOffset={sideOffset}
          collisionPadding={12}
          className={cn(
            'z-[70] max-h-[min(80vh,640px)] overflow-y-auto rounded-[var(--r-xl)] border border-subtle bg-popover p-[var(--pad-panel)] text-primary shadow-popover animate-pop-in',
            className,
          )}
        >
          {children}
        </PopoverPrimitive.Content>
      </PopoverPrimitive.Portal>
    </PopoverPrimitive.Root>
  )
}

export function Modal({
  open,
  onOpenChange,
  children,
  className,
  labelledBy,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  children: ReactNode
  className?: string
  labelledBy?: string
}) {
  // Dialogs are opened imperatively, so Radix cannot restore focus to the
  // button that opened them; do it for every modal.
  const previousFocus = useRef<HTMLElement | null>(null)
  useEffect(() => {
    if (open) {
      previousFocus.current =
        document.activeElement instanceof HTMLElement ? document.activeElement : null
      return
    }
    const target = previousFocus.current
    previousFocus.current = null
    if (target && document.contains(target)) target.focus()
  }, [open])

  return (
    <DialogPrimitive.Root open={open} onOpenChange={onOpenChange}>
      <DialogPrimitive.Portal>
        <DialogPrimitive.Overlay className="fixed inset-0 z-[90] bg-[var(--scrim)] animate-fade-in" />
        <DialogPrimitive.Content
          data-ui="dialog"
          aria-labelledby={labelledBy}
          onOpenAutoFocus={(event) => {
            // Keep the initial ring off the header button; tab order still
            // starts at the first control on the next Tab press.
            event.preventDefault()
            ;(event.currentTarget as HTMLElement).focus()
          }}
          className={cn(
            'fixed left-1/2 top-1/2 z-[91] -translate-x-1/2 -translate-y-1/2 overflow-hidden rounded-[var(--r-xl)] border border-border bg-popover shadow-popover outline-none animate-dialog-in',
            className,
          )}
        >
          {children}
        </DialogPrimitive.Content>
      </DialogPrimitive.Portal>
    </DialogPrimitive.Root>
  )
}

export const DialogClose = DialogPrimitive.Close
export const DialogTitle = DialogPrimitive.Title
