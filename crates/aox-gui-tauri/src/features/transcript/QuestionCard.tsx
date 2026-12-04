import { useEffect, useState } from 'react'
import { Check } from 'lucide-react'
import type { ToolCardView, UserAnswer, UserQuestion } from '../../backend/types'
import { Button } from '../../components/ui/Button'
import { cn } from '../../lib/cn'
import { t } from '../../i18n/en'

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
  card,
  answer,
  pending,
  onSubmit,
  onSkip,
}: {
  questions: UserQuestion[]
  detail?: string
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

  useEffect(() => {
    setAnswers(
      Object.fromEntries(questions.map((question) => [question.id, { selected: [], custom: '' }])),
    )
  }, [questions])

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
      {detail ? <div className="prose-aox mb-[var(--gap-3)] text-secondary">{detail}</div> : null}
      <div className="mb-[var(--gap-3)] flex items-center justify-between">
        <span className="text-sm-ui font-medium text-primary">{t.questionTitle}</span>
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
              <div className="mb-[var(--gap-2)] text-sm-ui font-medium text-primary">
                {question.question}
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
