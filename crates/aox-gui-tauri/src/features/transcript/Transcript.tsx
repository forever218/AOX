import { useEffect, useMemo, useRef, useState } from 'react'
import {
  AlertTriangle,
  ChevronDown,
  Copy as CopyIcon,
  FileText,
  GitFork,
  Image as ImageIcon,
  Pencil,
  RotateCcw,
} from 'lucide-react'
import type { AoxError, Message, ToolCardView, TurnEndReason } from '../../backend/types'
import { BrandMark } from '../../components/ui/BrandMark'
import { Button, IconButton } from '../../components/ui/Button'
import { cn } from '../../lib/cn'
import { relativeTime } from '../../lib/time'
import { contentAttachments, buildTranscript, type TranscriptItem } from '../../lib/transcript'
import { useCopy } from '../../lib/useCopy'
import { confirmDialog } from '../../stores/dialogStore'
import { t, tr } from '../../i18n'
import { usePrefsStore } from '../../stores/prefsStore'
import { activeLive, useSessionStore } from '../../stores/sessionStore'
import { useUiStore } from '../../stores/uiStore'
import { Markdown } from './Markdown'
import { QuestionCard } from './QuestionCard'
import { ToolGroup } from './ToolGroup'

function UserMessage({
  message,
  isLatest,
}: {
  message: Message
  isLatest: boolean
}) {
  const text = message.content
    .map((block) => (block.type === 'text' ? block.data.text : ''))
    .filter(Boolean)
    .join('\n')
  const attachments = contentAttachments(message)
  const { copied, copy } = useCopy()
  const setComposerInsert = useUiStore((state) => state.setComposerInsert)
  const rewindLastTurn = useSessionStore((state) => state.rewindLastTurn)
  const forkFrom = useSessionStore((state) => state.forkFrom)
  const running = useSessionStore((state) =>
    state.activeSessionId
      ? state.snapshots[state.activeSessionId]?.status === 'running'
      : false,
  )
  const readOnly = useSessionStore((state) =>
    state.activeSessionId
      ? Boolean(state.snapshots[state.activeSessionId]?.diagnostics.read_only)
      : false,
  )

  return (
    <div className="group flex flex-col items-end">
      <div
        data-ui="user-bubble"
        className="max-w-[80%] min-h-[calc(var(--space)*10)] rounded-[var(--r-lg)] bg-raised px-[var(--gap-4)] py-[var(--pad-composer)] text-left text-base-ui text-primary selectable [overflow-wrap:anywhere]"
      >
        <div className="whitespace-pre-wrap break-words">{text}</div>
        {attachments.length > 0 ? (
          <div className="mt-[var(--gap-2)] flex flex-wrap gap-[var(--gap-1)]">
            {attachments.map((attachment) => (
              <span
                key={attachment.path}
                className="inline-flex max-w-[calc(var(--space)*65)] items-center gap-[var(--gap-1)] rounded-[var(--r-sm)] border border-subtle bg-pane px-[var(--gap-1)] py-[calc(var(--space)*0.5)] text-xs-ui text-secondary"
              >
                {attachment.image ? <ImageIcon size={12} /> : <FileText size={12} />}
                <span className="truncate">{attachment.path.split(/[\\/]/).pop()}</span>
              </span>
            ))}
          </div>
        ) : null}
      </div>
      <div
        className={cn(
          'mt-[var(--gap-1)] flex items-center gap-[calc(var(--space)*0.5)] pr-[calc(var(--space)*0.5)] transition-opacity',
          isLatest ? 'opacity-100' : 'opacity-0 group-hover:opacity-100 focus-within:opacity-100',
        )}
      >
        <span className="mr-[var(--gap-1)] text-xs-ui text-tertiary">
          {relativeTime(message.created_at)}
        </span>
        <IconButton label={t.copy} tooltip={copied ? t.copied : t.copy} onClick={() => void copy(text)}>
          <CopyIcon size={14} />
        </IconButton>
        <IconButton
          label={tr("Edit in composer")}
          tooltip={tr("Copy this message into the composer and revise it")}
          onClick={() => setComposerInsert(text)}
        >
          <Pencil size={14} />
        </IconButton>
        {isLatest ? (
          <IconButton
            label={t.rewind}
            tooltip={
              running
                ? tr("Available when the turn ends")
                : tr("Restore files changed by the latest turn")
            }
            disabled={running || readOnly}
            onClick={() => {
              void confirmDialog({
                title: tr("Restore files from the latest turn"),
                description:
                  'This restores the files changed by the latest turn. It does not remove messages from the conversation.',
                confirmLabel: tr("Restore files"),
                danger: true,
              }).then((confirmed) => {
                if (confirmed) void rewindLastTurn()
              })
            }}
          >
            <RotateCcw size={14} />
          </IconButton>
        ) : null}
        <IconButton
          label={t.fork}
          tooltip={tr("Fork the session from this message")}
          disabled={running}
          onClick={() => void forkFrom(message.id)}
        >
          <GitFork size={14} />
        </IconButton>
      </div>
    </div>
  )
}

