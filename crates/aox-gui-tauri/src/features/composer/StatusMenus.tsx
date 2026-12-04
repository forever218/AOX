import { Check } from 'lucide-react'
import type { ModelSelection, ProviderCatalogView } from '../../backend/types'
import { Menu, MenuItem, MenuLabel } from '../../components/ui/Overlay'
import { effortLabel, modelOf, PERMISSION_MODES } from '../../lib/catalog'
import { useSessionStore } from '../../stores/sessionStore'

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
  return (
    <span
      className="inline-flex"
      title={
        disabled
          ? 'Open or create a session to change the permission mode'
          : undefined
      }
    >
      <Menu
        disabled={disabled}
        trigger={
          <span>
            {trigger ?? (
              <Chip accent disabled={disabled} title="Permission mode">
                <span className="text-tertiary">·</span>
                {PERMISSION_MODES.find((entry) => entry.value === mode)?.label ?? mode}
              </Chip>
            )}
          </span>
        }
        align="end"
        side="top"
      >
        <MenuLabel>Permission mode</MenuLabel>
        {PERMISSION_MODES.map((entry) => (
          <MenuItem
            key={entry.value}
            onSelect={() => void setPermissionMode(entry.value)}
            icon={entry.value === mode ? <Check size={14} /> : null}
          >
            <span className="flex flex-col">
              <span>{entry.label}</span>
              <span className="text-xs-ui text-tertiary">{entry.description}</span>
            </span>
          </MenuItem>
        ))}
      </Menu>
    </span>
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
  const selectModel = useSessionStore((state) => state.selectModel)
  const model = modelOf(catalog, selection)
  const efforts = model?.reasoning_efforts ?? []
  const effort = selection?.reasoning_effort ?? model?.default_reasoning ?? efforts[0]
  const labels: Record<string, string> = {
    off: 'Off',
    low: 'Low',
    medium: 'Medium',
    high: 'High',
    max: 'Max',
  }
  const label = effort ? (labels[effort] ?? effortLabel(effort)) : '—'

  return (
    <Menu
      trigger={
        <span>
          {trigger ?? (
            <Chip disabled={disabled || efforts.length === 0} title="Reasoning effort">
              {label}
            </Chip>
          )}
        </span>
      }
      align="end"
      side="top"
    >
      <MenuLabel>Reasoning effort</MenuLabel>
      {efforts.length === 0 ? (
        <MenuItem disabled>No effort control for this model</MenuItem>
      ) : (
        efforts.map((value) => (
          <MenuItem
            key={value}
            icon={value === effort ? <Check size={14} /> : null}
            onSelect={() => {
              if (!selection) return
              void selectModel({
                provider: selection.provider,
                model: selection.model,
                reasoning_effort: value,
              })
            }}
          >
            {labels[value] ?? effortLabel(value)}
          </MenuItem>
        ))
      )}
    </Menu>
  )
}
