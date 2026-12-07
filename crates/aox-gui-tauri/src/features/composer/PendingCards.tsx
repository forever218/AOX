import { ShieldAlert } from 'lucide-react'
import type { ApprovalView, QuestionView } from '../../backend/types'
import { Button } from '../../components/ui/Button'
import { t } from '../../i18n'
import { useSessionStore } from '../../stores/sessionStore'
import { QuestionCard } from '../transcript/QuestionCard'

function approvalDetail(approval: ApprovalView): string {
  const input = approval.input as Record<string, unknown> | null
  if (input && typeof input === 'object') {
    if (typeof input.command === 'string') return input.command
    if (typeof input.path === 'string') return input.path
  }
  try {
    return JSON.stringify(approval.input, null, 2)
  } catch {
    return String(approval.input)
  }
}

function ApprovalCard({ approval }: { approval: ApprovalView }) {
  const approve = useSessionStore((state) => state.approve)
  return (
    <div className="mb-[var(--gap-2)] rounded-[var(--r-lg)] border border-[var(--accent-mode)]/40 bg-pane shadow-popover">
      <div className="flex items-center gap-[var(--gap-2)] border-b border-subtle px-[var(--gap-4)] py-[var(--gap-2)]">
        <ShieldAlert size={16} className="text-[var(--accent-mode)]" />
        <span className="text-sm-ui font-medium text-primary">{t.approvalTitle}</span>
        <span className="rounded-[var(--r-xs)] bg-raised px-[var(--gap-1)] py-[calc(var(--space)*0.25)] font-mono text-xs-ui text-secondary">
          {approval.tool_name}
        </span>
      </div>
      <div className="px-[var(--gap-4)] py-[var(--gap-3)]">
        <div className="text-sm-ui text-secondary">{approval.reason}</div>
        <pre className="text-code mt-[var(--gap-2)] max-h-[calc(var(--space)*35)] overflow-auto whitespace-pre-wrap rounded-[var(--r-sm)] border border-subtle bg-canvas p-[var(--gap-2)] text-primary">
          {approvalDetail(approval)}
        </pre>
        {approval.rule_preview ? (
          <div className="mt-[var(--gap-2)] text-xs-ui text-tertiary">{approval.rule_preview}</div>
        ) : null}
      </div>
      <div className="flex items-center justify-end gap-[var(--gap-2)] border-t border-subtle px-[var(--gap-4)] py-[var(--gap-2)]">
        <Button variant="ghost" onClick={() => void approve('deny')}>
          {t.deny}
        </Button>
        <Button onClick={() => void approve('allow_always')}>{t.allowAlways}</Button>
        <Button variant="primary" onClick={() => void approve('allow_once')}>
          {t.allowOnce}
        </Button>
      </div>
    </div>
  )
}

function QuestionPending({ question }: { question: QuestionView }) {
  const answer = useSessionStore((state) => state.answer)
  return (
    <div className="mb-[var(--gap-2)]">
      <QuestionCard
        questions={question.questions}
        detail={question.detail}
        intent={question.intent}
        pending
        onSubmit={(answers) => void answer(answers)}
        onSkip={() =>
          void answer(
            question.questions.map((entry) => ({ id: entry.id, selected: [] })),
          )
        }
      />
    </div>
  )
}

export function PendingCards() {
  const snapshot = useSessionStore((state) =>
    state.activeSessionId ? state.snapshots[state.activeSessionId] : undefined,
  )
  const approval = snapshot?.conversation.pending_approval
  const question = snapshot?.conversation.pending_question
  if (!approval && !question) return null
  return (
    <div className="mx-auto w-full max-w-[var(--composer-max)] px-[var(--gap-3)]">
      {approval ? <ApprovalCard approval={approval} /> : null}
      {question ? <QuestionPending question={question} /> : null}
    </div>
  )
}