function ThinkingBlock({ text, defaultOpen }: { text: string; defaultOpen: boolean }) {
  const [open, setOpen] = useState(defaultOpen)
  return (
    <div className="my-[var(--gap-2)] border-l border-subtle pl-[var(--gap-3)]">
      <button
        type="button"
        onClick={() => setOpen((value) => !value)}
        className="flex items-center gap-[var(--gap-1)] text-xs-ui font-medium text-tertiary hover:text-secondary"
      >
        <ChevronDown
          size={13}
          className={cn('transition-transform', !open && '-rotate-90')}
        />
        {t.thinkingLabel}
      </button>
      {open ? (
        <div className="mt-[var(--gap-1)] whitespace-pre-wrap text-sm-ui text-tertiary selectable">
          {text}
        </div>
      ) : null}
    </div>
  )
}

function NoticeRow({
  role,
  text,
  tone,
}: {
  role?: string
  text: string
  tone: 'muted' | 'accent' | 'error'
}) {
  return (
    <div className="flex items-start gap-[var(--gap-2)] py-[var(--gap-1)] text-sm-ui">
      {role ? (
        <span
          className={cn(
            'mt-[calc(var(--space)*0.25)] w-[calc(var(--space)*19)] shrink-0 text-right text-xs-ui uppercase tracking-[0.03em]',
            tone === 'accent' && 'text-[var(--accent-mode)]',
            tone === 'error' && 'text-[var(--diff-del)]',
            tone === 'muted' && 'text-tertiary',
          )}
        >
          {role}
        </span>
      ) : null}
      <span
        className={cn(
          'min-w-0 flex-1 whitespace-pre-wrap selectable',
          tone === 'error' ? 'text-[var(--diff-del)]' : 'text-secondary',
        )}
      >
        {text}
      </span>
    </div>
  )
}

function turnEndText(reason: TurnEndReason): string {
  switch (reason.kind) {
    case 'completed':
      return tr("Turn completed.")
    case 'interrupted':
      return tr("Turn interrupted.")
    case 'aborted':
      return tr("Turn aborted: {reason}", { reason: reason.reason })
    case 'blocked':
      return tr("Turn blocked: {reason}", { reason: reason.reason })
    case 'error':
      return tr("Turn failed ({code}): {message}", { code: reason.code, message: reason.message })
    case 'max_tokens':
      return tr("Turn stopped at the output token limit.")
    case 'max_steps':
      return tr("Turn stopped at the maximum step count.")
    case 'max_turns':
      return tr("Turn stopped at the maximum turn count.")
    case 'forked':
      return tr("Session forked.")
    default:
      return tr("Turn ended.")
  }
}

function turnEndTone(reason: TurnEndReason): 'muted' | 'accent' | 'error' {
  if (reason.kind === 'error') return 'error'
  if (reason.kind === 'blocked' || reason.kind === 'max_steps' || reason.kind === 'max_turns') {
    return 'accent'
  }
  return 'muted'
}

