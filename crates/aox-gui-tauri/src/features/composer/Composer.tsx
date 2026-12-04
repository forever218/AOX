import { useEffect, useRef, useState } from 'react'
import {
  ArrowUp,
  AtSign,
  Clock3,
  FileText,
  Paperclip,
  Plus,
  SlashSquare,
  Square,
  X,
} from 'lucide-react'
import { IconButton } from '../../components/ui/Button'
import { Menu, MenuItem, MenuLabel, MenuSeparator } from '../../components/ui/Overlay'
import { cn } from '../../lib/cn'
import { t } from '../../i18n/en'
import { isTauri } from '../../backend'
import { useSessionStore } from '../../stores/sessionStore'
import { useUiStore } from '../../stores/uiStore'
import { usePrefsStore } from '../../stores/prefsStore'
import { PendingCards } from './PendingCards'
import { StatusBar } from './StatusBar'

const cssPx = (name: string, fallback: number): number => {
  if (typeof window === 'undefined') return fallback
  const value = parseFloat(getComputedStyle(document.documentElement).getPropertyValue(name))
  return Number.isFinite(value) ? value : fallback
}

export function Composer() {
  const activeSessionId = useSessionStore((state) => state.activeSessionId)
  const snapshot = useSessionStore((state) =>
    state.activeSessionId ? state.snapshots[state.activeSessionId] : undefined,
  )
  const drafts = useSessionStore((state) => state.drafts)
  const send = useSessionStore((state) => state.send)
  const interrupt = useSessionStore((state) => state.interrupt)
  const setDraft = useSessionStore((state) => state.setDraft)
  const composerInsert = useUiStore((state) => state.composerInsert)
  const setSettingsOpen = useUiStore((state) => state.setSettingsOpen)
  const setSettingsSection = usePrefsStore((state) => state.setSettingsSection)
  const textarea = useRef<HTMLTextAreaElement>(null)
  const key = activeSessionId ?? '__new__'
  const [text, setText] = useState(drafts[key] ?? '')
  const [attachments, setAttachments] = useState<string[]>([])

  const running = snapshot?.status === 'running'
  const blocked = Boolean(
    snapshot?.conversation.pending_approval || snapshot?.conversation.pending_question,
  )

  useEffect(() => {
    setText(useSessionStore.getState().drafts[key] ?? '')
    setAttachments([])
  }, [key])

  useEffect(() => {
    if (composerInsert) {
      setText(composerInsert.text)
      setDraft(composerInsert.text)
      textarea.current?.focus()
    }
  }, [composerInsert, setDraft])

  useEffect(() => {
    const node = textarea.current
    if (!node) return
    const max = cssPx('--composer-max-h', 240)
    node.style.height = 'auto'
    node.style.height = `${Math.min(max, node.scrollHeight)}px`
  }, [text])

  const update = (value: string) => {
    setText(value)
    setDraft(value)
  }

  const submit = (mode: 'now' | 'queue') => {
    if (!text.trim() || blocked) return
    const value = text
    setText('')
    setDraft('')
    void send(value, mode)
    setAttachments([])
  }

  const queue = snapshot?.queue.next_turn ?? []
  const queueStep = snapshot?.queue.next_step ?? []

  const attach = async () => {
    if (!isTauri) return
    try {
      const { open } = await import('@tauri-apps/plugin-dialog')
      const selected = await open({ multiple: true, files: true, title: t.attachFiles })
      const paths = Array.isArray(selected) ? selected : selected ? [selected] : []
      if (paths.length > 0) setAttachments((current) => [...current, ...paths])
    } catch {
      // Ignore a cancelled picker.
    }
  }

  return (
    <div className="shrink-0 pb-[var(--gap-3)] pt-[var(--gap-2)]">
      <PendingCards />
      <div className="mx-auto w-full max-w-[var(--composer-max)] px-[var(--gap-3)]">
        {queue.length > 0 || queueStep.length > 0 ? (
          <div className="mb-[var(--gap-1)] flex flex-wrap gap-[var(--gap-1)]">
            {[...queue, ...queueStep].map((entry) => (
              <span
                key={entry.id}
                title={entry.text}
                className="inline-flex max-w-[calc(var(--space)*70)] items-center gap-[var(--gap-1)] rounded-full border border-subtle bg-pane px-[var(--gap-2)] py-[calc(var(--space)*0.5)] text-xs-ui text-secondary"
              >
                <Clock3 size={11} className="shrink-0 text-tertiary" />
                <span className="truncate">{entry.text}</span>
              </span>
            ))}
          </div>
        ) : null}
        {attachments.length > 0 ? (
          <div className="mb-[var(--gap-1)] flex flex-wrap gap-[var(--gap-1)]">
            {attachments.map((path) => (
              <span
                key={path}
                className="inline-flex max-w-[calc(var(--space)*70)] items-center gap-[var(--gap-1)] rounded-full border border-subtle bg-raised px-[var(--gap-2)] py-[calc(var(--space)*0.5)] text-xs-ui text-secondary"
              >
                <FileText size={11} className="shrink-0 text-tertiary" />
                <span className="truncate">{path.split(/[\\/]/).pop()}</span>
                <button
                  type="button"
                  aria-label="Remove attachment"
                  onClick={() => setAttachments((current) => current.filter((entry) => entry !== path))}
                  className="grid h-[calc(var(--space)*3.5)] w-[calc(var(--space)*3.5)] place-items-center rounded-full hover:bg-hover"
                >
                  <X size={10} />
                </button>
              </span>
            ))}
          </div>
        ) : null}
        <div
          data-ui="composer"
          className={cn(
            'flex min-h-[var(--composer-min-h)] flex-col rounded-[var(--r-xl)] border border-border bg-raised transition-colors focus-within:border-[var(--border-strong)]',
          )}
          onClick={() => textarea.current?.focus()}
        >
          <div className="flex items-end gap-[var(--gap-1)] px-[var(--pad-composer)] py-[var(--gap-2)]">
            <Menu
              trigger={
                <IconButton
                  label={t.attachFiles}
                  tooltip={t.attachFiles}
                  onClick={(event) => event.stopPropagation()}
                >
                  <Plus size={18} />
                </IconButton>
              }
              align="start"
              side="top"
            >
              <MenuLabel>{t.add}</MenuLabel>
              <MenuItem icon={<Paperclip size={14} />} onSelect={() => void attach()}>
                {t.attachFiles}
              </MenuItem>
              <MenuItem
                icon={<SlashSquare size={14} />}
                onSelect={() => {
                  update(`${text}${text.endsWith(' ') || text === '' ? '' : ' '}/`)
                  textarea.current?.focus()
                }}
              >
                {t.commands}
              </MenuItem>
              <MenuItem
                icon={<AtSign size={14} />}
                onSelect={() => {
                  update(`${text}${text.endsWith(' ') || text === '' ? '' : ' '}@`)
                  textarea.current?.focus()
                }}
              >
                Mention file
              </MenuItem>
              <MenuSeparator />
              <MenuItem
                onSelect={() => {
                  setSettingsSection('connectors')
                  setSettingsOpen(true)
                }}
              >
                {t.connectors}
              </MenuItem>
            </Menu>
            <textarea
              ref={textarea}
              value={text}
              rows={1}
              aria-label={t.composerPlaceholder}
              placeholder={running ? t.composerRunning : t.composerPlaceholder}
              onChange={(event) => update(event.target.value)}
              onKeyDown={(event) => {
                if (event.key !== 'Enter' || event.shiftKey) return
                if ((event.nativeEvent as KeyboardEvent).isComposing) return
                event.preventDefault()
                if (event.ctrlKey || event.metaKey) submit(running ? 'queue' : 'now')
                else submit('now')
              }}
              className="composer-input flex-1 resize-none bg-transparent text-base-ui text-primary placeholder:text-tertiary"
              style={{ maxHeight: 'var(--composer-max-h)' }}
            />
            {running ? (
              <button
                type="button"
                aria-label={t.stop}
                title={t.stop}
                onClick={(event) => {
                  event.stopPropagation()
                  void interrupt()
                }}
                className="grid h-[var(--icon-btn)] w-[var(--icon-btn)] shrink-0 place-items-center rounded-full bg-[var(--text-primary)] text-[var(--bg-canvas)] hover:opacity-85"
              >
                <Square size={11} fill="currentColor" />
              </button>
            ) : (
              <button
                type="button"
                aria-label={t.send}
                title={t.send}
                disabled={!text.trim() || blocked}
                onClick={(event) => {
                  event.stopPropagation()
                  submit('now')
                }}
                className="grid h-[var(--icon-btn)] w-[var(--icon-btn)] shrink-0 place-items-center rounded-full bg-[var(--text-primary)] text-[var(--bg-canvas)] transition-opacity hover:opacity-85 disabled:bg-[var(--bg-selected)] disabled:text-[var(--text-tertiary)]"
              >
                <ArrowUp size={16} strokeWidth={2.2} />
              </button>
            )}
          </div>
        </div>
        <StatusBar key={blocked ? 'blocked' : 'ready'} />
      </div>
    </div>
  )
}

