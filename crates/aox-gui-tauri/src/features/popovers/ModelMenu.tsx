import { useMemo, useState } from 'react'
import { Check, ShieldAlert } from 'lucide-react'
import type { ModelSelection, ModelView, ProviderCatalogView } from '../../backend/types'
import { Popover } from '../../components/ui/Overlay'
import { Input } from '../../components/ui/Controls'
import { cn } from '../../lib/cn'
import { effortLabel, modelMeta } from '../../lib/catalog'
import { t, tr } from '../../i18n'
import { useSessionStore } from '../../stores/sessionStore'

function matches(model: ModelView, provider: string, query: string): boolean {
  if (!query) return true
  const haystack = `${model.display_name} ${model.key} ${model.model} ${provider}`.toLowerCase()
  return query
    .toLowerCase()
    .split(/\s+/)
    .filter(Boolean)
    .every((part) => haystack.includes(part))
}

export function ModelMenu({
  trigger,
  catalog,
  selection,
  disabled,
}: {
  trigger: React.ReactNode
  catalog: ProviderCatalogView | undefined
  selection: ModelSelection | null
  disabled?: boolean
}) {
  const [open, setOpen] = useState(false)
  const [query, setQuery] = useState('')
  const selectModel = useSessionStore((state) => state.selectModel)
  const setDefaultModel = useSessionStore((state) => state.setDefaultModel)
  const defaultModel = useSessionStore((state) => state.defaultModel)
  const current = selection

  const providers = useMemo(() => {
    if (!catalog) return []
    return catalog.providers
      .map((provider) => ({
        ...provider,
        models: provider.models.filter((model) => matches(model, provider.display_name, query)),
      }))
      .filter((provider) => provider.models.length > 0)
  }, [catalog, query])

  const choose = async (providerId: string, model: ModelView) => {
    const effort =
      current?.provider === providerId && current.model === model.key
        ? current.reasoning_effort
        : model.default_reasoning ?? model.reasoning_efforts[0]
    await selectModel({
      provider: providerId,
      model: model.key,
      ...(effort ? { reasoning_effort: effort } : {}),
    })
    setOpen(false)
  }

  return (
    <span className="inline-flex min-w-0" title={disabled ? 'Available when the turn ends' : undefined}>
      <Popover
        open={open}
        onOpenChange={(next) => {
          setOpen(next)
          if (!next) setQuery('')
        }}
        trigger={
          <button
            type="button"
            disabled={disabled}
            className="statusbar-model inline-flex h-[var(--statusbar-h)] min-w-0 max-w-[calc(var(--space)*52)] items-center gap-[var(--gap-1)] overflow-hidden rounded-[var(--r-sm)] px-[var(--gap-1)] text-sm-ui text-secondary hover:bg-hover hover:text-primary disabled:pointer-events-none disabled:opacity-60"
          >
            {trigger}
          </button>
        }
      className="w-[calc(var(--space)*100)] p-0"
      align="end"
      side="top"
    >
      <div className="border-b border-subtle p-[var(--pad-panel)]">
        <Input
          autoFocus
          value={query}
          onChange={(event) => setQuery(event.target.value)}
          placeholder={t.modelPicker}
          className="h-[var(--statusbar-h)]"
        />
      </div>
      <div className="max-h-[min(52vh,420px)] overflow-y-auto p-[var(--gap-1)]">
        {providers.length === 0 ? (
          <div className="px-[var(--gap-2)] py-[var(--gap-3)] text-sm-ui text-tertiary">
            {catalog ? t.noMatches : t.noModels}
          </div>
        ) : (
          providers.map((provider) => (
            <section key={provider.id} className="mb-[var(--gap-1)]">
              <div className="flex items-center gap-[var(--gap-1)] px-[var(--gap-2)] py-[var(--gap-1)] text-xs-ui font-medium text-tertiary">
                {provider.display_name}
                {provider.status !== 'ready' ? (
                  <span className="inline-flex items-center gap-[calc(var(--space)*0.75)] text-[var(--diff-del)]">
                    <ShieldAlert size={11} /> {provider.status.replace('_', ' ')}
                  </span>
                ) : null}
              </div>
              {provider.models.map((model) => {
                const active =
                  current?.provider === provider.id && current.model === model.key
                const unavailable = model.status === 'unavailable' || provider.status !== 'ready'
                return (
                  <button
                    key={model.key}
                    type="button"
                    disabled={unavailable}
                    onClick={() => void choose(provider.id, model)}
                    className={cn(
                      'flex min-h-[var(--toolbar-h)] w-full items-center gap-[var(--gap-2)] rounded-[var(--r-sm)] px-[var(--gap-2)] py-[var(--gap-1)] text-left hover:bg-hover disabled:opacity-50',
                      active && 'bg-selected',
                    )}
                  >
                    <span className="grid w-[calc(var(--space)*4)] shrink-0 place-items-center text-accent">
                      {active ? <Check size={14} /> : null}
                    </span>
                    <span className="min-w-0 flex-1">
                      <span className="block truncate text-sm-ui text-primary">
                        {model.display_name}
                        {model.reasoning_efforts.length > 0 ? (
                          <span className="ml-[var(--gap-2)] text-xs-ui text-tertiary">
                            {effortLabel(model.default_reasoning)}
                          </span>
                        ) : null}
                      </span>
                      <span className="block truncate text-xs-ui text-tertiary">
                        {modelMeta(model)}
                      </span>
                    </span>
                    {unavailable ? (
                      <span className="shrink-0 text-xs-ui text-tertiary">{t.unavailable}</span>
                    ) : null}
                  </button>
                )
              })}
            </section>
          ))
        )}
      </div>
      <div className="flex items-center justify-between gap-[var(--gap-2)] border-t border-subtle px-[var(--pad-panel)] py-[var(--gap-2)]">
        <span className="min-w-0 truncate text-xs-ui text-tertiary">
          {defaultModel
            ? tr("Default: {model}", {
                model: `${defaultModel.provider} / ${defaultModel.model}`,
              })
            : tr("No saved default")}
        </span>
        <button
          type="button"
          disabled={!selection}
          onClick={() => {
            if (!selection) return
            void setDefaultModel(selection)
            setOpen(false)
          }}
          className="shrink-0 rounded-[var(--r-sm)] px-[var(--gap-1)] py-[calc(var(--space)*0.5)] text-xs-ui text-secondary hover:bg-hover hover:text-primary disabled:opacity-40"
        >
          {tr("Set as default")}
        </button>
      </div>
      </Popover>
    </span>
  )
}
