import { useMemo, useState, type ReactNode } from 'react'
import { AlertTriangle, Bot, CheckCircle2, ChevronDown, Loader2, Square } from 'lucide-react'
import type { SubagentView } from '../../backend/types'
import { cn } from '../../lib/cn'
import { useSessionStore } from '../../stores/sessionStore'
import { t, tr } from '../../i18n'
import { Markdown } from '../transcript/Markdown'

function firstLine(text: string): string {
  return (
    text
      .split('\n')
      .map((line) => line.trim())
      .find(Boolean) ?? ''
  )
}

function formatDuration(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return '—'
  if (ms < 1000) return `${Math.round(ms)}ms`
  const seconds = ms / 1000
  if (seconds < 60) return `${seconds.toFixed(1)}s`
  return `${Math.floor(seconds / 60)}m ${Math.round(seconds % 60)}s`
}

function statusInfo(status: string) {
  if (status === 'running') {
    return {
      Icon: Loader2,
      spin: true,
      tone: 'text-[var(--accent-mode)]',
      label: t.subagentRunning,
    }
  }
  if (status === 'completed') {
    return {
      Icon: CheckCircle2,
      spin: false,
      tone: 'text-[var(--diff-add)]',
      label: t.subagentCompleted,
    }
  }
  return {
    Icon: AlertTriangle,
    spin: false,
    tone: 'text-[var(--diff-del)]',
    label: status.replace(/-/g, ' '),
  }
}

function SubagentCard({ subagent }: { subagent: SubagentView }) {
  const [open, setOpen] = useState(false)
  const stopTask = useSessionStore((state) => state.stopTask)
  const status = statusInfo(subagent.status)
  const StatusIcon = status.Icon
  const name = subagent.name.trim()
  const title = name || firstLine(subagent.prompt) || t.subagentFallback
  const purpose = name ? firstLine(subagent.prompt) : ''

  return (
    <div
      className="overflow-hidden rounded-[var(--r-lg)] border border-subtle bg-popover"
      data-ui="subagent-card"
    >
      <button
        type="button"
        aria-expanded={open}
        title={purpose || title}
        onClick={() => setOpen((value) => !value)}
        className="flex w-full items-center gap-[var(--gap-2)] px-[var(--pad-panel)] py-[var(--gap-2)] text-left hover:bg-hover"
      >
        <ChevronDown
          size={14}
          className={cn(
            'shrink-0 text-tertiary transition-transform',
            !open && '-rotate-90',
          )}
        />
        <span className={cn('shrink-0', status.tone)}>
          <StatusIcon size={14} className={status.spin ? 'animate-spin' : undefined} />
        </span>
        <span className="min-w-0 flex-1 truncate text-sm-ui font-medium text-primary">
          {title}
        </span>
        {subagent.status !== 'completed' ? (
          <span
            className={cn(
              'shrink-0 rounded-[var(--r-xs)] bg-selected px-[var(--gap-1)] text-xs-ui capitalize',
              status.tone,
            )}
          >
            {status.label}
          </span>
        ) : null}
        {subagent.status === 'running' ? (
          <button
            type="button"
            aria-label={tr("Stop subagent")}
            title={tr("Stop subagent")}
            onClick={(event) => {
              event.stopPropagation()
              void stopTask(subagent.id)
            }}
            className="grid h-[calc(var(--icon-btn)-6px)] w-[calc(var(--icon-btn)-6px)] shrink-0 place-items-center rounded-[var(--r-sm)] text-secondary hover:bg-selected hover:text-primary"
          >
            <Square size={11} fill="currentColor" />
          </button>
        ) : null}
      </button>

      {open ? (
        <div
          className="border-t border-subtle px-[var(--pad-panel)] py-[var(--gap-3)]"
          data-ui="subagent-detail"
        >
          <div className="mb-[var(--gap-3)] flex flex-wrap items-center gap-x-[var(--gap-2)] gap-y-[calc(var(--space)*0.5)] text-xs-ui text-tertiary">
            <span>{t.subagentTools(subagent.tool_uses)}</span>
            <span>{formatDuration(subagent.duration_ms)}</span>
            <span>{t.subagentTokens(subagent.tokens)}</span>
            {subagent.last_activity ? (
              <span className="min-w-0 truncate">· {subagent.last_activity}</span>
            ) : null}
          </div>
          <div className="mb-[var(--gap-2)] text-xs-ui font-medium uppercase tracking-[0.04em] text-tertiary">
            {t.subagentInput}
          </div>
          <pre className="scrollbar-visible max-h-[calc(var(--space)*60)] overflow-auto whitespace-pre-wrap break-words rounded-[var(--r-md)] border border-subtle bg-pane p-[var(--gap-2)] text-code text-secondary">
            {subagent.prompt}
          </pre>
          <div className="mb-[var(--gap-2)] mt-[var(--gap-3)] text-xs-ui font-medium uppercase tracking-[0.04em] text-tertiary">
            {t.subagentOutput}
          </div>
          {subagent.output ? (
            <div className="scrollbar-visible max-h-[calc(var(--space)*120)] overflow-auto rounded-[var(--r-md)] border border-subtle bg-pane p-[var(--gap-3)]">
              <Markdown text={subagent.output} />
            </div>
          ) : (
            <div className="rounded-[var(--r-md)] border border-subtle bg-pane p-[var(--gap-2)] text-sm-ui text-tertiary">
              {subagent.status === 'running' ? t.subagentWaiting : t.subagentNoOutput}
            </div>
          )}
          {subagent.recent_tools.length > 0 ? (
            <div className="mt-[var(--gap-3)] flex flex-wrap gap-[var(--gap-1)]">
              {subagent.recent_tools.map((tool) => (
                <span
                  key={tool}
                  className="rounded-[var(--r-xs)] bg-selected px-[var(--gap-1)] py-[calc(var(--space)*0.5)] font-mono text-xs-ui text-tertiary"
                >
                  {tool}
                </span>
              ))}
            </div>
          ) : null}
          {subagent.interrupted ? (
            <div className="mt-[var(--gap-2)] text-xs-ui text-[var(--diff-del)]">
              {t.subagentInterrupted}
            </div>
          ) : null}
        </div>
      ) : null}
    </div>
  )
}