function ErrorCard({ error }: { error: AoxError }) {
  const [open, setOpen] = useState(false)
  const { copied, copy } = useCopy()
  const details = `[${error.code}] ${error.message_key}${error.detail ? `\n${error.detail}` : ''}`
  return (
    <div className="rounded-[var(--r-lg)] border border-[var(--diff-del)]/40 bg-[var(--diff-del-bg)] p-[var(--gap-4)]">
      <div className="flex items-start gap-[var(--gap-2)] text-sm-ui font-medium text-[var(--diff-del)]">
        <AlertTriangle size={15} className="mt-[calc(var(--space)*0.5)] shrink-0" />
        <span>{tr("The turn ended with an error.")}</span>
      </div>
      <div className="mt-[var(--gap-1)] text-xs-ui text-tertiary">{error.code}</div>
      {error.detail ? (
        <div className="mt-[var(--gap-1)] text-sm-ui leading-[1.5] text-secondary [overflow-wrap:anywhere]">
          {error.detail}
        </div>
      ) : null}
      <div className="mt-[var(--gap-2)] flex items-center gap-[var(--gap-1)]">
        <Button size="sm" variant="ghost" onClick={() => void copy(details)}>
          {copied ? t.copied : tr("Copy details")}
        </Button>
        {error.detail ? (
          <Button size="sm" variant="ghost" onClick={() => setOpen((value) => !value)}>
            {open ? t.hideDetails : t.showDetails}
          </Button>
        ) : null}
      </div>
      {open && error.detail ? (
        <pre className="text-code mt-[var(--gap-2)] overflow-auto rounded-[var(--r-md)] border border-subtle bg-pane p-[var(--gap-2)] text-secondary">
          {error.detail}
        </pre>
      ) : null}
    </div>
  )
}

function LiveIndicator() {
  return (
    <div className="flex items-center gap-[var(--gap-2)] py-[var(--gap-2)] text-sm-ui text-tertiary">
      <span className="flex items-center gap-[calc(var(--space)*0.75)]">
        {[0, 1, 2].map((index) => (
          <span
            key={index}
            className="block h-[calc(var(--space)*1.25)] w-[calc(var(--space)*1.25)] rounded-full bg-[var(--brand)]"
            style={{ animation: `pulse-dot 1.2s ${index * 0.16}s ease-in-out infinite` }}
          />
        ))}
      </span>
      {tr("Working…")}
    </div>
  )
}

