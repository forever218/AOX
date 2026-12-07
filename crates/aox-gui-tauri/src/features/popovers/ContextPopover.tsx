import { useEffect, useState } from 'react'
import { Folder, GitBranch, GitCompare, Laptop, Plug } from 'lucide-react'
import { backend } from '../../backend'
import type { GitSummary, GuiSnapshot } from '../../backend/types'
import { Popover } from '../../components/ui/Overlay'
import { cn } from '../../lib/cn'
import {
  contextWindowOf,
  formatTokens,
  modelOf,
  selectionOf,
} from '../../lib/catalog'
import { t, tr } from '../../i18n'
import { usePrefsStore } from '../../stores/prefsStore'
import { useSessionStore } from '../../stores/sessionStore'
import { useUiStore } from '../../stores/uiStore'
import { useDockStore } from '../dock/dockStore'

function Row({
  icon,
  label,
  sub,
  right,
  onClick,
}: {
  icon: React.ReactNode
  label: React.ReactNode
  sub?: React.ReactNode
  right?: React.ReactNode
  onClick?: () => void
}) {
  const content = (
    <>
      <span className="grid w-[calc(var(--space)*4.5)] shrink-0 place-items-center text-tertiary">{icon}</span>
      <span className="min-w-0 flex-1">
        <span className="block truncate text-sm-ui text-primary">{label}</span>
        {sub ? <span className="block truncate text-xs-ui text-tertiary">{sub}</span> : null}
      </span>
      {right ? <span className="shrink-0 text-xs-ui text-secondary">{right}</span> : null}
    </>
  )
  if (onClick) {
    return (
      <button
        type="button"
        onClick={onClick}
        className="flex min-h-[var(--toolbar-h)] w-full items-center gap-[var(--gap-2)] rounded-[var(--r-sm)] px-[var(--gap-1)] text-left hover:bg-hover"
      >
        {content}
      </button>
    )
  }
  return (
    <div className="flex min-h-[var(--toolbar-h)] w-full items-center gap-[var(--gap-2)] px-[var(--gap-1)]">
      {content}
    </div>
  )
}

function SectionTitle({ children }: { children: React.ReactNode }) {
  return (
    <div className="mb-[var(--gap-1)] mt-[var(--gap-2)] text-xs-ui font-medium uppercase tracking-[0.04em] text-tertiary first:mt-0">
      {children}
    </div>
  )
}

function Divider() {
  return <div className="my-[var(--gap-2)] h-px bg-subtle" />
}