function Section({
  title,
  count,
  children,
}: {
  title: string
  count: number
  children: ReactNode
}) {
  if (count === 0) return null
  return (
    <section className="mb-[var(--gap-block)] last:mb-0">
      <div className="mb-[var(--gap-2)] flex items-center gap-[var(--gap-2)] text-xs-ui font-medium uppercase tracking-[0.04em] text-tertiary">
        <span>{title}</span>
        <span className="rounded-[var(--r-xs)] bg-selected px-[var(--gap-1)] font-mono">
          {count}
        </span>
      </div>
      <div className="flex flex-col gap-[var(--gap-2)]">{children}</div>
    </section>
  )
}

export function SubagentsPane() {
  const snapshot = useSessionStore((state) =>
    state.activeSessionId ? state.snapshots[state.activeSessionId] : undefined,
  )
  const subagents = snapshot?.subagents ?? []
  const running = useMemo(
    () => subagents.filter((subagent) => subagent.status === 'running'),
    [subagents],
  )
  const completed = useMemo(
    () => subagents.filter((subagent) => subagent.status !== 'running'),
    [subagents],
  )

  if (subagents.length === 0) {
    return (
      <div
        className="flex h-full min-h-0 flex-col items-center justify-center gap-[var(--gap-2)] bg-pane px-[var(--gap-3)] text-center"
        data-ui="subagents-pane"
      >
        <Bot size={28} className="text-tertiary" />
        <div className="text-sm-ui text-secondary">{t.subagentEmpty}</div>
        <div className="text-xs-ui text-tertiary">{t.subagentEmptyHint}</div>
      </div>
    )
  }

  return (
    <div className="flex h-full min-h-0 flex-col bg-pane" data-ui="subagents-pane">
      <div className="scrollbar-visible min-h-0 flex-1 overflow-y-auto p-[var(--pad-panel)]">
        <Section title={t.subagentRunning} count={running.length}>
          {running.map((subagent) => (
            <SubagentCard key={subagent.id} subagent={subagent} />
          ))}
        </Section>
        <Section title={t.subagentCompleted} count={completed.length}>
          {completed.map((subagent) => (
            <SubagentCard key={subagent.id} subagent={subagent} />
          ))}
        </Section>
      </div>
    </div>
  )
}
