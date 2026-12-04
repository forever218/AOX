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
  return 'No model'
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

export function effortLabel(effort: string | undefined): string {
  if (!effort) return 'Off'
  return effort.charAt(0).toUpperCase() + effort.slice(1)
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
    model.image_input ? 'vision' : 'text',
  ]
  if (model.price) parts.push(formatPrice(model.price))
  return parts.join(' · ')
}

export const PERMISSION_MODES = [
  { value: 'auto', label: 'Auto', description: 'Auto-approves ordinary, workspace-bounded calls.' },
  { value: 'default', label: 'Default', description: 'Unlisted tools ask before they run.' },
  { value: 'accept_edits', label: 'Accept edits', description: 'File edits are approved automatically.' },
  { value: 'plan', label: 'Plan', description: 'Research only; implementation waits for approval.' },
  {
    value: 'bypass_permissions',
    label: 'Bypass',
    description: 'Every approval check is skipped. Use only in trusted sandboxes.',
  },
  { value: 'dont_ask', label: "Don't ask", description: 'Only pre-approved tools may run.' },
] as const

export function permissionLabel(mode: string): string {
  return PERMISSION_MODES.find((entry) => entry.value === mode)?.label ?? mode
}
