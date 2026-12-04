import { forwardRef, type InputHTMLAttributes, type ReactNode } from 'react'
import * as SelectPrimitive from '@radix-ui/react-select'
import * as SwitchPrimitive from '@radix-ui/react-switch'
import { Check, ChevronDown } from 'lucide-react'
import { useSettingsEntry, useSettingsSection } from '../../core/settingsSearch'
import { cn } from '../../lib/cn'

export function Segmented<T extends string>({
  value,
  onChange,
  options,
  ariaLabel,
  className,
}: {
  value: T
  onChange: (value: T) => void
  options: { value: T; label: ReactNode; title?: string }[]
  ariaLabel?: string
  className?: string
}) {
  return (
    <div
      role="group"
      aria-label={ariaLabel}
      className={cn(
        'inline-flex items-center gap-[calc(var(--space)*0.5)] rounded-[var(--r-md)] border border-subtle bg-[var(--bg-canvas)] p-[calc(var(--space)*0.5)]',
        className,
      )}
    >
      {options.map((option) => {
        const active = option.value === value
        return (
          <button
            key={option.value}
            type="button"
            title={option.title}
            aria-pressed={active}
            onClick={() => onChange(option.value)}
            className={cn(
              'inline-flex h-[calc(var(--icon-btn)-4px)] items-center justify-center gap-[var(--gap-1)] rounded-[var(--r-sm)] px-[var(--gap-2)] text-sm-ui transition-colors duration-100',
              active
                ? 'bg-raised text-primary shadow-[var(--shadow-inset)]'
                : 'text-secondary hover:text-primary',
            )}
          >
            {option.label}
          </button>
        )
      })}
    </div>
  )
}

export function Switch({
  checked,
  onCheckedChange,
  disabled,
  ariaLabel,
}: {
  checked: boolean
  onCheckedChange: (checked: boolean) => void
  disabled?: boolean
  ariaLabel?: string
}) {
  return (
    <SwitchPrimitive.Root
      checked={checked}
      onCheckedChange={onCheckedChange}
      disabled={disabled}
      aria-label={ariaLabel}
      className={cn(
        'relative h-[calc(var(--space)*6)] w-[calc(var(--space)*11)] shrink-0 rounded-full transition-colors duration-150 disabled:opacity-40',
        checked ? 'bg-[var(--brand)]' : 'bg-[var(--border-strong)]',
      )}
    >
      <SwitchPrimitive.Thumb
        className={cn(
          'block h-[calc(var(--space)*5)] w-[calc(var(--space)*5)] rounded-full bg-white shadow-sm transition-transform duration-150',
          checked
            ? 'translate-x-[calc(var(--space)*5.5)]'
            : 'translate-x-[calc(var(--space)*0.5)]',
        )}
      />
    </SwitchPrimitive.Root>
  )
}

export const Input = forwardRef<HTMLInputElement, InputHTMLAttributes<HTMLInputElement>>(
  function Input({ className, ...props }, ref) {
    return (
      <input
        ref={ref}
        className={cn(
          'h-[var(--toolbar-h)] w-full rounded-[var(--r-md)] border border-border bg-raised px-[var(--gap-2)] text-sm-ui text-primary placeholder:text-tertiary focus:border-[var(--accent-focus)] focus:outline-none',
          className,
        )}
        {...props}
      />
    )
  },
)

