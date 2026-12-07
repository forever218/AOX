import { useEffect, useState } from 'react'
import { ChevronDown, Folder, GitBranch, Laptop, Plus } from 'lucide-react'
import type { WorktreeView } from '../../backend/types'
import { backend } from '../../backend'
import {
  activeWorkspace,
  effectivePermissionMode,
  useSessionStore,
} from '../../stores/sessionStore'
import { usePrefsStore } from '../../stores/prefsStore'
import { confirmDialog, promptDialog } from '../../stores/dialogStore'
import { activeProjects, projectLabel } from '../../lib/project'
import { useUiStore } from '../../stores/uiStore'
import { Menu, MenuItem, MenuLabel, MenuSeparator } from '../../components/ui/Overlay'
import {
  contextWindowOf,
  modelLabel,
  modelOf,
  providerLabel,
  selectionOf,
} from '../../lib/catalog'
import { ContextPopover } from '../popovers/ContextPopover'
import { ModelMenu } from '../popovers/ModelMenu'
import { EffortMenu, PermissionMenu } from './StatusMenus'
import { t, tr } from '../../i18n'

function ContextRing({ percent, running }: { percent: number; running: boolean }) {
  const radius = 6.6
  const circumference = 2 * Math.PI * radius
  const dash = (Math.min(100, Math.max(0, percent)) / 100) * circumference
  return (
    <svg width="18" height="18" viewBox="0 0 18 18" aria-hidden>
      <circle cx="9" cy="9" r={radius} fill="none" stroke="var(--ctx-free)" strokeWidth="2" />
      <circle
        cx="9"
        cy="9"
        r={radius}
        fill="none"
        stroke="var(--ctx-messages)"
        strokeWidth="2"
        strokeLinecap="round"
        strokeDasharray={`${dash} ${circumference}`}
        transform="rotate(-90 9 9)"
        style={
          running
            ? {
                animation: 'spin 1.1s linear infinite',
                transformOrigin: '9px 9px',
              }
            : undefined
        }
      />
    </svg>
  )
}

function EnvironmentMenu() {
  const projects = useSessionStore((state) => state.projects)
  const activeProject = useSessionStore((state) => state.activeProject)
  const selectProject = useSessionStore((state) => state.selectProject)
  const addProject = useSessionStore((state) => state.addProject)
  const projectNames = usePrefsStore((state) => state.projectNames)
  const archivedProjects = usePrefsStore((state) => state.archivedProjects)
  const available = activeProjects(projects, archivedProjects)
  const activeInfo = available.find((project) => project.path === activeProject)
  const name =
    (activeInfo ? projectLabel(activeInfo, projectNames) : undefined) ??
    projectNames[activeProject] ??
    activeProject.split(/[\\/]/).filter(Boolean).pop() ??
    activeProject

  const openFolder = async () => {
    try {
      const { open } = await import('@tauri-apps/plugin-dialog')
      const selected = await open({ directory: true, multiple: false, title: t.chooseProject })
      if (typeof selected === 'string') await addProject(selected)
    } catch {
      // Browser preview has no native dialog.
    }
  }

  return (
    <div className="flex items-center gap-[calc(var(--space)*0.5)]">
      <Menu
        trigger={
          <button
            type="button"
            className="statusbar-optional inline-flex h-[var(--statusbar-h)] items-center gap-[var(--gap-1)] rounded-[var(--r-sm)] px-[var(--gap-1)] text-sm-ui text-secondary hover:bg-hover hover:text-primary"
          >
            <Laptop size={14} className="text-tertiary" />
            {t.thisComputer}
            <ChevronDown size={12} className="text-tertiary" />
          </button>
        }
        align="start"
        side="top"
      >
        <MenuLabel>{t.chooseEnvironment}</MenuLabel>
        <MenuItem icon={<Laptop size={14} />} onSelect={() => undefined}>
          {t.thisComputer}
        </MenuItem>
      </Menu>
      <Menu
        trigger={
          <button
            type="button"
            className="inline-flex h-[var(--statusbar-h)] max-w-[calc(var(--space)*55)] items-center gap-[var(--gap-1)] rounded-[var(--r-sm)] px-[var(--gap-1)] text-sm-ui text-secondary hover:bg-hover hover:text-primary"
          >
            <Folder size={14} className="text-tertiary" />
            <span className="truncate">{name}</span>
            <ChevronDown size={12} className="text-tertiary" />
          </button>
        }
        align="start"
        side="top"
      >
        <MenuLabel>{t.environment}</MenuLabel>
        {available.map((project) => (
          <MenuItem
            key={project.path}
            icon={<Folder size={14} />}
            onSelect={() => selectProject(project.path)}
          >
            <span className="flex flex-col">
              <span>{projectLabel(project, projectNames)}</span>
              <span className="truncate text-xs-ui text-tertiary">{project.path}</span>
            </span>
          </MenuItem>
        ))}
        <MenuSeparator />
        <MenuItem icon={<Plus size={14} />} onSelect={() => void openFolder()}>
          {t.chooseProject}
        </MenuItem>
      </Menu>
    </div>
  )
}

