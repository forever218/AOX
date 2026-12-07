import { useEffect, useState } from 'react'
import {
  Ban,
  CheckCircle2,
  ChevronRight,
  Loader2,
  TerminalSquare,
  XCircle,
} from 'lucide-react'
import type { ToolCardView } from '../../backend/types'
import { DiffBlock } from '../../components/DiffLines'
import { cn } from '../../lib/cn'
import { groupSummaryText, summarizeGroup, toolTitle, type ToolGroupCounts } from '../../lib/transcript'
import { tr } from '../../i18n'

function StatusIcon({ card }: { card: ToolCardView }) {
  if (card.status === 'running') {
    return <Loader2 size={14} className="spin text-[var(--text-tertiary)]" />
  }
  if (card.status === 'succeeded') {
    return <CheckCircle2 size={14} className="text-[var(--diff-add)]" />
  }
  if (card.status === 'denied') {
    return <Ban size={14} className="text-[var(--diff-del)]" />
  }
  if (card.status === 'aborted') {
    return <Ban size={14} className="text-[var(--text-tertiary)]" />
  }
  return <XCircle size={14} className="text-[var(--diff-del)]" />
}

function pretty(value: unknown): string {
  if (typeof value === 'string') return value
  try {
    return JSON.stringify(value, null, 2)
  } catch {
    return String(value)
  }
}

function ToolStep({ card, verbose }: { card: ToolCardView; verbose: boolean }) {
  const [open, setOpen] = useState(verbose)
  useEffect(() => {
    if (verbose) setOpen(true)
  }, [verbose])
  const summary = toolTitle(card)
  const hasDetail = Boolean(card.diff || card.output || card.input || card.error)

  return (
    <div className="border-b border-subtle last:border-b-0">
      <button
        type="button"
        onClick={() => hasDetail && setOpen((value) => !value)}
        className="flex min-h-[var(--toolbar-h)] w-full items-center gap-[var(--gap-2)] px-[var(--gap-3)] py-[var(--gap-1)] text-left text-sm-ui text-secondary transition-colors hover:bg-hover"
      >
        <StatusIcon card={card} />
        <span className="shrink-0 font-medium text-primary">{card.name}</span>
        <span className="min-w-0 flex-1 truncate text-tertiary">{summary}</span>
        {card.error ? (
          <span className="shrink-0 text-xs-ui text-[var(--diff-del)]">{card.error.code}</span>
        ) : null}
        {hasDetail ? (
          <ChevronRight
            size={14}
            className={cn('shrink-0 text-tertiary transition-transform', open && 'rotate-90')}
          />
        ) : null}
      </button>
      {open && hasDetail ? (
        <div className="flex flex-col gap-[var(--gap-2)] border-t border-subtle bg-[var(--bg-pane)] px-[var(--gap-3)] py-[var(--gap-2)]">
          {card.diff ? (
            <div className="overflow-hidden rounded-[var(--r-sm)] border border-subtle">
              <DiffBlock diff={card.diff} maxHeight={320} />
            </div>
          ) : null}
          {card.input !== null && card.input !== undefined ? (
            <div>
              <div className="mb-[var(--gap-1)] text-xs-ui uppercase tracking-[0.04em] text-tertiary">
                {tr("Input")}
              </div>
              <pre className="text-code max-h-[calc(var(--space)*55)] overflow-auto whitespace-pre-wrap rounded-[var(--r-sm)] border border-subtle bg-[var(--bg-canvas)] p-[var(--gap-2)] text-secondary">
                {pretty(card.input)}
              </pre>
            </div>
          ) : null}
          {card.output ? (
            <div>
              <div className="mb-[var(--gap-1)] text-xs-ui uppercase tracking-[0.04em] text-tertiary">
                {tr("Output")} {card.output_truncated ? tr("· truncated") : ''}
              </div>
              <pre className="text-code max-h-[calc(var(--space)*80)] overflow-auto whitespace-pre-wrap rounded-[var(--r-sm)] border border-subtle bg-[var(--bg-canvas)] p-[var(--gap-2)] text-secondary">
                {card.output}
              </pre>
            </div>
          ) : null}
          {card.error ? (
            <div className="rounded-[var(--r-sm)] border border-[var(--diff-del)]/30 bg-[var(--diff-del-bg)] p-[var(--gap-2)] text-sm-ui text-[var(--diff-del)]">
              {card.error.message}
            </div>
          ) : null}
        </div>
      ) : null}
    </div>
  )
}

export function ToolSummaryPill({
  counts,
  expanded,
  onClick,
}: {
  counts: ToolGroupCounts
  expanded: boolean
  onClick: () => void
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      className={cn(
        'inline-flex min-h-[var(--toolbar-h)] max-w-full items-center gap-[var(--gap-2)] rounded-[var(--r-md)] border border-border bg-transparent px-[var(--gap-3)] py-[var(--gap-1)] text-sm-ui text-secondary transition-colors hover:bg-hover',
        expanded && 'border-[var(--accent-focus)]',
      )}
    >
      {counts.running ? (
        <Loader2 size={14} className="spin text-[var(--brand)]" />
      ) : (
        <TerminalSquare size={14} className="text-tertiary" />
      )}
      <span className="truncate">{groupSummaryText(counts)}</span>
      {counts.added > 0 ? (
        <span className="shrink-0 text-[var(--diff-add)]">+{counts.added}</span>
      ) : null}
      {counts.removed > 0 ? (
        <span className="shrink-0 text-[var(--diff-del)]">−{counts.removed}</span>
      ) : null}
      {counts.failed > 0 ? (
        <span className="shrink-0 text-[var(--diff-del)]">
          {tr("{count} failed", { count: counts.failed })}
        </span>
      ) : null}
      <ChevronRight
        size={14}
        className={cn('shrink-0 text-tertiary transition-transform', expanded && 'rotate-90')}
      />
    </button>
  )
}

export function ToolGroup({
  cards,
  verbose,
}: {
  cards: ToolCardView[]
  verbose: boolean
}) {
  const [expanded, setExpanded] = useState(verbose)
  useEffect(() => {
    if (verbose) setExpanded(true)
  }, [verbose])
  const counts = summarizeGroup(cards)
  return (
    <div className="my-[var(--gap-2)]">
      <ToolSummaryPill
        counts={counts}
        expanded={expanded}
        onClick={() => setExpanded((value) => !value)}
      />
      {expanded ? (
        <div className="mt-[var(--gap-2)] overflow-hidden rounded-[var(--r-lg)] border border-subtle bg-pane">
          {cards.map((card) => (
            <ToolStep key={card.call_id} card={card} verbose={verbose} />
          ))}
        </div>
      ) : null}
    </div>
  )
}
