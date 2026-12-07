import { useState } from 'react'
import { Check, Info } from 'lucide-react'
import type { ModelSelection, PermissionMode, ProviderCatalogView } from '../../backend/types'
import { BypassConfirm } from '../../components/ui/BypassConfirm'
import { Tooltip } from '../../components/ui/Button'
import { Menu, MenuItem, MenuLabel, Popover } from '../../components/ui/Overlay'
import {
  effortLabel,
  modelOf,
  normalizeEffortValue,
  PERMISSION_MODES,
  REASONING_EFFORT_LEVELS,
} from '../../lib/catalog'
import { cn } from '../../lib/cn'
import { useSessionStore } from '../../stores/sessionStore'
import { tr } from '../../i18n'

function Chip({
  children,
  accent,
  disabled,
  title,
}: {
  children: React.ReactNode
  accent?: boolean
  disabled?: boolean
  title?: string
}) {
  return (
    <button
      type="button"
      disabled={disabled}
      title={title}
      className={`inline-flex h-[var(--statusbar-h)] max-w-[calc(var(--space)*55)] items-center gap-[var(--gap-1)] truncate rounded-[var(--r-sm)] px-[var(--gap-1)] text-sm-ui hover:bg-hover disabled:pointer-events-none disabled:opacity-70 ${
        accent ? 'font-medium text-[var(--accent-mode)]' : 'text-secondary'
      }`}
    >
      {children}
    </button>
  )
}

export function PermissionMenu({
  mode,
  disabled,
  trigger,
}: {
  mode: string
  disabled?: boolean
  trigger?: React.ReactNode
}) {
  const setPermissionMode = useSessionStore((state) => state.setPermissionMode)
  const leavePlanMode = useSessionStore((state) => state.leavePlanMode)
  const [pendingBypass, setPendingBypass] = useState(false)

  const choose = (value: PermissionMode) => {
    if (value === 'bypass_permissions' && mode !== 'bypass_permissions') {
      setPendingBypass(true)
      return
    }
    void setPermissionMode(value, value === 'bypass_permissions')
  }

  return (
    <span className="inline-flex" title={disabled ? 'Available when the turn ends' : undefined}>
      <Menu
        disabled={disabled}
        trigger={
          <span>
            {trigger ?? (
              <Chip accent disabled={disabled} title={tr("Permission mode")}>
                <span className="text-tertiary">·</span>
                {PERMISSION_MODES.find((entry) => entry.value === mode)?.label ?? mode}
              </Chip>
            )}
          </span>
        }
        align="end"
        side="top"
      >
        <MenuLabel>{tr("Permission mode")}</MenuLabel>
        {mode === 'plan' ? (
          <MenuItem onSelect={() => void leavePlanMode()}>{tr("Exit plan mode")}</MenuItem>
        ) : null}
        {PERMISSION_MODES.map((entry) => (
          <MenuItem
            key={entry.value}
            onSelect={() => choose(entry.value)}
            icon={entry.value === mode ? <Check size={14} /> : null}
          >
            <span className="flex flex-col">
              <span>{entry.label}</span>
              <span className="text-xs-ui text-tertiary">{entry.description}</span>
            </span>
          </MenuItem>
        ))}
      </Menu>
      <BypassConfirm
        open={pendingBypass}
        onOpenChange={setPendingBypass}
        onConfirm={() => void setPermissionMode('bypass_permissions', true)}
      />
    </span>
  )
}

export function ReasoningEffortPicker({
  value,
  onChange,
  allowed,
  compact,
}: {
  value?: string | null
  onChange: (effort: string) => void
  allowed?: string[]
  compact?: boolean
}) {
  const normalizedAllowed = (allowed ?? []).map((entry) => normalizeEffortValue(entry))
  const options =
    normalizedAllowed.length > 0
      ? REASONING_EFFORT_LEVELS.filter((entry) => normalizedAllowed.includes(entry.value))
      : REASONING_EFFORT_LEVELS
  const visible = options.length > 0 ? options : REASONING_EFFORT_LEVELS
  const active = normalizeEffortValue(value ?? 'high')

  return (
    <div className="flex flex-col gap-[calc(var(--space)*0.5)]">
      {visible.map((entry) => {
        const selected = active === entry.value
        return (
          <button
            key={entry.value}
            type="button"
            onClick={() => onChange(entry.value)}
            className={cn(
              'flex w-full items-center justify-between gap-[var(--gap-2)] rounded-[var(--r-sm)] text-left transition-colors duration-100 hover:bg-hover',
              compact
                ? 'px-[var(--gap-2)] py-[calc(var(--space)*1.25)]'
                : 'px-[var(--gap-2)] py-[calc(var(--space)*1.5)]',
              selected && 'bg-selected',
            )}
          >
            <div className="min-w-0 flex-1">
              <div className="flex items-center gap-[var(--gap-1)]">
                <span className="text-sm-ui font-semibold text-primary">{tr(entry.label)}</span>
                {entry.isDefault ? (
                  <span className="rounded-full border border-subtle bg-hover px-[var(--gap-1)] py-[1px] text-[11px] font-medium text-secondary">
                    {tr('Default')}
                  </span>
                ) : null}
                {entry.hasInfo && entry.infoText ? (
                  <Tooltip label={tr(entry.infoText)} side="right">
                    <span
                      className="inline-flex text-tertiary hover:text-primary"
                      onClick={(event) => event.stopPropagation()}
                    >
                      <Info size={13} />
                    </span>
                  </Tooltip>
                ) : null}
              </div>
              <div className="mt-[1px] text-xs-ui text-secondary">{tr(entry.description)}</div>
            </div>
            <span className="grid w-[calc(var(--space)*4)] shrink-0 place-items-center text-[var(--accent-focus)]">
              {selected ? <Check size={14} /> : null}
            </span>
          </button>
        )
      })}
    </div>
  )
}

export function EffortMenu({
  selection,
  catalog,
  disabled,
  trigger,
}: {
  selection: ModelSelection | null
  catalog: ProviderCatalogView | undefined
  disabled?: boolean
  trigger?: React.ReactNode
}) {
  const [open, setOpen] = useState(false)
  const selectModel = useSessionStore((state) => state.selectModel)
  const model = modelOf(catalog, selection)
  const efforts = model?.reasoning_efforts ?? []
  const effort = selection?.reasoning_effort ?? model?.default_reasoning ?? efforts[0] ?? 'high'
  const label = selection ? effortLabel(effort) : '—'
  const menuDisabled = disabled || !selection

  return (
    <span className="inline-flex" title={disabled ? 'Available when the turn ends' : undefined}>
      <Popover
        open={menuDisabled ? false : open}
        onOpenChange={(next) => {
          if (!menuDisabled) setOpen(next)
        }}
        trigger={
          <span>
            {trigger ?? (
              <Chip disabled={menuDisabled} title={tr('Reasoning effort')}>
                {label}
              </Chip>
            )}
          </span>
        }
        className="w-[calc(var(--space)*72)] p-[var(--gap-1)]"
        align="end"
        side="top"
      >
        <div className="px-[var(--gap-2)] py-[var(--gap-1)] text-xs-ui font-medium text-tertiary">
          {tr('Reasoning effort')}
        </div>
        <ReasoningEffortPicker
          value={effort}
          allowed={efforts.length > 0 ? efforts : undefined}
          onChange={(next) => {
            if (!selection) return
            void selectModel({
              provider: selection.provider,
              model: selection.model,
              reasoning_effort: next,
            })
            setOpen(false)
          }}
        />
      </Popover>
    </span>
  )
}
