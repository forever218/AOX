import { ChevronDown, Check, Folder, Monitor, Plus, TerminalSquare } from 'lucide-react'
import { BrandMark } from '../../components/ui/BrandMark'
import { Menu, MenuItem, MenuLabel, MenuSeparator } from '../../components/ui/Overlay'
import { t } from '../../i18n/en'
import { useSessionStore } from '../../stores/sessionStore'

export function NewSession() {
  const projects = useSessionStore((state) => state.projects)
  const activeProject = useSessionStore((state) => state.activeProject)
  const selectProject = useSessionStore((state) => state.selectProject)
  const addProject = useSessionStore((state) => state.addProject)
  const openSession = useSessionStore((state) => state.openSession)

  const selected = projects.find((project) => project.path === activeProject)
  const recent = [...projects]
    .sort((a, b) => {
      const aTime = a.sessions[0]?.updated_at ?? 0
      const bTime = b.sessions[0]?.updated_at ?? 0
      return bTime - aTime
    })
    .slice(0, 4)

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
    <div className="flex min-h-0 flex-1 items-start justify-center overflow-y-auto px-[var(--gap-block)] pt-[12vh]">
      <div className="flex w-full max-w-[calc(var(--space)*105)] flex-col items-center">
        <BrandMark size={48} />
        <h1 className="mt-[var(--gap-4)] text-xl-ui font-semibold text-primary">
          {t.newSession}
        </h1>
        <p className="mt-[var(--gap-2)] text-sm-ui text-secondary">
          Choose a project, then describe the task.
        </p>

        <div className="mt-[var(--gap-4)] w-full overflow-hidden rounded-[var(--r-xl)] border border-subtle bg-popover shadow-popover">
          {recent.map((project) => {
            const active = project.path === activeProject
            return (
              <button
                key={project.path}
                type="button"
                onClick={() => selectProject(project.path)}
                className="flex min-h-[var(--toolbar-h)] w-full items-center gap-[var(--gap-2)] px-[var(--pad-panel)] text-left hover:bg-hover"
              >
                <Folder size={16} className="shrink-0 text-tertiary" />
                <span className="min-w-0 flex-1">
                  <span className="block truncate text-sm-ui text-primary">{project.name}</span>
                  <span className="block truncate text-xs-ui text-tertiary">{project.path}</span>
                </span>
                <span className="shrink-0 text-xs-ui text-tertiary">
                  {project.sessions.length}
                </span>
                {active ? <Check size={15} className="shrink-0 text-accent" /> : null}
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
                className="flex min-h-[var(--toolbar-h)] w-full items-center gap-[var(--gap-2)] px-[var(--pad-panel)] text-left text-sm-ui text-secondary hover:bg-hover hover:text-primary"
              >
                <Monitor size={16} className="text-tertiary" />
                <span className="flex-1">{t.chooseEnvironment}</span>
                <ChevronDown size={14} className="text-tertiary" />
              </button>
            }
            align="start"
          >
            <MenuLabel>{t.environment}</MenuLabel>
            <MenuItem icon={<Monitor size={14} />} disabled>
              {t.thisComputer} (current)
            </MenuItem>
            <MenuSeparator />
            <MenuItem icon={<Plus size={14} />} onSelect={() => void chooseFolder()}>
              {t.chooseProject}
            </MenuItem>
          </Menu>
        </div>

        {selected && selected.sessions.length > 0 ? (
          <button
            type="button"
            onClick={() => void openSession(selected.path, selected.sessions[0].id)}
            className="mt-[var(--gap-4)] flex min-h-[var(--toolbar-h)] w-full items-center gap-[var(--gap-2)] rounded-[var(--r-xl)] border border-subtle bg-popover px-[var(--pad-panel)] text-left text-sm-ui text-secondary hover:bg-hover hover:text-primary"
          >
            <TerminalSquare size={16} className="text-tertiary" />
            <span className="flex-1">
              {t.importCount(selected.sessions.length)} · {t.importHint}
            </span>
          </button>
        ) : null}
      </div>
    </div>
  )
}
