import { useEffect, useMemo, useState } from 'react'
import {
  ChevronDown,
  ChevronRight,
  FileCode2,
  FileJson,
  FileText,
  Search,
} from 'lucide-react'
import { backend } from '../../backend'
import type { DiffView, GitSummary } from '../../backend/types'
import { DiffBlock } from '../../components/DiffLines'
import { cn } from '../../lib/cn'
import { parseUnifiedDiff } from '../../lib/diff'
import { t, tr } from '../../i18n'

function FileIcon({ path }: { path: string }) {
  const extension = path.split('.').pop()?.toLowerCase()
  if (extension === 'json' || extension === 'jsonl') return <FileJson size={14} />
  if (['rs', 'ts', 'tsx', 'js', 'jsx', 'py', 'go'].includes(extension ?? '')) {
    return <FileCode2 size={14} />
  }
  return <FileText size={14} />
}

export function DiffPane({ project }: { project: string }) {
  const [git, setGit] = useState<GitSummary | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [expanded, setExpanded] = useState<Set<string>>(new Set())
  const [diffs, setDiffs] = useState<Record<string, DiffView>>({})
  const [filter, setFilter] = useState('')

  useEffect(() => {
    let cancelled = false
    setGit(null)
    setError(null)
    backend
      .gitSummary(project)
      .then((summary) => !cancelled && setGit(summary))
      .catch((reason) => !cancelled && setError(String(reason)))
    return () => {
      cancelled = true
    }
  }, [project])

  const files = useMemo(() => {
    const query = filter.trim().toLowerCase()
    return (git?.files ?? []).filter(
      (file) => !query || file.path.toLowerCase().includes(query),
    )
  }, [git, filter])

  const large =
    (git?.files.length ?? 0) > 40 ||
    (git?.files.reduce((total, file) => total + file.additions + file.deletions, 0) ?? 0) > 3000

  const toggle = async (path: string) => {
    const next = new Set(expanded)
    if (next.has(path)) next.delete(path)
    else next.add(path)
    setExpanded(next)
    if (!diffs[path] && next.has(path)) {
      try {
        const result = await backend.gitFileDiff(project, path)
        const view = parseUnifiedDiff(result.text, result.truncated)
        view.path = path
        setDiffs((current) => ({ ...current, [path]: view }))
      } catch (reason) {
        setError(String(reason))
      }
    }
  }

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex h-[var(--toolbar-h)] shrink-0 items-center gap-[var(--gap-2)] border-b border-subtle px-[var(--gap-2)]">
        <span
          className="inline-flex h-[calc(var(--icon-btn)+2px)] items-center gap-[var(--gap-1)] px-[var(--gap-1)] text-sm-ui text-secondary"
          title={tr("Compare against the base branch")}
        >
          <span className="font-medium text-primary">{git?.base ?? 'main'}</span>
          <span className="text-tertiary">→</span>
          <span>{t.workingTree}</span>
        </span>
        {large ? (
          <span className="rounded-full border border-subtle px-[var(--gap-2)] py-[calc(var(--space)*0.25)] text-xs-ui text-tertiary">
            {t.largeDiff}
          </span>
        ) : null}
        <span className="ml-auto text-xs-ui text-tertiary">
          {git ? t.fileCount(git.files.length) : t.loading}
        </span>
        <label className="flex h-[calc(var(--icon-btn)+2px)] w-[calc(var(--space)*33)] items-center gap-[var(--gap-1)] rounded-[var(--r-sm)] border border-subtle bg-canvas px-[var(--gap-1)]">
          <Search size={13} className="shrink-0 text-tertiary" />
          <input
            value={filter}
            onChange={(event) => setFilter(event.target.value)}
            placeholder={tr("Filter files")}
            className="min-w-0 flex-1 bg-transparent text-xs-ui text-primary placeholder:text-tertiary"
          />
        </label>
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto">
        {error ? (
          <div className="p-[var(--gap-3)] text-sm-ui text-[var(--diff-del)]">{error}</div>
        ) : !git ? (
          <div className="p-[var(--gap-3)] text-sm-ui text-tertiary">{t.loading}</div>
        ) : files.length === 0 ? (
          <div className="p-[var(--gap-3)] text-sm-ui text-tertiary">{t.noChanges}</div>
        ) : (
          files.map((file) => {
            const open = expanded.has(file.path)
            const directory = file.path.includes('/')
              ? file.path.slice(0, file.path.lastIndexOf('/'))
              : ''
            const name = file.path.split('/').pop() ?? file.path
            return (
              <div key={file.path} className="border-b border-subtle last:border-b-0">
                <button
                  type="button"
                  onClick={() => void toggle(file.path)}
                  className="flex min-h-[var(--file-row-h)] w-full items-center gap-[var(--gap-2)] px-[var(--gap-2)] text-left hover:bg-hover"
                >
                  <span className="grid w-[calc(var(--space)*3.5)] shrink-0 place-items-center text-tertiary">
                    {open ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
                  </span>
                  <span
                    className={cn(
                      'shrink-0',
                      file.status === 'added'
                        ? 'text-[var(--diff-add)]'
                        : file.status === 'deleted'
                          ? 'text-[var(--diff-del)]'
                          : 'text-tertiary',
                    )}
                  >
                    <FileIcon path={file.path} />
                  </span>
                  <span
                    className={cn(
                      'shrink-0 max-w-[46%] truncate text-sm-ui',
                      file.status === 'added' ? 'text-[var(--diff-add)]' : 'text-primary',
                    )}
                  >
                    {name}
                  </span>
                  {directory ? (
                    <span className="min-w-0 flex-1 truncate text-xs-ui text-tertiary">
                      {directory}
                    </span>
                  ) : (
                    <span className="flex-1" />
                  )}
                  <span className="shrink-0 text-xs-ui tabular-nums text-[var(--diff-add)]">
                    +{file.additions}
                  </span>
                  <span className="shrink-0 text-xs-ui tabular-nums text-[var(--diff-del)]">
                    −{file.deletions}
                  </span>
                </button>
                {open ? (
                  <div className="border-t border-subtle bg-pane">
                    {diffs[file.path] ? (
                      <DiffBlock diff={diffs[file.path]} maxHeight={460} />
                    ) : (
                      <div className="p-[var(--gap-2)] text-xs-ui text-tertiary">{t.loading}</div>
                    )}
                  </div>
                ) : null}
              </div>
            )
          })
        )}
      </div>
    </div>
  )
}
