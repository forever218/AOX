import { useEffect, useMemo, useState } from 'react'
import { Command, useCommandState } from 'cmdk'
import { Check, ChevronDown, Loader2, RefreshCw } from 'lucide-react'
import type { FontFamilyView } from '../../backend/types'
import { tr, uiLocale } from '../../i18n'
import { cn } from '../../lib/cn'
import { BUNDLED_FONT_FAMILIES, fontFamilyCss } from '../../lib/fonts'
import { Popover } from './Overlay'

interface FontOption extends FontFamilyView {
  bundled: boolean
  current: boolean
}

function optionList(
  fonts: FontFamilyView[],
  value: string,
  preferMonospaced: boolean,
  collator: Intl.Collator,
): FontOption[] {
  const map = new Map<string, FontOption>()
  for (const font of BUNDLED_FONT_FAMILIES) {
    map.set(font.family.toLowerCase(), { ...font, bundled: true, current: false })
  }
  for (const font of fonts) {
    const key = font.family.toLowerCase()
    if (map.has(key)) continue
    map.set(key, { ...font, bundled: false, current: false })
  }
  const options = [...map.values()]
  const normalized = value.trim().toLowerCase()
  const current = normalized
    ? options.find(
        (option) =>
          option.family.toLowerCase() === normalized ||
          option.display.toLowerCase() === normalized,
      )
    : undefined
  if (current) {
    current.current = true
  } else if (value.trim()) {
    options.push({
      family: value.trim(),
      display: tr("{family} (current)", { family: value.trim() }),
      monospaced: false,
      bundled: false,
      current: true,
    })
  }
  return options.sort((left, right) => {
    if (left.current !== right.current) return left.current ? -1 : 1
    if (preferMonospaced && left.monospaced !== right.monospaced) {
      return left.monospaced ? -1 : 1
    }
    if (left.bundled !== right.bundled) return left.bundled ? -1 : 1
    return collator.compare(left.display, right.display)
  })
}

function PreviewLine({ fallback }: { fallback: string }) {
  const selected = useCommandState((state) => state.value)
  const family = selected || fallback
  return (
    <div className="flex shrink-0 items-center gap-[var(--gap-2)] border-b border-subtle px-[var(--gap-2)] py-[var(--gap-2)]">
      <span
        className="min-w-0 flex-1 truncate text-base-ui text-primary"
        style={{ fontFamily: fontFamilyCss(family) }}
      >
        Aa 中文示例 0123
      </span>
      <span className="max-w-[calc(var(--space)*42)] shrink-0 truncate text-xs-ui text-tertiary">
        {family}
      </span>
    </div>
  )
}

