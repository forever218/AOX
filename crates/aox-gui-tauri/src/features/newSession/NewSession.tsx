import { useState } from 'react'
import { ChevronDown, Check, Folder, Plus, TerminalSquare, X } from 'lucide-react'
import { Menu, MenuItem, MenuLabel, MenuSeparator } from '../../components/ui/Overlay'
import { t, tr } from '../../i18n'
import { useSessionStore } from '../../stores/sessionStore'
import { usePrefsStore } from '../../stores/prefsStore'
import { activeProjects, projectLabel } from '../../lib/project'

export function NewSession() {
  const projects = useSessionStore((state) => state.projects)
  const activeProject = useSessionStore((state) => state.activeProject)
  const selectProject = useSessionStore((state) => state.selectProject)
  const addProject = useSessionStore((state) => state.addProject)
  const openSession = useSessionStore((state) => state.openSession)
  const projectNames = usePrefsStore((state) => state.projectNames)
  const archivedProjects = usePrefsStore((state) => state.archivedProjects)
  const [dismissedImport, setDismissedImport] = useState<string | null>(null)

  const available = activeProjects(projects, archivedProjects)
  const selected = available.find((project) => project.path === activeProject)
  const recent = [...available]
    .sort((a, b) => {
      const aTime = a.sessions[0]?.updated_at ?? 0
      const bTime = b.sessions[0]?.updated_at ?? 0
      return bTime - aTime
    })
    .slice(0, 4)
  const importable =
    selected && selected.sessions.length > 0 && dismissedImport !== selected.path
      ? selected
      : null

  const chooseFolder = async () => {
    try {
      const { open } = await import('@tauri-apps/plugin-dialog')
      const path = await open({ directory: true, multiple: false, title: t.chooseProject })
      if (typeof path === 'string') await addProject(path)
    } catch {
      // Browser preview has no native folder dialog.
    }
  }

  return (
    <div className="flex min-h-0 flex-1 overflow-y-auto px-[var(--gap-block)]">
      <div className="m-auto flex w-full max-w-[calc(var(--space)*105)] flex-col">
        <div className="w-full overflow-hidden rounded-[var(--r-xl)] border border-subtle bg-popover shadow-popover">
          {recent.map((project) => {
            const active = project.path === activeProject
            return (
              <button
                key={project.path}
                type="button"
                onClick={() => selectProject(project.path)}
                className="flex h-[var(--toolbar-h)] w-full items-center gap-[var(--gap-2)] px-[var(--pad-panel)] text-left hover:bg-hover"
              >
                <Folder size={16} className="shrink-0 text-secondary" />
                <span className="min-w-0 flex-1 truncate text-sm-ui text-primary">
                  {projectLabel(project, projectNames)}
                </span>
                {active ? <Check size={15} className="shrink-0 text-primary" /> : null}
              </button>
            )
          })}
          {recent.length === 0 ? (
            <div className="px-[var(--pad-panel)] py-[var(--gap-3)] text-sm-ui text-tertiary">
              {t.noProjects}
            </div>
          ) : null}
          <div className="h-px bg-subtle" />
          <Menu
            trigger={
              <button
                type="button"
                className="flex h-[var(--toolbar-h)] w-full items-center gap-[var(--gap-2)] px-[var(--pad-panel)] text-left text-sm-ui text-secondary hover:bg-hover hover:text-primary"
              >
                <span className="flex-1">{t.chooseEnvironment}</span>
                <ChevronDown size={14} className="text-tertiary" />
              </button>
            }
            align="start"
          >
            <MenuLabel>{t.environment}</MenuLabel>
            <MenuItem disabled>
              {t.thisComputer} {tr("(current)")}
            </MenuItem>
            <MenuSeparator />
            <MenuItem icon={<Plus size={14} />} onSelect={() => void chooseFolder()}>
              {t.chooseProject}
            </MenuItem>
          </Menu>
        </div>

        {importable ? (
          <div className="mt-[var(--gap-5)] flex h-[var(--toolbar-h)] w-full items-center gap-[var(--gap-2)] rounded-[var(--r-xl)] border border-subtle bg-popover px-[var(--pad-panel)]">
            <TerminalSquare size={16} className="shrink-0 text-tertiary" />
            <button
              type="button"
              onClick={() => void openSession(importable.path, importable.sessions[0].id)}
              className="min-w-0 flex-1 truncate text-left text-sm-ui text-secondary hover:text-primary"
            >
              {t.importSessions(importable.sessions.length)}
            </button>
            <button
              type="button"
              aria-label={t.close}
              title={t.close}
              onClick={() => setDismissedImport(importable.path)}
              className="grid h-[calc(var(--icon-btn)-4px)] w-[calc(var(--icon-btn)-4px)] shrink-0 place-items-center rounded-[var(--r-sm)] text-tertiary hover:bg-hover hover:text-primary"
            >
              <X size={14} />
            </button>
          </div>
        ) : null}
      </div>
    </div>
  )
}
