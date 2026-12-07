import { useEffect, useMemo, useRef, useState } from 'react'
import { Search, X } from 'lucide-react'
import { Modal } from '../../components/ui/Overlay'
import { IconButton } from '../../components/ui/Button'
import { registry } from '../../core/modules'
import { SettingsSectionContext, useSettingsSearchStore } from '../../core/settingsSearch'
import { cn } from '../../lib/cn'
import { t, tr } from '../../i18n'
import { usePrefsStore } from '../../stores/prefsStore'
import { useUiStore } from '../../stores/uiStore'

function Highlight({ text, query }: { text: string; query: string }) {
  const needle = query.trim()
  const index = needle ? text.toLowerCase().indexOf(needle.toLowerCase()) : -1
  if (index < 0) return <>{text}</>
  return (
    <>
      {text.slice(0, index)}
      <mark className="rounded-[var(--r-xs)] bg-selected px-[calc(var(--space)*0.25)] text-primary">
        {text.slice(index, index + needle.length)}
      </mark>
      {text.slice(index + needle.length)}
    </>
  )
}

export function SettingsModal() {
  const open = useUiStore((state) => state.settingsOpen)
  const setOpen = useUiStore((state) => state.setSettingsOpen)
  const activeId = usePrefsStore((state) => state.settingsSection)
  const setActive = usePrefsStore((state) => state.setSettingsSection)
  const entries = useSettingsSearchStore((state) => state.entries)
  const [query, setQuery] = useState('')
  const contentRef = useRef<HTMLDivElement>(null)
  const sections = registry.settings()

  useEffect(() => {
    if (!open) setQuery('')
  }, [open])

  useEffect(() => {
    if (open && sections.length > 0 && !sections.some((section) => section.id === activeId)) {
      setActive(sections[0].id)
    }
  }, [open, sections, activeId, setActive])

  useEffect(() => {
    contentRef.current?.scrollTo({ top: 0 })
  }, [activeId])

  const groups = useMemo(() => {
    const order: string[] = []
    for (const section of sections) {
      if (!order.includes(section.group)) order.push(section.group)
    }
    return order
  }, [sections])

  const active = sections.find((section) => section.id === activeId) ?? sections[0]
  const needle = query.trim().toLowerCase()
  const titleOf = (id: string) => sections.find((section) => section.id === id)?.title ?? id
  const orderOf = (id: string) => sections.findIndex((section) => section.id === id)
  const hits = needle
    ? Object.values(entries)
        .filter(
          (entry) =>
            sections.some((section) => section.id === entry.section) &&
            (entry.label.toLowerCase().includes(needle) ||
              entry.description.toLowerCase().includes(needle)),
        )
        .sort(
          (left, right) =>
            orderOf(left.section) - orderOf(right.section) ||
            left.label.localeCompare(right.label),
        )
    : []

  const openHit = (section: string, entryId: string) => {
    setActive(section)
    setQuery('')
    window.setTimeout(() => {
      document
        .querySelector(`[data-settings-entry="${entryId}"]`)
        ?.scrollIntoView({ block: 'center' })
    }, 60)
  }

  return (
    <Modal
      open={open}
      onOpenChange={setOpen}
      labelledBy="settings-title"
      className="flex h-[min(800px,calc(100vh-64px))] w-[min(1020px,calc(100vw-64px))] flex-col"
    >
      <div className="flex h-[var(--modal-header-h)] min-h-[var(--modal-header-h)] items-center justify-between border-b border-subtle px-[var(--gap-6)]">
        <h2 id="settings-title" className="text-xl-ui font-semibold text-primary">
          {t.settings}
        </h2>
        <IconButton label={t.close} tooltip={t.close} onClick={() => setOpen(false)}>
          <X size={17} />
        </IconButton>
      </div>
      <div className="flex min-h-0 flex-1">
        <nav className="flex w-[var(--settings-nav-w)] shrink-0 flex-col gap-[var(--gap-2)] overflow-y-auto border-r border-subtle p-[var(--gap-3)]">
          <label className="flex h-[var(--toolbar-h)] items-center gap-[var(--gap-1)] rounded-[var(--r-md)] border border-subtle bg-canvas px-[var(--gap-2)] focus-within:border-[var(--accent-focus)]">
            <Search size={14} className="shrink-0 text-tertiary" />
            <input
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              placeholder={t.settingsSearch}
              className="min-w-0 flex-1 bg-transparent text-sm-ui text-primary placeholder:text-tertiary"
            />
            {query ? (
              <button
                type="button"
                aria-label={t.close}
                onClick={() => setQuery('')}
                className="grid h-[calc(var(--space)*4.5)] w-[calc(var(--space)*4.5)] shrink-0 place-items-center rounded-[var(--r-sm)] text-tertiary hover:bg-hover hover:text-primary"
              >
                <X size={12} />
              </button>
            ) : null}
          </label>
          {groups.map((group) => {
            const rows = sections.filter((section) => section.group === group)
            return (
              <div key={group}>
                <div className="mb-[var(--gap-1)] mt-[var(--gap-2)] px-[var(--gap-1)] text-xs-ui font-medium uppercase tracking-[0.03em] text-tertiary">
                  {group}
                </div>
                <div className="flex flex-col gap-[calc(var(--space)*0.5)]">
                  {rows.map((section) => {
                    const Icon = section.icon
                    const selected = !needle && active?.id === section.id
                    return (
                      <button
                        key={section.id}
                        type="button"
                        onClick={() => {
                          setActive(section.id)
                          setQuery('')
                        }}
                        className={cn(
                          'flex h-[var(--toolbar-h)] items-center gap-[var(--gap-2)] rounded-[var(--r-md)] px-[var(--gap-2)] text-left text-sm-ui transition-colors',
                          selected
                            ? 'bg-selected text-primary'
                            : 'text-secondary hover:bg-hover hover:text-primary',
                        )}
                      >
                        {Icon ? <Icon size={16} className="shrink-0" /> : null}
                        <span className="truncate">{section.title}</span>
                      </button>
                    )
                  })}
                </div>
              </div>
            )
          })}
        </nav>
        <div ref={contentRef} className="min-w-0 flex-1 overflow-y-auto p-[var(--gap-6)]">
          {needle ? (
            <div>
              <div className="text-xs-ui font-medium uppercase tracking-[0.04em] text-tertiary">
                {tr("{count} results for “{query}”", { count: hits.length, query: query.trim() })}
              </div>
              {hits.length === 0 ? (
                <p className="mt-[var(--gap-3)] text-sm-ui text-secondary">{t.noMatches}</p>
              ) : (
                <div className="mt-[var(--gap-2)] flex flex-col">
                  {hits.map((entry) => (
                    <button
                      key={entry.id}
                      type="button"
                      onClick={() => openHit(entry.section, entry.id)}
                      className="flex flex-col gap-[calc(var(--space)*0.5)] border-b border-subtle px-[var(--gap-1)] py-[var(--gap-3)] text-left last:border-b-0 hover:bg-hover"
                    >
                      <span className="text-xs-ui text-tertiary">{titleOf(entry.section)}</span>
                      <span className="text-sm-ui font-medium text-primary">
                        <Highlight text={entry.label} query={query} />
                      </span>
                      {entry.description ? (
                        <span className="max-w-[calc(var(--space)*160)] text-xs-ui leading-[1.45] text-secondary">
                          <Highlight text={entry.description} query={query} />
                        </span>
                      ) : null}
                    </button>
                  ))}
                </div>
              )}
            </div>
          ) : null}
          <div className={needle ? 'hidden' : undefined}>
            {sections.map((section) => (
              <div key={section.id} hidden={active?.id !== section.id}>
                <SettingsSectionContext.Provider value={section.id}>
                  <section.Component />
                </SettingsSectionContext.Provider>
              </div>
            ))}
          </div>
        </div>
      </div>
    </Modal>
  )
}