export function FontPicker({
  value,
  fonts,
  loading,
  error,
  onRefresh,
  onChange,
  placeholder,
  ariaLabel,
  className,
  preferMonospaced = false,
}: {
  value: string
  fonts: FontFamilyView[]
  loading?: boolean
  error?: string | null
  onRefresh?: () => void
  onChange: (family: string) => void
  placeholder?: string
  ariaLabel?: string
  className?: string
  preferMonospaced?: boolean
}) {
  const [open, setOpen] = useState(false)
  const [query, setQuery] = useState('')
  const collator = useMemo(
    () =>
      new Intl.Collator(uiLocale === 'zh-CN' ? 'zh-Hans-CN' : 'en-US', {
        sensitivity: 'base',
      }),
    [],
  )
  const options = useMemo(
    () => optionList(fonts, value, preferMonospaced, collator),
    [fonts, value, preferMonospaced, collator],
  )
  const current = options.find((option) => option.current)
  const bundled = options.filter((option) => option.bundled)
  const system = options.filter((option) => !option.bundled)
  const groups = current && !current.bundled
    ? [
        { id: 'system', title: tr("System fonts"), fonts: system },
        { id: 'bundled', title: tr("Bundled"), fonts: bundled },
      ]
    : [
        { id: 'bundled', title: tr("Bundled"), fonts: bundled },
        { id: 'system', title: tr("System fonts"), fonts: system },
      ]
  const label = current?.display ?? value.trim()

  useEffect(() => {
    if (!open) setQuery('')
  }, [open])

  const choose = (family: string) => {
    onChange(family)
    setOpen(false)
  }

  return (
    <Popover
      open={open}
      onOpenChange={setOpen}
      side="bottom"
      align="end"
      ariaLabel={tr("Fonts")}
      onEscapeKeyDown={(event) => {
        if (event.isComposing || event.keyCode === 229) event.preventDefault()
      }}
      className="z-[95] w-[calc(var(--space)*100)] max-h-[var(--radix-popover-content-available-height,80vh)] overflow-hidden p-0"
      trigger={
        <button
          type="button"
          aria-label={ariaLabel ? `${ariaLabel}: ${label || placeholder || ''}` : label}
          aria-haspopup="dialog"
          className={cn(
            'inline-flex h-[var(--toolbar-h)] w-full items-center justify-between gap-[var(--gap-2)] rounded-[var(--r-md)] border border-border bg-raised pl-[var(--gap-2)] pr-[var(--gap-1)] text-left text-sm-ui text-primary hover:border-[var(--border-strong)] focus-visible:border-[var(--accent-focus)]',
            className,
          )}
        >
          <span className={cn('min-w-0 truncate', !current && 'text-tertiary')}>
            {label || placeholder}
          </span>
          <span className="flex shrink-0 items-center gap-[var(--gap-1)]">
            <span
              aria-hidden
              className="text-sm-ui text-secondary"
              style={{ fontFamily: fontFamilyCss(current?.family ?? value) }}
            >
              Aa 中
            </span>
            <ChevronDown size={14} className="text-tertiary" />
          </span>
        </button>
      }
    >
      <Command
        loop
        label={tr("Fonts")}
        className="flex min-h-0 max-h-full flex-col overflow-hidden rounded-[var(--r-lg)]"
        style={{ maxHeight: 'var(--radix-popover-content-available-height, 80vh)' }}
      >
        <div className="flex shrink-0 items-center gap-[var(--gap-1)] border-b border-subtle px-[var(--gap-2)]">
          <Command.Input
            autoFocus
            value={query}
            onValueChange={setQuery}
            placeholder={tr("Search fonts")}
            className="h-[var(--toolbar-h)] min-w-0 flex-1 bg-transparent text-sm-ui text-primary outline-none placeholder:text-tertiary"
          />
          {loading ? (
            <Loader2 size={13} className="shrink-0 animate-spin text-tertiary" />
          ) : onRefresh ? (
            <button
              type="button"
              aria-label={tr("Refresh fonts")}
              title={tr("Refresh fonts")}
              onClick={onRefresh}
              className="grid h-[calc(var(--space)*6)] w-[calc(var(--space)*6)] shrink-0 place-items-center rounded-[var(--r-sm)] text-tertiary hover:bg-hover hover:text-primary"
            >
              <RefreshCw size={13} />
            </button>
          ) : null}
        </div>
        <PreviewLine fallback={current?.family ?? value} />
        {error ? (
          <div className="flex shrink-0 items-center gap-[var(--gap-1)] border-b border-subtle px-[var(--gap-2)] py-[var(--gap-1)] text-xs-ui text-[var(--diff-del)]">
            <span className="min-w-0 flex-1 truncate">
              {tr("Could not load system fonts.")}
            </span>
            {onRefresh ? (
              <button
                type="button"
                onClick={onRefresh}
                className="shrink-0 text-[var(--accent-focus)] hover:underline"
              >
                {tr("Retry")}
              </button>
            ) : null}
          </div>
        ) : null}
        <Command.List className="min-h-0 flex-1 overflow-y-auto overscroll-contain p-[var(--gap-1)]">
          <Command.Empty className="px-[var(--gap-2)] py-[var(--gap-3)] text-sm-ui text-tertiary">
            {loading ? tr("Loading fonts…") : tr("No fonts match.")}
          </Command.Empty>
          {groups.map((group) =>
            group.fonts.length === 0 ? null : (
              <Command.Group
                key={group.id}
                heading={group.title}
                className="[&_[cmdk-group-heading]]:px-[var(--gap-1)] [&_[cmdk-group-heading]]:py-[var(--gap-1)] [&_[cmdk-group-heading]]:text-xs-ui [&_[cmdk-group-heading]]:text-tertiary"
              >
                {group.fonts.map((font) => (
                  <Command.Item
                    key={font.family}
                    value={font.family}
                    keywords={[font.display, font.monospaced ? 'mono monospace' : '']}
                    aria-current={font.current ? 'true' : undefined}
                    onSelect={() => choose(font.family)}
                    className="flex h-[var(--menu-row-h)] cursor-default items-center gap-[var(--gap-1)] rounded-[var(--r-sm)] px-[var(--gap-1)] text-sm-ui text-secondary data-[selected=true]:bg-hover data-[selected=true]:text-primary"
                  >
                    <span className="grid w-[calc(var(--space)*4)] shrink-0 place-items-center text-accent">
                      {font.current ? <Check size={14} /> : null}
                    </span>
                    <span className="min-w-0 flex-1 truncate text-primary">
                      {font.display}
                    </span>
                    {font.display !== font.family ? (
                      <span className="max-w-[calc(var(--space)*36)] shrink-0 truncate text-xs-ui text-tertiary">
                        {font.family}
                      </span>
                    ) : null}
                    {font.monospaced ? (
                      <span className="shrink-0 rounded-[var(--r-xs)] bg-selected px-[var(--gap-1)] text-xs-ui text-tertiary">
                        {tr("Mono")}
                      </span>
                    ) : null}
                  </Command.Item>
                ))}
              </Command.Group>
            ),
          )}
          {loading && !query.trim() && fonts.length === 0 ? (
            <div className="px-[var(--gap-2)] py-[var(--gap-3)] text-sm-ui text-tertiary">
              {tr("Loading fonts…")}
            </div>
          ) : null}
        </Command.List>
      </Command>
    </Popover>
  )
}