export function Select({
  value,
  onChange,
  options,
  ariaLabel,
  className,
  disabled,
}: {
  value: string
  onChange: (value: string) => void
  options: { value: string; label: string }[]
  ariaLabel?: string
  className?: string
  disabled?: boolean
}) {
  return (
    <SelectPrimitive.Root
      value={value || undefined}
      onValueChange={onChange}
      disabled={disabled}
    >
      <SelectPrimitive.Trigger
        aria-label={ariaLabel}
        className={cn(
          'inline-flex h-[var(--toolbar-h)] w-full items-center justify-between gap-[var(--gap-2)] rounded-[var(--r-md)] border border-border bg-raised pl-[var(--gap-2)] pr-[var(--gap-1)] text-left text-sm-ui text-primary data-[placeholder]:text-tertiary hover:border-[var(--border-strong)] focus-visible:border-[var(--accent-focus)] disabled:opacity-40',
          className,
        )}
      >
        <SelectPrimitive.Value />
        <SelectPrimitive.Icon>
          <ChevronDown size={14} className="text-tertiary" />
        </SelectPrimitive.Icon>
      </SelectPrimitive.Trigger>
      <SelectPrimitive.Portal>
        <SelectPrimitive.Content
          position="popper"
          sideOffset={6}
          collisionPadding={8}
          className="z-[95] max-h-[min(320px,60vh)] min-w-[var(--radix-select-trigger-width)] overflow-y-auto rounded-[var(--r-lg)] border border-subtle bg-popover p-[var(--gap-1)] text-primary shadow-popover animate-pop-in"
        >
          <SelectPrimitive.Viewport>
            {options.map((option) => (
              <SelectPrimitive.Item
                key={option.value}
                value={option.value}
                className="flex h-[var(--menu-row-h)] cursor-default select-none items-center gap-[var(--gap-1)] rounded-[var(--r-sm)] px-[var(--gap-1)] text-sm-ui outline-none data-[highlighted]:bg-hover data-[state=checked]:bg-selected"
              >
                <span className="grid w-[calc(var(--space)*4)] shrink-0 place-items-center text-accent">
                  <SelectPrimitive.ItemIndicator>
                    <Check size={14} />
                  </SelectPrimitive.ItemIndicator>
                </span>
                <SelectPrimitive.ItemText>{option.label}</SelectPrimitive.ItemText>
              </SelectPrimitive.Item>
            ))}
          </SelectPrimitive.Viewport>
        </SelectPrimitive.Content>
      </SelectPrimitive.Portal>
    </SelectPrimitive.Root>
  )
}

export function Slider({
  value,
  min,
  max,
  step = 1,
  onChange,
  ariaLabel,
  format,
}: {
  value: number
  min: number
  max: number
  step?: number
  onChange: (value: number) => void
  ariaLabel?: string
  format?: (value: number) => string
}) {
  return (
    <span className="inline-flex items-center gap-[var(--gap-2)]">
      <input
        type="range"
        aria-label={ariaLabel}
        value={value}
        min={min}
        max={max}
        step={step}
        onChange={(event) => onChange(Number(event.target.value))}
        className="h-[calc(var(--space)*1)] w-[calc(var(--space)*40)] cursor-default appearance-none rounded-full bg-[var(--border-strong)] accent-[var(--accent-focus)]"
      />
      <span className="w-[calc(var(--space)*14.5)] text-right text-xs-ui tabular-nums text-secondary">
        {format ? format(value) : value}
      </span>
    </span>
  )
}

export function LabeledRow({
  label,
  description,
  children,
  htmlFor,
  tag,
}: {
  label: ReactNode
  description?: ReactNode
  children: ReactNode
  htmlFor?: string
  tag?: ReactNode
}) {
  const section = useSettingsSection()
  const entryId = useSettingsEntry(section, label, description)
  return (
    <div
      data-ui="settings-row"
      data-settings-entry={section ? entryId : undefined}
      className="flex items-start justify-between gap-[var(--gap-4)] border-b border-subtle py-[var(--settings-row-py)] last:border-b-0"
    >
      <div className="min-w-0 max-w-[calc(var(--space)*140)]">
        <label
          htmlFor={htmlFor}
          className="flex items-center gap-[var(--gap-2)] text-sm-ui font-medium text-primary"
        >
          <span>{label}</span>
          {tag}
        </label>
        {description ? (
          <p className="mt-[calc(var(--space)*0.5)] text-xs-ui leading-[1.45] text-secondary">{description}</p>
        ) : null}
      </div>
      <div className="flex shrink-0 items-center gap-[var(--gap-2)]">{children}</div>
    </div>
  )
}