function WorktreeMenu() {
  const project = useSessionStore((state) => state.activeProject)
  const workspace = useSessionStore(activeWorkspace)
  const setWorkingDirectory = useSessionStore((state) => state.setWorkingDirectory)
  const [trees, setTrees] = useState<WorktreeView[]>([])
  const [open, setOpen] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const normalize = (path: string) => path.replace(/\\/g, '/').toLowerCase()
  const current = trees.find((tree) => normalize(tree.path) === normalize(workspace))

  useEffect(() => {
    setTrees([])
  }, [project])

  useEffect(() => {
    if (!open || !project) return
    let cancelled = false
    setError(null)
    setTrees([])
    backend
      .listWorktrees(project)
      .then((entries) => {
        if (!cancelled) setTrees(entries)
      })
      .catch((cause) => {
        if (!cancelled) setError(String(cause))
      })
    return () => {
      cancelled = true
    }
  }, [open, project])

  const create = async () => {
    const name = await promptDialog({
      title: tr("New worktree"),
      description: tr("Create a git worktree under .aox/worktrees and switch the session to it."),
      placeholder: tr("Worktree name"),
      confirmLabel: tr("Create"),
    })
    if (!name?.trim()) return
    try {
      const tree = await backend.createWorktree(project, name.trim(), null)
      setTrees((entries) => [...entries, tree])
      await setWorkingDirectory(tree.path)
    } catch (cause) {
      setError(String(cause))
    }
  }

  const remove = async () => {
    if (!current || current.main) return
    const confirmed = await confirmDialog({
      title: tr("Remove worktree"),
      description: tr("Remove worktree {name}?", { name: current.branch || current.path }),
      confirmLabel: tr("Remove"),
      danger: true,
    })
    if (!confirmed) return
    try {
      await backend.removeWorktree(project, current.path, false)
      setTrees((entries) => entries.filter((entry) => entry.path !== current.path))
      await setWorkingDirectory(project)
    } catch (cause) {
      const force = await confirmDialog({
        title: tr("Force remove worktree"),
        description: `${String(cause)}\n\n${tr("Force removal? Uncommitted changes will be lost.")}`,
        confirmLabel: tr("Force remove"),
        danger: true,
      })
      if (!force) return
      try {
        await backend.removeWorktree(project, current.path, true)
        setTrees((entries) => entries.filter((entry) => entry.path !== current.path))
        await setWorkingDirectory(project)
      } catch (forceCause) {
        setError(String(forceCause))
      }
    }
  }

  return (
    <Menu
      onOpenChange={setOpen}
      align="start"
      side="top"
      trigger={
        <button
          type="button"
          className="statusbar-optional inline-flex h-[var(--statusbar-h)] max-w-[calc(var(--space)*40)] items-center gap-[var(--gap-1)] truncate rounded-[var(--r-sm)] px-[var(--gap-1)] text-xs-ui text-secondary hover:bg-hover hover:text-primary"
          title={current ? `${current.branch} · ${current.path}` : tr("Worktree")}
        >
          <GitBranch size={13} className="shrink-0 text-tertiary" />
          <span className="truncate">{current?.branch ?? t.worktree}</span>
        </button>
      }
    >
      <MenuLabel>{tr("Worktree")}</MenuLabel>
      <MenuItem onSelect={() => void setWorkingDirectory(project)}>
        <span className="flex flex-col">
          <span>{tr("Project root")}</span>
          <span className="truncate text-xs-ui text-tertiary">{project}</span>
        </span>
      </MenuItem>
      {trees
        .filter((tree) => !tree.main)
        .map((tree) => (
          <MenuItem
            key={tree.path}
            onSelect={() => void setWorkingDirectory(tree.path)}
          >
            <span className="flex min-w-0 flex-col">
              <span className="truncate">
                {tree.branch}
                {tree.dirty ? tr(" · dirty") : ''}
              </span>
              <span className="truncate text-xs-ui text-tertiary">{tree.path}</span>
            </span>
          </MenuItem>
        ))}
      <MenuSeparator />
      <MenuItem onSelect={() => void create()}>{tr("Create worktree…")}</MenuItem>
      {current && !current.main ? (
        <MenuItem onSelect={() => void remove()}>{tr("Remove current worktree…")}</MenuItem>
      ) : null}
      {error ? (
        <MenuItem disabled>
          <span className="text-xs-ui text-[var(--diff-del)]">{error}</span>
        </MenuItem>
      ) : null}
    </Menu>
  )
}

