import { tr } from '../i18n'
import type {
  ModelSelection,
  ModelView,
  ProviderCatalogView,
  ProviderView,
  SelectionView,
} from '../backend/types'

export function selectionOf(
  selection: SelectionView | undefined,
  fallback?: ModelSelection | null,
): ModelSelection | null {
  const record = selection?.selected ?? selection?.last_used
  if (record) {
    return {
      provider: record.provider_id,
      model: record.model_key,
      reasoning_effort: record.reasoning_effort,
    }
  }
  return fallback ?? null
}

export function providerOf(
  catalog: ProviderCatalogView | undefined,
  selection: ModelSelection | null,
): ProviderView | undefined {
  if (!catalog || !selection) return undefined
  return catalog.providers.find((provider) => provider.id === selection.provider)
}

export function modelOf(
  catalog: ProviderCatalogView | undefined,
  selection: ModelSelection | null,
): ModelView | undefined {
  return providerOf(catalog, selection)?.models.find((model) => model.key === selection?.model)
}

export function modelLabel(
  catalog: ProviderCatalogView | undefined,
  selection: ModelSelection | null,
  fallbackProvider?: string,
  fallbackModel?: string,
): string {
  const model = modelOf(catalog, selection)
  if (model) return model.display_name
  if (selection) return selection.model
  if (fallbackModel) return fallbackModel
  return tr('No model')
}

export function providerLabel(
  catalog: ProviderCatalogView | undefined,
  selection: ModelSelection | null,
  fallback?: string,
): string {
  const provider = providerOf(catalog, selection)
  if (provider) return provider.display_name
  return selection?.provider ?? fallback ?? ''
}

export interface ReasoningEffortOption {
  value: 'low' | 'medium' | 'high' | 'xhigh' | 'max'
  label: string
  description: string
  isDefault?: boolean
  hasInfo?: boolean
  infoText?: string
}

export const REASONING_EFFORT_LEVELS: ReasoningEffortOption[] = [
  {
    value: 'low',
    label: 'Low',
    description: 'Quick replies to simple questions',
  },
  {
    value: 'medium',
    label: 'Medium',
    description: 'Light, casual tasks',
  },
  {
    value: 'high',
    label: 'High',
    description: 'Balanced for everyday work',
    isDefault: true,
  },
  {
    value: 'xhigh',
    label: 'Extra',
    description: 'Complex, detailed work',
  },
  {
    value: 'max',
    label: 'Max',
    description: 'The hardest problems. Takes longest.',
    hasInfo: true,
    infoText: 'Uses the maximum thinking budget and latency for deep multi-step reasoning.',
  },
]

export function normalizeEffortValue(effort: string | undefined | null): string {
  if (!effort) return 'high'
  const lower = effort.trim().toLowerCase()
  if (lower === 'extra') return 'xhigh'
  return lower
}

export function effortLabel(effort: string | undefined): string {
  if (!effort) return tr('Off')
  const normalized = normalizeEffortValue(effort)
  if (normalized === 'xhigh') return tr('Extra')
  if (normalized === 'off') return tr('Off')
  const match = REASONING_EFFORT_LEVELS.find((entry) => entry.value === normalized)
  if (match) return tr(match.label)
  return tr(normalized.charAt(0).toUpperCase() + normalized.slice(1))
}

export function contextWindowOf(
  catalog: ProviderCatalogView | undefined,
  selection: ModelSelection | null,
): number | null {
  return modelOf(catalog, selection)?.context_window ?? null
}

export function formatTokens(value: number): string {
  if (value >= 1_000_000) return `${(value / 1_000_000).toFixed(1)}M`
  if (value >= 1_000) return `${(value / 1_000).toFixed(1)}K`
  return String(value)
}

export function formatPrice(price: { input: number; output: number } | undefined): string {
  if (!price) return ''
  return `$${price.input}/$${price.output}`
}

export function modelMeta(model: ModelView): string {
  const parts = [
    `${formatTokens(model.context_window)} / ${formatTokens(model.max_output_tokens)}`,
    model.image_input ? tr('vision') : tr('text'),
  ]
  if (model.price) parts.push(formatPrice(model.price))
  return parts.join(' · ')
}

export const PERMISSION_MODES = [
  { value: 'auto', label: tr('Auto'), description: tr('Auto-approves ordinary, workspace-bounded calls.') },
  { value: 'default', label: tr('Default'), description: tr('Unlisted tools ask before they run.') },
  { value: 'accept_edits', label: tr('Accept edits'), description: tr('File edits are approved automatically.') },
  { value: 'plan', label: tr('Plan'), description: tr('Research only; implementation waits for approval.') },
  {
    value: 'bypass_permissions',
    label: tr('Bypass'),
    description: tr('Every approval check is skipped. Use only in trusted sandboxes.'),
  },
  { value: 'dont_ask', label: tr("Don't ask"), description: tr('Only pre-approved tools may run.') },
] as const

export function permissionLabel(mode: string): string {
  return PERMISSION_MODES.find((entry) => entry.value === mode)?.label ?? mode
}
