import { useEffect, useRef, useState } from 'react'
import {
  ArrowUp,
  AtSign,
  Clock3,
  FileText,
  Paperclip,
  Pencil,
  Plus,
  SlashSquare,
  Square,
  X,
} from 'lucide-react'
import { IconButton } from '../../components/ui/Button'
import { Menu, MenuItem, MenuLabel, MenuSeparator } from '../../components/ui/Overlay'
import { cn } from '../../lib/cn'
import { t, tr } from '../../i18n'
import { backend, isTauri } from '../../backend'
import type { FsEntry } from '../../backend/types'
import { activeWorkspace, useSessionStore } from '../../stores/sessionStore'
import { confirmDialog, promptDialog } from '../../stores/dialogStore'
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
  const editQueued = useSessionStore((state) => state.editQueued)
  const removeQueued = useSessionStore((state) => state.removeQueued)
  const goalCommand = useSessionStore((state) => state.goalCommand)
  const continueInterrupted = useSessionStore((state) => state.continueInterrupted)
  const compactSession = useSessionStore((state) => state.compactSession)
  const forkActive = useSessionStore((state) => state.forkActive)
  const rewindLastTurn = useSessionStore((state) => state.rewindLastTurn)
  const startNewSession = useSessionStore((state) => state.startNewSession)
  const activeProject = useSessionStore((state) => state.activeProject)
  const workspace = useSessionStore(activeWorkspace)
  const composerInsert = useUiStore((state) => state.composerInsert)
  const setSettingsOpen = useUiStore((state) => state.setSettingsOpen)
  const setSettingsSection = usePrefsStore((state) => state.setSettingsSection)
  const textarea = useRef<HTMLTextAreaElement>(null)
  const key = activeSessionId ?? '__new__'
  const [text, setText] = useState(drafts[key] ?? '')
  const [attachments, setAttachments] = useState<string[]>([])
  const [completion, setCompletion] = useState<{
    kind: 'slash' | 'mention'
    query: string
  } | null>(null)
  const [mentions, setMentions] = useState<FsEntry[]>([])
  const [completionIndex, setCompletionIndex] = useState(0)

  const running = snapshot?.status === 'running'
  const readOnly = Boolean(snapshot?.diagnostics.read_only)
  const blocked = Boolean(
    readOnly ||
      snapshot?.conversation.pending_approval ||
      snapshot?.conversation.pending_question,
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

  useEffect(() => {
    if (completion?.kind !== 'mention') {
      setMentions([])
      return
    }
    if (!workspace || completion.query.length === 0) {
      setMentions([])
      return
    }
    let cancelled = false
    const handle = window.setTimeout(() => {
      void backend
        .searchFiles(workspace, completion.query)
        .then((entries) => {
          if (!cancelled) setMentions(entries.filter((entry) => !entry.is_dir).slice(0, 8))
        })
        .catch(() => {
          if (!cancelled) setMentions([])
        })
    }, 120)
    return () => {
      cancelled = true
      window.clearTimeout(handle)
    }
  }, [completion?.kind, completion?.query, workspace])

  const slashItems = [
    {
      id: 'compact',
      label: '/compact',
      hint: tr("Compact the session history now"),
      run: () => {
        update('')
        void compactSession()
      },
    },
    {
      id: 'fork',
      label: '/fork',
      hint: tr("Fork the session at the latest message"),
      run: () => {
        update('')
        if (running) {
          useSessionStore.getState().notify('warning', tr("Wait for the turn to finish before forking."))
          return
        }
        void forkActive()
      },
    },
    {
      id: 'rewind',
      label: '/rewind',
      hint: tr("Restore files changed by the latest turn"),
      run: () => {
        update('')
        if (running) {
          useSessionStore.getState().notify('warning', tr("Wait for the turn to finish before rewinding."))
          return
        }
        void confirmDialog({
          title: tr("Restore files from the latest turn"),
          description:
            tr("This restores the files changed by the latest turn. It does not remove messages from the conversation."),
          confirmLabel: tr("Restore files"),
          danger: true,
        }).then((confirmed) => {
          if (confirmed) void rewindLastTurn()
        })
      },
    },
    {
      id: 'continue',
      label: '/continue',
      hint: tr("Continue an interrupted turn"),
      run: () => {
        update('')
        void continueInterrupted()
      },
    },
    {
      id: 'goal',
      label: '/goal',
      hint: tr("Create a goal for this session"),
      run: () => {
        void promptDialog({
          title: tr("Set goal"),
          description: tr("The objective the agent should keep working toward."),
          placeholder: tr("Goal objective"),
          confirmLabel: tr("Create goal"),
        }).then((objective) => {
          update('')
          if (objective?.trim()) void goalCommand('create', objective.trim())
        })
      },
    },
    {
      id: 'new',
      label: '/new',
      hint: tr("Start a new session in this project"),
      run: () => {
        update('')
        startNewSession(activeProject)
      },
    },
    {
      id: 'settings',
      label: '/settings',
      hint: tr("Open settings"),
      run: () => {
        update('')
        setSettingsOpen(true)
      },
    },
    {
      id: 'clear',
      label: '/clear',
      hint: tr("Clear the draft"),
      run: () => update(''),
    },
  ]

  const completionItems =
    completion?.kind === 'slash'
      ? slashItems.filter(
          (item) =>
            completion.query.length === 0 ||
            item.id.startsWith(completion.query) ||
            item.hint.toLowerCase().includes(completion.query),
        )
      : completion?.kind === 'mention'
        ? mentions.map((entry) => ({
            id: entry.path,
            label: `@${entry.name}`,
            hint: entry.path,
            run: () => {
              const at = text.lastIndexOf('@')
              update(`${text.slice(0, at)}@${entry.path} `)
              setCompletion(null)
              textarea.current?.focus()
            },
          }))
        : []

  const chooseCompletion = (index: number) => {
    const item = completionItems[index]
    if (!item) return
    item.run()
    setCompletion(null)
  }

  const detectCompletion = (value: string) => {
    const slash = /^\/([^\s]*)$/.exec(value)
    if (slash) {
      setCompletion({ kind: 'slash', query: slash[1].toLowerCase() })
      setCompletionIndex(0)
      return
    }
    const mention = /(^|\s)@([^\s]*)$/.exec(value)
    if (mention) {
      setCompletion({ kind: 'mention', query: mention[2] })
      setCompletionIndex(0)
      return
    }
    setCompletion(null)
  }

  const update = (value: string) => {
    setText(value)
    setDraft(value)
    detectCompletion(value)
  }

  const submit = (mode: 'now' | 'queue') => {
    if (!text.trim() || blocked) return
    const value = text
    const files = attachments
    setText('')
    setDraft('')
    void send(value, mode, files)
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
      {!running && snapshot?.resume_state === 'interrupted_turn' ? (
        <div className="mx-auto mb-[var(--gap-1)] w-full max-w-[var(--composer-max)] px-[var(--gap-3)]">
          <div className="flex items-center gap-[var(--gap-2)] rounded-[var(--r-md)] border border-[var(--accent-focus)]/40 bg-selected px-[var(--gap-2)] py-[var(--gap-1)] text-xs-ui text-secondary">
            <span className="min-w-0 flex-1">
              {t.resumeInterruptedHint}
            </span>
            <button
              type="button"
              className="shrink-0 rounded-[var(--r-xs)] px-[var(--gap-1)] text-xs-ui text-[var(--accent-focus)] hover:bg-hover"
              onClick={() => void continueInterrupted()}
            >
              {t.continueTurn}
            </button>
          </div>
        </div>
      ) : null}
      {snapshot?.conversation.goal ? (
        <div className="mx-auto mb-[var(--gap-1)] w-full max-w-[var(--composer-max)] px-[var(--gap-3)]">
          <div className="flex items-center gap-[var(--gap-2)] rounded-[var(--r-md)] border border-[var(--accent-focus)]/40 bg-selected px-[var(--gap-2)] py-[var(--gap-1)] text-xs-ui text-secondary">
            <span className="rounded-full bg-selected px-[var(--gap-1)] text-[var(--accent-mode)]">
              {tr("goal · {phase}", { phase: snapshot.conversation.goal.phase })}
            </span>
            <span className="min-w-0 flex-1 truncate text-primary">
              {snapshot.conversation.goal.objective}
            </span>
            <span className="shrink-0 text-tertiary">
              {snapshot.conversation.goal.rounds_started}/
              {snapshot.conversation.goal.max_goal_rounds}
            </span>
            <button
              type="button"
              className="shrink-0 rounded-[var(--r-xs)] px-[var(--gap-1)] text-xs-ui text-secondary hover:bg-hover hover:text-primary"
              onClick={() =>
                void goalCommand(
                  snapshot.conversation.goal?.phase === 'paused' ? 'resume' : 'pause',
                )
              }
            >
              {snapshot.conversation.goal.phase === 'paused' ? tr("Resume") : tr("Pause")}
            </button>
            <button
              type="button"
              className="shrink-0 rounded-[var(--r-xs)] px-[var(--gap-1)] text-xs-ui text-[var(--diff-del)] hover:bg-hover"
              onClick={() => void goalCommand('clear')}
            >
              {tr("Clear")}
            </button>
          </div>
        </div>
      ) : null}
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
                <button
                  type="button"
                  aria-label={tr("Edit queued message")}
                  onClick={(event) => {
                    event.stopPropagation()
                    void promptDialog({
                      title: tr("Edit queued message"),
                      initialValue: entry.text,
                      confirmLabel: t.save,
                    }).then((next) => {
                      if (next === null) return
                      if (next.trim()) void editQueued(entry.id, next)
                      else void removeQueued(entry.id)
                    })
                  }}
                  className="grid h-[calc(var(--space)*3.5)] w-[calc(var(--space)*3.5)] place-items-center rounded-full hover:bg-hover"
                >
                  <Pencil size={10} />
                </button>
                <button
                  type="button"
                  aria-label={tr("Remove queued message")}
                  onClick={(event) => {
                    event.stopPropagation()
                    void removeQueued(entry.id)
                  }}
                  className="grid h-[calc(var(--space)*3.5)] w-[calc(var(--space)*3.5)] place-items-center rounded-full hover:bg-hover"
                >
                  <X size={10} />
                </button>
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
                  aria-label={tr("Remove attachment")}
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
            'relative flex min-h-[var(--composer-min-h)] flex-col rounded-[var(--r-xl)] border border-border bg-raised transition-colors focus-within:border-[var(--border-strong)]',
          )}
          onClick={() => textarea.current?.focus()}
        >
          {completion && completionItems.length > 0 ? (
            <div className="absolute bottom-[calc(100%+calc(var(--space)*1.5))] left-0 right-0 z-30 max-h-[calc(var(--space)*65)] overflow-y-auto rounded-[var(--r-md)] border border-border bg-raised p-[var(--gap-1)] shadow-lg">
              <div className="px-[var(--gap-1)] pb-[calc(var(--space)*0.5)] text-xs-ui uppercase tracking-[0.03em] text-tertiary">
                {completion.kind === 'slash' ? tr("Commands") : tr("Files")}
              </div>
              {completionItems.map((item, index) => (
                <button
                  key={item.id}
                  type="button"
                  onMouseDown={(event) => {
                    event.preventDefault()
                    chooseCompletion(index)
                  }}
                  className={cn(
                    'flex w-full items-center gap-[var(--gap-2)] rounded-[var(--r-sm)] px-[var(--gap-1)] py-[var(--gap-1)] text-left text-sm-ui',
                    index === completionIndex
                      ? 'bg-selected text-primary'
                      : 'text-secondary hover:bg-hover hover:text-primary',
                  )}
                >
                  <span className="shrink-0 font-mono text-xs-ui text-primary">{item.label}</span>
                  <span className="min-w-0 flex-1 truncate text-xs-ui text-tertiary">
                    {item.hint}
                  </span>
                </button>
              ))}
              <div className="border-t border-subtle px-[var(--gap-1)] pt-[calc(var(--space)*0.5)] text-xs-ui text-tertiary">
                {tr("Use ↑/↓ to move, Enter to choose, Esc to close.")}
              </div>
            </div>
          ) : null}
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
                {tr("Mention file")}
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
              placeholder={
                readOnly ? tr("This session is read-only.") : running ? t.composerRunning : t.composerPlaceholder
              }
              onChange={(event) => update(event.target.value)}
              onKeyDown={(event) => {
                if ((event.nativeEvent as KeyboardEvent).isComposing) return
                if (completion && completionItems.length > 0) {
                  if (event.key === 'Escape') {
                    event.preventDefault()
                    setCompletion(null)
                    return
                  }
                  if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
                    event.preventDefault()
                    const delta = event.key === 'ArrowDown' ? 1 : -1
                    setCompletionIndex(
                      (current) =>
                        (current + delta + completionItems.length) % completionItems.length,
                    )
                    return
                  }
                  if (event.key === 'Enter' && !event.shiftKey) {
                    event.preventDefault()
                    chooseCompletion(completionIndex)
                    return
                  }
                }
                if (event.key !== 'Enter' || event.shiftKey) return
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

