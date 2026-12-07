import { useEffect, useState } from 'react'
import { Check, ExternalLink } from 'lucide-react'
import { backend } from '../../backend'
import type {
  QuestionIntent,
  ToolCardView,
  UserAnswer,
  UserQuestion,
} from '../../backend/types'
import { Button } from '../../components/ui/Button'
import { cn } from '../../lib/cn'
import { t, tr } from '../../i18n'
import { Markdown } from './Markdown'

function AnsweredQuestion({
  questions,
  answer,
}: {
  questions: UserQuestion[]
  answer: string | null
}) {
  return (
    <div className="rounded-[var(--r-lg)] border border-subtle px-[var(--gap-4)] py-[var(--gap-3)]">
      <div className="text-sm-ui text-secondary">{t.questionTitle}</div>
      {questions.map((question) => (
        <div key={question.id} className="mt-[var(--gap-2)]">
          {question.header ? (
            <div className="text-xs-ui uppercase tracking-[0.04em] text-tertiary">
              {question.header}
            </div>
          ) : null}
          <div className="text-sm-ui font-medium text-primary">{question.question}</div>
        </div>
      ))}
      <div className="mt-[var(--gap-2)] flex items-start gap-[var(--gap-2)] text-sm-ui text-secondary">
        <Check size={15} className="mt-[calc(var(--space)*0.5)] shrink-0 text-[var(--diff-add)]" />
        <span>{answer || t.questionSkip}</span>
      </div>
    </div>
  )
}

