import type { DiffLine, DiffView } from '../backend/types'
import { cn } from '../lib/cn'
import { tr } from '../i18n'

const STRIPE = {
  add: 'repeating-linear-gradient(135deg, var(--diff-add) 0 2px, transparent 2px 4px)',
  remove: 'repeating-linear-gradient(135deg, var(--diff-del) 0 2px, transparent 2px 4px)',
  context: 'transparent',
}

export function DiffLineRow({ line }: { line: DiffLine }) {
  return (
    <div
      className={cn(
        'flex min-h-[var(--code-leading)] items-stretch text-code',
        line.kind === 'add' && 'bg-[var(--diff-add-bg)]',
        line.kind === 'remove' && 'bg-[var(--diff-del-bg)]',
      )}
    >
      <span
        aria-hidden
        className="w-[calc(var(--space)*0.75)] shrink-0"
        style={{ backgroundImage: STRIPE[line.kind] }}
      />
      <span className="w-[calc(var(--space)*11)] shrink-0 select-none pr-[var(--gap-2)] text-right text-tertiary">
        {line.old_line ?? ''}
      </span>
      <span className="w-[calc(var(--space)*11)] shrink-0 select-none pr-[var(--gap-2)] text-right text-tertiary">
        {line.new_line ?? ''}
      </span>
      <span className="min-w-0 flex-1 whitespace-pre pr-[var(--gap-3)] text-primary">
        {line.text || ' '}
      </span>
    </div>
  )
}

export function DiffBlock({ diff, maxHeight }: { diff: DiffView; maxHeight?: number }) {
  return (
    <div className="overflow-auto" style={maxHeight ? { maxHeight } : undefined}>
      <div className="min-w-max py-[var(--gap-1)]">
        {diff.lines.map((line, index) => (
          <DiffLineRow key={`${index}-${line.old_line}-${line.new_line}`} line={line} />
        ))}
      </div>
      {diff.truncated ? (
        <div className="px-[var(--gap-3)] py-[var(--gap-1)] text-xs-ui text-tertiary">
          {tr("Diff truncated")}
        </div>
      ) : null}
    </div>
  )
}