export function Transcript() {
  const activeSessionId = useSessionStore((state) => state.activeSessionId)
  const snapshot = useSessionStore((state) =>
    state.activeSessionId ? state.snapshots[state.activeSessionId] : undefined,
  )
  const live = useSessionStore((state) => activeLive(state))
  const defaultView = usePrefsStore((state) => state.transcriptView)
  const sessionViews = usePrefsStore((state) => state.sessionTranscriptViews)
  const view =
    (activeSessionId ? sessionViews[activeSessionId] : undefined) ?? defaultView
  const running = snapshot?.status === 'running'
  const scroll = useRef<HTMLDivElement>(null)
  const [atBottom, setAtBottom] = useState(true)

  const messages = snapshot?.conversation.messages ?? []
  const cards = snapshot?.conversation.tool_cards ?? []
  const lastError = snapshot?.conversation.last_error
  const turnEnd = snapshot?.conversation.last_turn_end
  const items = useMemo(
    () => (snapshot ? buildTranscript(messages, cards, view) : []),
    [snapshot, messages, cards, view],
  )

  const liveItems: TranscriptItem[] = []
  if (live?.reasoning) {
    liveItems.push({ kind: 'thinking', id: 'live-reasoning', text: live.reasoning })
  }
  if (live?.text) {
    liveItems.push({ kind: 'assistant', id: 'live-text', text: live.text, error: false })
  }

  const latestUser = useMemo(() => {
    for (let index = items.length - 1; index >= 0; index -= 1) {
      if (items[index].kind === 'user') return items[index].id
    }
    return null
  }, [items])

  const allItems = [...items, ...liveItems]

  useEffect(() => {
    setAtBottom(true)
    const node = scroll.current
    if (node) node.scrollTop = node.scrollHeight
  }, [activeSessionId])

  useEffect(() => {
    const node = scroll.current
    if (node && atBottom) node.scrollTop = node.scrollHeight
  }, [allItems.length, live?.text, live?.reasoning, atBottom])

  if (!snapshot) {
    return <div className="flex-1" />
  }

  if (allItems.length === 0) {
    return (
      <div className="flex min-h-0 flex-1 flex-col items-center justify-center gap-[var(--gap-2)] px-[var(--gap-block)]">
        <BrandMark size={40} />
        <div className="text-lg-ui font-medium text-primary">{t.emptyTranscript}</div>
        <div className="text-sm-ui text-tertiary">{t.emptyTranscriptHint}</div>
      </div>
    )
  }

  const jumpToBottom = (smooth: boolean) => {
    const node = scroll.current
    if (!node) return
    node.scrollTo({ top: node.scrollHeight, behavior: smooth ? 'smooth' : 'auto' })
  }

  return (
    <div className="relative flex min-h-0 flex-1 flex-col">
      <div
        ref={scroll}
        onScroll={(event) => {
          const node = event.currentTarget
          setAtBottom(node.scrollHeight - node.scrollTop - node.clientHeight < 80)
        }}
        className="scrollbar-visible min-h-0 flex-1 overflow-y-auto"
      >
        <div className="h-[var(--gap-turn)]" />
        {allItems.map((item, index) => (
          <div
            key={`${item.kind}-${item.id}-${index}`}
            className="transcript-item mx-auto w-full max-w-[var(--composer-max)] px-[var(--gap-block)]"
          >
            <div className={item.kind === 'user' ? 'mb-[var(--gap-turn)]' : 'mb-[var(--gap-block)]'}>
              <TranscriptItemView
                item={item}
                view={view}
                isLatest={item.kind === 'user' && item.id === latestUser}
              />
            </div>
          </div>
        ))}
        {running && !live?.text && !live?.tool ? (
          <div className="mx-auto w-full max-w-[var(--composer-max)] px-[var(--gap-block)] pb-[var(--gap-block)]">
            <LiveIndicator />
          </div>
        ) : null}
        {lastError ? (
          <div className="transcript-item mx-auto w-full max-w-[var(--composer-max)] px-[var(--gap-block)] pb-[var(--gap-block)]">
            <ErrorCard error={lastError} />
          </div>
        ) : null}
        {turnEnd &&
        turnEnd.kind !== 'completed' &&
        turnEnd.kind !== 'forked' &&
        !running &&
        !lastError ? (
          <div className="transcript-item mx-auto w-full max-w-[var(--composer-max)] px-[var(--gap-block)] pb-[var(--gap-block)]">
            <NoticeRow text={turnEndText(turnEnd)} tone={turnEndTone(turnEnd)} />
          </div>
        ) : null}
        <div className="h-[var(--gap-turn)]" />
      </div>
      {(running || !atBottom) && allItems.length > 0 ? (
        <button
          type="button"
          aria-label={tr("Scroll to bottom")}
          onClick={() => jumpToBottom(true)}
          className="absolute bottom-[var(--gap-block)] left-1/2 z-10 grid h-[var(--activity-btn)] w-[var(--activity-btn)] -translate-x-1/2 place-items-center rounded-full border border-default bg-raised shadow-popover hover:bg-hover"
        >
          {running ? (
            <span className="flex items-center gap-[calc(var(--space)*0.75)]">
              {[0, 1, 2].map((index) => (
                <span
                  key={index}
                  className="block h-[calc(var(--space)*1.25)] w-[calc(var(--space)*1.25)] rounded-full bg-[var(--brand)]"
                  style={{ animation: `pulse-dot 1.2s ${index * 0.16}s ease-in-out infinite` }}
                />
              ))}
            </span>
          ) : (
            <ChevronDown size={18} className="text-secondary" />
          )}
        </button>
      ) : null}
      {activeSessionId && live?.tool ? (
        <div className="pointer-events-none absolute bottom-[calc(var(--gap-block)+52px)] left-1/2 -translate-x-1/2 rounded-full border border-subtle bg-raised px-[var(--gap-3)] py-[var(--gap-1)] text-xs-ui text-secondary shadow-popover">
          {live.tool}
        </div>
      ) : null}
    </div>
  )
}

function TranscriptItemView({
  item,
  view,
  isLatest,
}: {
  item: TranscriptItem
  view: 'normal' | 'thinking' | 'verbose'
  isLatest: boolean
}) {
  switch (item.kind) {
    case 'user':
      return <UserMessage message={item.message} isLatest={isLatest} />
    case 'assistant':
      return <Markdown text={item.text} streaming={item.id.startsWith('live-')} />
    case 'thinking':
      return <ThinkingBlock text={item.text} defaultOpen={view === 'verbose'} />
    case 'notice':
      return <NoticeRow role={item.role} text={item.text} tone={item.tone} />
    case 'tool-group':
      return <ToolGroup cards={item.cards as ToolCardView[]} verbose={view === 'verbose'} />
    case 'question':
      return (
        <QuestionCard
          questions={item.questions}
          card={item.card}
          answer={item.answer}
          pending={false}
        />
      )
    default:
      return null
  }
}