export function QuestionCard({
  questions,
  detail,
  intent,
  card,
  answer,
  pending,
  onSubmit,
  onSkip,
}: {
  questions: UserQuestion[]
  detail?: string
  intent?: QuestionIntent
  card?: ToolCardView
  answer?: string | null
  pending?: boolean
  onSubmit?: (answers: UserAnswer[]) => void
  onSkip?: () => void
}) {
  const [answers, setAnswers] = useState<
    Record<string, { selected: string[]; custom: string }>
  >(() =>
    Object.fromEntries(questions.map((question) => [question.id, { selected: [], custom: '' }])),
  )
  const questionSignature = questions.map((question) => question.id).join('|')

  useEffect(() => {
    setAnswers(
      Object.fromEntries(questions.map((question) => [question.id, { selected: [], custom: '' }])),
    )
    // Reset only when the question set changes, not on every streaming snapshot.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [questionSignature])

  if (!pending) {
    return <AnsweredQuestion questions={questions} answer={answer ?? null} />
  }

  const toggle = (question: UserQuestion, label: string) => {
    setAnswers((current) => {
      const entry = current[question.id] ?? { selected: [], custom: '' }
      if (question.multiSelect) {
        return {
          ...current,
          [question.id]: {
            selected: entry.selected.includes(label)
              ? entry.selected.filter((value) => value !== label)
              : [...entry.selected, label],
            custom: entry.custom,
          },
        }
      }
      return {
        ...current,
        [question.id]: { selected: [label], custom: '' },
      }
    })
  }

  const setCustom = (question: UserQuestion, value: string) => {
    setAnswers((current) => ({
      ...current,
      [question.id]: {
        selected: question.multiSelect
          ? current[question.id]?.selected ?? []
          : [] /* a custom answer cannot be combined with a single choice */,
        custom: value,
      },
    }))
  }

  useEffect(() => {
    if (!pending) return
    const onKey = (event: KeyboardEvent) => {
      const target = event.target as HTMLElement | null
      if (
        target &&
        (target.tagName === 'INPUT' ||
          target.tagName === 'TEXTAREA' ||
          target.isContentEditable)
      ) {
        return
      }
      const index = Number(event.key)
      const question = questions[0]
      if (!question || !Number.isInteger(index) || index < 1 || index > 9) return
      const option = question.options[index - 1]
      if (!option) return
      event.preventDefault()
      toggle(question, option.label)
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  })

  const submit = () => {
    const payload: UserAnswer[] = questions.map((question) => {
      const entry = answers[question.id] ?? { selected: [], custom: '' }
      return {
        id: question.id,
        selected: entry.selected,
        ...(entry.custom.trim() ? { custom: entry.custom.trim() } : {}),
      }
    })
    onSubmit?.(payload)
  }

  return (
    <div className="rounded-[var(--r-lg)] border border-[var(--border-default)] bg-pane px-[var(--gap-5)] py-[var(--gap-4)]">
      {detail ? (
        <div className="mb-[var(--gap-3)] max-h-[min(48vh,420px)] overflow-y-auto rounded-[var(--r-sm)] border border-subtle bg-canvas p-[var(--gap-3)]">
          {intent === 'plan_review' ? (
            <Markdown text={detail} />
          ) : (
            <div className="prose-aox text-secondary">{detail}</div>
          )}
        </div>
      ) : null}
      <div className="mb-[var(--gap-3)] flex items-center justify-between">
        <span className="text-sm-ui font-medium text-primary">
          {intent === 'plan_review' ? tr("Plan review") : t.questionTitle}
        </span>
        {card ? <span className="text-xs-ui text-tertiary">{card.name}</span> : null}
      </div>
      <div className="flex flex-col gap-[var(--gap-4)]">
        {questions.map((question, questionIndex) => {
          const entry = answers[question.id] ?? { selected: [], custom: '' }
          return (
            <div key={question.id}>
              {question.header ? (
                <div className="mb-[var(--gap-1)] text-xs-ui uppercase tracking-[0.04em] text-tertiary">
                  {question.header}
                </div>
              ) : null}
              <div className="mb-[var(--gap-2)] flex flex-wrap items-center gap-[var(--gap-2)] text-sm-ui font-medium text-primary">
                <span>{question.question}</span>
                {(() => {
                  const match = question.question.match(/https?:\/\/[^\s]+/)
                  if (!match) return null
                  return (
                    <Button
                      size="sm"
                      variant="ghost"
                      onClick={() => void backend.openExternal(match[0])}
                    >
                      <ExternalLink size={13} /> {tr("Open link")}
                    </Button>
                  )
                })()}
              </div>
              {question.multiSelect ? (
                <div className="mb-[var(--gap-1)] text-xs-ui text-tertiary">{t.multipleChoice}</div>
              ) : null}
              <div className="flex flex-col gap-[var(--gap-1)]">
                {question.options.map((option, optionIndex) => {
                  const selected = entry.selected.includes(option.label)
                  const shortcut =
                    questionIndex === 0 && optionIndex < 9 ? String(optionIndex + 1) : null
                  return (
                    <button
                      key={option.label}
                      type="button"
                      onClick={() => toggle(question, option.label)}
                      className={cn(
                        'flex min-h-[var(--toolbar-h)] w-full items-start gap-[var(--gap-2)] rounded-[var(--r-md)] border px-[var(--gap-3)] py-[var(--gap-2)] text-left transition-colors',
                        selected
                          ? 'border-[var(--accent-focus)] bg-selected'
                          : 'border-subtle hover:bg-hover',
                      )}
                    >
                      <span className="mt-[calc(var(--space)*0.25)] grid h-[calc(var(--space)*4.5)] w-[calc(var(--space)*4.5)] shrink-0 place-items-center rounded-[var(--r-xs)] border border-[var(--border-strong)] text-xs-ui text-secondary">
                        {selected ? <Check size={12} className="text-[var(--accent-focus)]" /> : shortcut}
                      </span>
                      <span className="min-w-0">
                        <span className="block text-sm-ui text-primary">{option.label}</span>
                        {option.description ? (
                          <span className="mt-[calc(var(--space)*0.5)] block text-xs-ui leading-[1.4] text-secondary">
                            {option.description}
                          </span>
                        ) : null}
                      </span>
                    </button>
                  )
                })}
                <div className="flex min-h-[var(--toolbar-h)] items-center gap-[var(--gap-2)] rounded-[var(--r-md)] border border-subtle px-[var(--gap-3)]">
                  <span className="w-[calc(var(--space)*4.5)] shrink-0 text-center text-xs-ui text-tertiary">✎</span>
                  <input
                    value={entry.custom}
                    onChange={(event) => setCustom(question, event.target.value)}
                    placeholder={t.questionOtherPlaceholder}
                    className="h-full min-w-0 flex-1 bg-transparent text-sm-ui text-primary placeholder:text-tertiary"
                  />
                </div>
              </div>
            </div>
          )
        })}
      </div>
      <div className="mt-[var(--gap-3)] flex items-center justify-end gap-[var(--gap-2)]">
        <Button variant="ghost" onClick={onSkip}>
          {t.questionSkip}
        </Button>
        <Button variant="primary" onClick={submit}>
          {t.select}
        </Button>
      </div>
    </div>
  )
}
