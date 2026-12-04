import { ChevronDown, Folder, Laptop, Plus } from 'lucide-react'
import { permissionModeOf, useSessionStore } from '../../stores/sessionStore'
import { usePrefsStore } from '../../stores/prefsStore'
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
import { t } from '../../i18n/en'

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
  const name = activeProject.split(/[\\/]/).filter(Boolean).pop() ?? activeProject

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
        {projects.map((project) => (
          <MenuItem
            key={project.path}
            icon={<Folder size={14} />}
            onSelect={() => selectProject(project.path)}
          >
            <span className="flex flex-col">
              <span>{project.name}</span>
              <span className="truncate text-xs-ui text-tertiary">{project.path}</span>
            </span>
          </MenuItem>
        ))}
        <MenuSeparator />
        <MenuItem icon={<Plus size={14} />} onSelect={() => void openFolder()}>
          {t.chooseProject}
        </MenuItem>
      </Menu>
      <span
        aria-disabled="true"
        title="Worktrees are not supported by this agent yet"
        className="statusbar-optional inline-flex h-[var(--statusbar-h)] cursor-default items-center gap-[var(--gap-1)] px-[var(--gap-1)] text-xs-ui text-tertiary"
      >
        <span className="grid h-[calc(var(--space)*3.5)] w-[calc(var(--space)*3.5)] place-items-center rounded-[var(--r-xs)] border border-subtle" />
        {t.worktree}
      </span>
    </div>
  )
}

export function StatusBar() {
  const activeSessionId = useSessionStore((state) => state.activeSessionId)
  const activeProject = useSessionStore((state) => state.activeProject)
  const snapshot = useSessionStore((state) =>
    state.activeSessionId ? state.snapshots[state.activeSessionId] : undefined,
  )
  const defaultModel = useSessionStore((state) => state.defaultModel)
  const contextOpen = useUiStore((state) => state.contextOpen)
  const setContextOpen = useUiStore((state) => state.setContextOpen)

  const selection = selectionOf(snapshot?.selection, activeSessionId ? null : defaultModel)
  const catalog = snapshot?.catalog
  const diagnostics = snapshot?.diagnostics
  const provider = providerLabel(catalog, selection, diagnostics?.provider)
  const modelName = modelLabel(catalog, selection, provider, diagnostics?.model)
  const selectedModel = modelOf(catalog, selection)
  const effort = selection?.reasoning_effort ?? selectedModel?.default_reasoning
  const mode = useSessionStore(permissionModeOf) ?? 'auto'
  const running = snapshot?.status === 'running'
  const window = contextWindowOf(catalog, selection)
  const usage = snapshot?.conversation.usage
  const used = usage
    ? usage.input_tokens + usage.cache_creation_input_tokens + usage.cache_read_input_tokens
    : 0
  const percent = window ? Math.min(100, (used / window) * 100) : 0

  return (
    <div
      data-ui="status-bar"
      className="statusbar mx-auto flex w-full max-w-[var(--composer-max)] items-center justify-between gap-[var(--gap-2)] overflow-hidden whitespace-nowrap px-[var(--gap-3)]"
    >
      <div className="flex min-w-0 flex-1 items-center gap-[var(--gap-1)] overflow-hidden">
        {!activeSessionId ? (
          <EnvironmentMenu />
        ) : (
          <span title={activeProject} className="truncate text-xs-ui text-tertiary">
            {activeProject}
          </span>
        )}
      </div>
      <div className="flex shrink-0 items-center gap-[calc(var(--space)*0.5)]">
        <ModelMenu
          catalog={catalog}
          selection={snapshot?.selection}
          disabled={!activeSessionId || !catalog}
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
        {activeSessionId && effort ? (
          <EffortMenu
            selection={selection}
            catalog={catalog}
            disabled={!activeSessionId || !catalog}
          />
        ) : null}
        <PermissionMenu mode={mode} disabled={!activeSessionId} />
        <ContextPopover
          open={contextOpen}
          onOpenChange={setContextOpen}
          project={activeProject}
          snapshot={snapshot}
          trigger={
            <button
              type="button"
              aria-label={t.contextRing}
              title={`${percent.toFixed(0)}% context used`}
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