export function ContextPopover({
  trigger,
  open,
  onOpenChange,
  project,
  workspace,
  snapshot,
}: {
  trigger: React.ReactNode
  open: boolean
  onOpenChange: (open: boolean) => void
  project: string
  workspace?: string
  snapshot: GuiSnapshot | undefined
}) {
  const [git, setGit] = useState<GitSummary | null>(null)
  const gitRoot = workspace || project
  const setSettingsOpen = useUiStore((state) => state.setSettingsOpen)
  const setSettingsSection = usePrefsStore((state) => state.setSettingsSection)
  const openPane = useDockStore((state) => state.open)

  useEffect(() => {
    if (!open) return
    let cancelled = false
    backend
      .gitSummary(gitRoot)
      .then((summary) => !cancelled && setGit(summary))
      .catch(() => !cancelled && setGit(null))
    return () => {
      cancelled = true
    }
  }, [open, gitRoot])

  const selection = selectionOf(snapshot?.selection, useSessionStore.getState().defaultModel)
  const model = modelOf(snapshot?.catalog, selection)
  const metrics = snapshot?.metrics
  const usage = snapshot?.conversation.usage
  const window = metrics?.context_window ?? contextWindowOf(snapshot?.catalog, selection)
  const used = metrics
    ? metrics.context_tokens
    : usage
      ? usage.input_tokens + usage.cache_creation_input_tokens + usage.cache_read_input_tokens
      : 0
  const percent = metrics
    ? Math.min(100, Math.max(0, metrics.context_percent))
    : window
      ? Math.min(100, (used / window) * 100)
      : 0
  const breakdown = metrics?.context_breakdown ?? {}
  const breakdownTotal =
    (breakdown.input ?? 0) + (breakdown.cache_read ?? 0) + (breakdown.cache_creation ?? 0)
  const estimatedGrowth = Math.max(0, used - breakdownTotal)
  const latestOutput = breakdown.output ?? 0
  const sessionTotal = usage
    ? usage.input_tokens + usage.cache_creation_input_tokens + usage.cache_read_input_tokens
    : 0
  const mcpServers = snapshot?.diagnostics.mcp_servers ?? []
  const mcpCount = mcpServers.filter((server) => server.connected).length
  const changes = git?.files.length ?? 0
  const projectNames = usePrefsStore((state) => state.projectNames)
  const projectName =
    projectNames[project]?.trim() ||
    project.split(/[\\/]/).filter(Boolean).pop() ||
    project

  return (
    <Popover
      open={open}
      onOpenChange={onOpenChange}
      trigger={trigger}
      className="w-[calc(var(--space)*70)] p-0"
      align="end"
      side="top"
    >
      <div className="p-[var(--gap-4)]">
        <SectionTitle>{t.environment}</SectionTitle>
        <Row icon={<Laptop size={15} />} label={t.thisComputer} />
        <Row
          icon={<Folder size={15} />}
          label={projectName}
          sub={gitRoot}
        />
        {git ? (
          <Row
            icon={<GitBranch size={15} />}
            label={git.branch}
            sub={`${git.base} → ${t.workingTree}`}
          />
        ) : null}

        <Divider />
        <SectionTitle>{t.context}</SectionTitle>
        {snapshot ? (
          <>
            <div className="mb-[var(--gap-2)] flex items-baseline justify-between">
              <span className="text-lg-ui font-semibold text-primary">
                {percent.toFixed(0)}% {t.used}
              </span>
              <span className="text-xs-ui tabular-nums text-secondary">
                {formatTokens(used)}
                {window ? ` / ${formatTokens(window)}` : ''}
              </span>
            </div>
            <div className="flex h-[calc(var(--space)*1.5)] w-full overflow-hidden rounded-full bg-[var(--ctx-free)]">
              <div
                className="h-full rounded-full bg-[var(--ctx-messages)] transition-[width] duration-300"
                style={{ width: `${Math.max(percent, used > 0 ? 1 : 0)}%` }}
              />
            </div>
            <div className="mt-[var(--gap-2)] flex flex-col">
              <LegendRow
                color="var(--ctx-messages)"
                label={tr("Input (latest request)")}
                tokens={breakdown.input ?? 0}
                percent={null}
              />
              <LegendRow
                color="var(--ctx-neutral)"
                label={tr("Cache read")}
                tokens={breakdown.cache_read ?? 0}
                percent={null}
              />
              <LegendRow
                color="var(--ctx-neutral)"
                label={tr("Cache write")}
                tokens={breakdown.cache_creation ?? 0}
                percent={null}
              />
              {estimatedGrowth > 0 ? (
                <LegendRow
                  color="var(--accent-focus)"
                  label={tr("New since last sample")}
                  tokens={estimatedGrowth}
                  percent={null}
                />
              ) : null}
              <LegendRow
                color="var(--ctx-free)"
                label={t.freeSpace}
                tokens={window ? Math.max(0, window - used) : 0}
                percent={window ? Math.max(0, 100 - percent) : 0}
              />
              <LegendRow
                color="var(--ctx-neutral)"
                label={tr("Output (latest request)")}
                tokens={latestOutput}
                percent={null}
              />
            </div>
            {model ? (
              <div className="mt-[var(--gap-1)] text-xs-ui text-tertiary">
                {tr("{model} · {window} window", {
                  model: model.display_name,
                  window: formatTokens(model.context_window),
                })}
              </div>
            ) : null}
            <div className="mt-[var(--gap-2)] space-y-[calc(var(--space)*0.5)] text-xs-ui leading-[1.45] text-tertiary">
              <div>
                {tr(
                  'Current context is measured from the latest model request. Cached tokens are reused prompt text, not new work.',
                )}
              </div>
              <div>
                {tr('Estimated cost:')}{' '}
                {metrics?.cost_known
                  ? `$${metrics.cost_usd.toFixed(4)}`
                  : tr('unavailable')}
                {metrics
                  ? tr(' · {count} compaction(s)', { count: metrics.compactions })
                  : ''}
              </div>
              <div>
                {tr('Session totals: {prompt} prompt / {completion} completion', {
                  prompt: formatTokens(sessionTotal),
                  completion: formatTokens(usage?.output_tokens ?? 0),
                })}
              </div>
            </div>
          </>
        ) : (
          <div className="text-sm-ui text-tertiary">{tr("No session yet.")}</div>
        )}

        <Divider />
        <Row
          icon={<Plug size={15} />}
          label={t.connectors}
          right={tr("{count} connected", { count: mcpCount })}
          onClick={() => {
            onOpenChange(false)
            setSettingsSection('connectors')
            setSettingsOpen(true)
          }}
        />
        <Row
          icon={<GitCompare size={15} />}
          label={t.changes}
          right={git ? (changes > 0 ? t.fileCount(changes) : t.noChanges) : tr("Git unavailable")}
          onClick={() => {
            onOpenChange(false)
            openPane('diff')
          }}
        />
      </div>
    </Popover>
  )
}

function LegendRow({
  color,
  label,
  tokens,
  percent,
}: {
  color: string
  label: string
  tokens: number
  percent: number | null
}) {
  return (
    <div className="flex h-[calc(var(--space)*6)] items-center gap-[var(--gap-2)] text-xs-ui">
      <span
        className={cn('h-[calc(var(--space)*3)] w-[calc(var(--space)*3)] shrink-0 rounded-[var(--r-xs)]')}
        style={{ background: color }}
      />
      <span className="min-w-0 flex-1 truncate text-secondary">{label}</span>
      <span className="w-[calc(var(--space)*16)] text-right tabular-nums text-secondary">{formatTokens(tokens)}</span>
      <span className="w-[calc(var(--space)*10.5)] text-right tabular-nums text-tertiary">
        {percent === null ? '—' : `${percent.toFixed(1)}%`}
      </span>
    </div>
  )
}