export function StatusBar() {
  const activeSessionId = useSessionStore((state) => state.activeSessionId)
  const activeProject = useSessionStore((state) => state.activeProject)
  const workspace = useSessionStore(activeWorkspace)
  const snapshot = useSessionStore((state) =>
    state.activeSessionId ? state.snapshots[state.activeSessionId] : undefined,
  )
  const defaultModel = useSessionStore((state) => state.defaultModel)
  const appCatalog = useSessionStore((state) => state.catalog)
  const contextOpen = useUiStore((state) => state.contextOpen)
  const setContextOpen = useUiStore((state) => state.setContextOpen)

  const catalog = snapshot?.catalog ?? appCatalog
  const selection = activeSessionId
    ? (selectionOf(snapshot?.selection) ?? catalog?.default ?? defaultModel ?? null)
    : (defaultModel ?? catalog?.default ?? null)
  const diagnostics = snapshot?.diagnostics
  const provider = providerLabel(catalog, selection, diagnostics?.provider)
  const modelName = modelLabel(catalog, selection, provider, diagnostics?.model)
  const selectedModel = modelOf(catalog, selection)
  const mode = useSessionStore(effectivePermissionMode)
  const running = snapshot?.status === 'running'
  const metrics = snapshot?.metrics
  const usage = snapshot?.conversation.usage
  const window = metrics?.context_window ?? contextWindowOf(catalog, selection)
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

  return (
    <div
      data-ui="status-bar"
      className="statusbar mx-auto flex w-full max-w-[var(--composer-max)] items-center justify-between gap-[var(--gap-2)] overflow-hidden whitespace-nowrap px-[var(--gap-3)]"
    >
      <div className="flex min-w-0 flex-1 items-center gap-[var(--gap-1)] overflow-hidden">
        {!activeSessionId ? (
          <EnvironmentMenu />
        ) : (
          <>
            <span title={workspace} className="truncate text-xs-ui text-tertiary">
              {workspace}
            </span>
            <WorktreeMenu />
          </>
        )}
      </div>
      <div className="flex shrink-0 items-center gap-[calc(var(--space)*0.5)]">
        <ModelMenu
          catalog={catalog}
          selection={selection}
          disabled={running || !catalog}
          trigger={
            <span
              className="flex min-w-0 items-center gap-[var(--gap-1)] overflow-hidden"
              title={`${modelName}${provider ? ` · ${provider}` : ''}`}
            >
              <span className="truncate">{modelName}</span>
              {provider ? (
                <span className="statusbar-provider whitespace-nowrap text-tertiary">
                  · {provider}
                </span>
              ) : null}
            </span>
          }
        />
        {snapshot?.selection.pending ? (
          <span
            className="rounded-[var(--r-sm)] bg-selected px-[var(--gap-1)] text-xs-ui text-[var(--accent-mode)]"
            title={tr("The selection applies at the next step.")}
          >
            {tr("pending")}
          </span>
        ) : null}
        {snapshot?.selection.degraded ? (
          <span
            className="max-w-[calc(var(--space)*40)] truncate rounded-[var(--r-sm)] bg-[var(--diff-del-bg)] px-[var(--gap-1)] text-xs-ui text-[var(--diff-del)]"
            title={snapshot.selection.degraded}
          >
            {tr("degraded")}
          </span>
        ) : null}
        {selectedModel && selectedModel.reasoning_efforts.length > 0 ? (
          <EffortMenu
            selection={selection}
            catalog={catalog}
            disabled={running}
          />
        ) : null}
        <PermissionMenu mode={mode} disabled={running} />
        <ContextPopover
          open={contextOpen}
          onOpenChange={setContextOpen}
          project={activeProject}
          workspace={workspace}
          snapshot={snapshot}
          trigger={
            <button
              type="button"
              aria-label={t.contextRing}
              title={tr("{percent}% context used", { percent: percent.toFixed(0) })}
              className="grid h-[calc(var(--statusbar-h)-6px)] w-[calc(var(--statusbar-h)-6px)] place-items-center rounded-full hover:bg-hover"
            >
              <ContextRing percent={percent} running={Boolean(running)} />
            </button>
          }
        />
      </div>
    </div>
  )
}
