import { useState } from 'react'
import {
  Archive,
  Briefcase,
  Check,
  ChevronDown,
  Clock3,
  Code2,
  MoreHorizontal,
  Pencil,
  Pin,
  Plus,
  Search,
  Settings as SettingsIcon,
  X,
} from 'lucide-react'
import { IconButton } from '../../components/ui/Button'
import { BrandAvatar } from '../../components/ui/BrandMark'
import { Menu, MenuItem, MenuSeparator } from '../../components/ui/Overlay'
import {
  ContextMenu,
  ContextMenuItem,
  ContextMenuSeparator,
} from '../../components/ui/ContextMenu'
import { SlotHost } from '../../core/modules'
import { t, tr } from '../../i18n'
import { cn } from '../../lib/cn'
import { relativeTime } from '../../lib/time'
import { usePrefsStore } from '../../stores/prefsStore'
import { confirmDialog, promptDialog } from '../../stores/dialogStore'
import { sessionTitle, useSessionStore } from '../../stores/sessionStore'
import type { SessionSummary } from '../../backend/types'
import { useUiStore } from '../../stores/uiStore'

function SidebarAction({
  icon,
  label,
  onClick,
  active,
}: {
  icon: React.ReactNode
  label: string
  onClick: () => void
  active?: boolean
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      className={cn(
        'flex h-[var(--sidebar-row-h)] w-full items-center gap-[calc(var(--gap-2)+2px)] rounded-[var(--r-md)] px-[var(--pad-row-x)] text-sm-ui text-primary transition-colors duration-100 hover:bg-hover',
        active && 'bg-selected',
      )}
    >
      <span className="grid w-[calc(var(--space)*4.5)] shrink-0 place-items-center text-secondary">{icon}</span>
      <span className="truncate">{label}</span>
    </button>
  )
}

function GroupHeader({
  label,
  collapsed,
  onToggle,
  count,
  onRemove,
}: {
  label: string
  collapsed: boolean
  onToggle: () => void
  count?: number
  onRemove?: () => void
}) {
  return (
    <div className="group flex h-[var(--tree-row-h)] w-full items-center rounded-[var(--r-sm)] hover:bg-hover">
      <button
        type="button"
        onClick={onToggle}
        className="flex min-w-0 flex-1 items-center gap-[var(--gap-1)] px-[var(--pad-row-x)] text-sm-ui font-medium text-secondary hover:text-primary"
      >
        <ChevronDown
          size={14}
          className={cn('shrink-0 text-tertiary transition-transform', collapsed && '-rotate-90')}
        />
        <span className="truncate">{label}</span>
        {count !== undefined ? (
          <span className="ml-auto text-xs-ui text-tertiary">{count}</span>
        ) : null}
      </button>
      {onRemove ? (
        <IconButton
          label={t.removeProject}
          tooltip={t.removeProject}
          className="mr-[calc(var(--space)*1)] opacity-0 group-hover:opacity-100 focus-within:opacity-100"
          onClick={onRemove}
        >
          <X size={12} />
        </IconButton>
      ) : null}
    </div>
  )
}

function SessionRow({
  session,
  project,
  active,
  running,
  attention,
  sectionId,
  pinned: pinnedProp,
}: {
  session: SessionSummary
  project: string
  pinned?: boolean
  active: boolean
  running: boolean
  attention: boolean
  sectionId?: string
}) {
  const pinned = Boolean(session.pinned) || Boolean(pinnedProp)
  const openSession = useSessionStore((state) => state.openSession)
  const forkSession = useSessionStore((state) => state.forkSession)
  const renameSession = useSessionStore((state) => state.renameSession)
  const archiveSession = useSessionStore((state) => state.archiveSession)
  const deleteSession = useSessionStore((state) => state.deleteSession)
  const pinSession = useSessionStore((state) => state.pinSession)
  const snapshot = useSessionStore((state) => state.snapshots[session.id])
  const startNewSession = useSessionStore((state) => state.startNewSession)
  const removeFromSection = usePrefsStore((state) => state.removeFromSection)
  const [hovered, setHovered] = useState(false)
  const [menuOpen, setMenuOpen] = useState(false)
  const title = sessionTitle(snapshot, session)

  const rename = async () => {
    const next = await promptDialog({
      title: t.renameSession,
      initialValue: title,
      confirmLabel: t.save,
    })
    if (next === null) return
    await renameSession(project, session.id, next.trim() || null)
  }

  const remove = async () => {
    const confirmed = await confirmDialog({
      title: t.delete,
      description: tr("Delete \"{title}\"? The session log is removed permanently.", { title }),
      confirmLabel: t.delete,
      danger: true,
    })
    if (!confirmed) return
    await deleteSession(project, session.id)
  }

  return (
    <div
      data-ui="sidebar-row"
      role="button"
      tabIndex={0}
      draggable
      onDragStart={(event) => {
        event.dataTransfer.setData('text/aox-session', session.id)
        event.dataTransfer.effectAllowed = 'move'
      }}
      onClick={() => void openSession(project, session.id)}
      onKeyDown={(event) => {
        if (event.key === 'Enter' || event.key === ' ') {
          event.preventDefault()
          void openSession(project, session.id)
        }
      }}
      onContextMenu={(event) => {
        event.preventDefault()
        event.stopPropagation()
        setMenuOpen(true)
      }}
      onMouseEnter={() => setHovered(true)}
      onMouseLeave={() => setHovered(false)}
      className={cn(
        'group relative flex h-[var(--sidebar-row-h)] w-full cursor-default items-center gap-[calc(var(--gap-2)+2px)] rounded-[var(--r-md)] px-[var(--pad-row-x)] text-sm-ui text-primary transition-colors duration-100 hover:bg-hover',
        active && 'bg-selected',
      )}
      title={`${title} · ${relativeTime(session.updated_at)}`}
    >
      {pinned ? (
        <Code2 size={15} className="shrink-0 text-tertiary" />
      ) : (
        <span className="w-[calc(var(--space)*3.75)] shrink-0" />
      )}
      <span className={cn('min-w-0 flex-1 truncate', active && 'text-primary')}>{title}</span>
      <span className="relative grid w-[var(--icon-btn)] shrink-0 place-items-center">
        {running ? (
          <span
            className={cn(
              'block h-[calc(var(--space)*2.5)] w-[calc(var(--space)*2.5)] rounded-full border-2 border-[var(--border-strong)] border-t-[var(--brand)] spin',
              (hovered || active) && 'opacity-0',
            )}
          />
        ) : attention ? (
          <span
            className={cn(
              'block h-[calc(var(--space)*1.5)] w-[calc(var(--space)*1.5)] rounded-full bg-[var(--accent-focus)]',
              (hovered || active) && 'opacity-0',
            )}
          />
        ) : null}
        <span
          className={cn(
            'absolute inset-0 flex items-center justify-center opacity-0 transition-opacity',
            (hovered || active) && 'opacity-100',
          )}
        >
          <Menu
            open={menuOpen}
            onOpenChange={setMenuOpen}
            trigger={
              <span
                role="button"
                tabIndex={-1}
                aria-label={t.sessionMenu}
                onClick={(event) => event.stopPropagation()}
                className="grid h-[calc(var(--icon-btn)-6px)] w-[calc(var(--icon-btn)-6px)] place-items-center rounded-[var(--r-sm)] text-secondary hover:bg-selected hover:text-primary"
              >
                <MoreHorizontal size={15} />
              </span>
            }
            align="start"
          >
            <MenuItem onSelect={() => void pinSession(project, session.id, !pinned)}>
              {pinned ? t.unpin : t.pin}
            </MenuItem>
            <MenuItem
              disabled={running}
              onSelect={() => void forkSession(project, session.id)}
            >
              {t.fork}
            </MenuItem>
            <MenuItem onSelect={() => void rename()}>{t.rename}</MenuItem>
            <MenuItem
              onSelect={() => void archiveSession(project, session.id, !session.archived)}
            >
              {session.archived ? t.unarchive : t.archive}
            </MenuItem>
            <MenuItem onSelect={() => void remove()}>{t.delete}</MenuItem>
            <MenuSeparator />
            <MenuItem onSelect={() => void openSession(project, session.id)}>{t.select}</MenuItem>
            <MenuItem onSelect={() => void openSession(project, session.id, true)}>
              {tr("Open read-only")}
            </MenuItem>
            {sectionId ? (
              <MenuItem onSelect={() => removeFromSection(sectionId, session.id)}>
                {tr("Remove from section")}
              </MenuItem>
            ) : null}
            <MenuSeparator />
            <MenuItem onSelect={() => startNewSession(project)}>{t.newSession}</MenuItem>
          </Menu>
        </span>
      </span>
    </div>
  )
}

export function Sidebar() {
  const projects = useSessionStore((state) => state.projects)
  const activeSessionId = useSessionStore((state) => state.activeSessionId)
  const snapshots = useSessionStore((state) => state.snapshots)
  const startNewSession = useSessionStore((state) => state.startNewSession)
  const addProject = useSessionStore((state) => state.addProject)
  const removeProject = useSessionStore((state) => state.removeProject)
  const activeProject = useSessionStore((state) => state.activeProject)
  const unread = useSessionStore((state) => state.unread)
  const collapsedGroups = usePrefsStore((state) => state.collapsedGroups)
  const toggleGroup = usePrefsStore((state) => state.toggleGroup)
  const sections = usePrefsStore((state) => state.sessionSections)
  const createSection = usePrefsStore((state) => state.createSection)
  const renameSection = usePrefsStore((state) => state.renameSection)
  const deleteSection = usePrefsStore((state) => state.deleteSection)
  const addToSection = usePrefsStore((state) => state.addToSection)
  const projectNames = usePrefsStore((state) => state.projectNames)
  const pinnedProjects = usePrefsStore((state) => state.pinnedProjects)
  const archivedProjects = usePrefsStore((state) => state.archivedProjects)
  const renameProject = usePrefsStore((state) => state.renameProject)
  const toggleProjectPinned = usePrefsStore((state) => state.toggleProjectPinned)
  const toggleProjectArchived = usePrefsStore((state) => state.toggleProjectArchived)
  const [showArchivedProjects, setShowArchivedProjects] = useState(false)
  const [projectMenu, setProjectMenu] = useState<{
    path: string
    name: string
    x: number
    y: number
  } | null>(null)
  const [sectionMenu, setSectionMenu] = useState<{
    id: string
    name: string
    x: number
    y: number
  } | null>(null)
  const setSettingsOpen = useUiStore((state) => state.setSettingsOpen)
  const setSettingsSection = usePrefsStore((state) => state.setSettingsSection)
  const setSearchOpen = useUiStore((state) => state.setSearchOpen)
  const setRoutinesOpen = useUiStore((state) => state.setRoutinesOpen)
  const [showArchived, setShowArchived] = useState(false)

  const activeProjects = projects.filter(
    (project) => !archivedProjects.includes(project.path),
  )
  const allSessions = activeProjects.flatMap((project) =>
    project.sessions.map((session) => ({ session, project: project.path })),
  )
  const isPinned = (session: SessionSummary) => Boolean(session.pinned)
  const pinned = allSessions.filter(
    (entry) => !entry.session.archived && isPinned(entry.session),
  )
  const archived = allSessions.filter((entry) => entry.session.archived)
  const sectionedIds = new Set(sections.flatMap((section) => section.sessionIds))
  const displayProjectName = (project: { path: string; name: string }) =>
    projectNames[project.path]?.trim() || project.name
  const orderedProjects = [...projects].sort((left, right) => {
    const leftPinned = pinnedProjects.includes(left.path) ? 0 : 1
    const rightPinned = pinnedProjects.includes(right.path) ? 0 : 1
    return leftPinned - rightPinned
  })
  const visibleProjects = orderedProjects.filter(
    (project) =>
      showArchivedProjects || !archivedProjects.includes(project.path),
  )

  const openFolder = async () => {
    try {
      const { open } = await import('@tauri-apps/plugin-dialog')
      const selected = await open({ directory: true, multiple: false, title: t.chooseProject })
      if (typeof selected === 'string') await addProject(selected)
    } catch {
      // Browser preview has no native folder dialog.
    }
  }

  return (
    <aside
      data-ui="sidebar"
      className="flex h-full w-[var(--sidebar-w)] min-w-[var(--sidebar-w)] flex-col border-r border-subtle bg-sidebar no-select"
    >
      <div className="flex flex-col gap-[calc(var(--space)*0.5)] p-[var(--gap-2)]">
        <SidebarAction
          icon={<Plus size={18} />}
          label={t.new}
          onClick={() => startNewSession(activeProject)}
          active={!activeSessionId}
        />
        <SidebarAction icon={<Search size={18} />} label={t.search} onClick={() => setSearchOpen(true)} />
        <SidebarAction icon={<Clock3 size={18} />} label={t.routines} onClick={() => setRoutinesOpen(true)} />
        <SidebarAction
          icon={<Briefcase size={18} />}
          label={t.customize}
          onClick={() => {
            setSettingsSection('appearance')
            setSettingsOpen(true)
          }}
        />
        <SlotHost id="sidebar.actions" className="flex flex-col gap-[calc(var(--space)*0.5)]" />
      </div>

      <div className="mt-[var(--gap-2)] flex min-h-0 flex-1 flex-col overflow-y-auto px-[var(--gap-2)] pb-[var(--gap-2)]">
        {pinned.length > 0 ? (
          <section className="flex flex-col">
            <GroupHeader
              label={t.pinned}
              collapsed={collapsedGroups.includes('pinned')}
              onToggle={() => toggleGroup('pinned')}
            />
            {!collapsedGroups.includes('pinned')
              ? pinned.map(({ session, project }) => (
                  <SessionRow
                    key={`pinned-${session.id}`}
                    session={session}
                    project={project}
                    pinned
                    active={activeSessionId === session.id}
                    running={snapshots[session.id]?.status === 'running'}
                    attention={Boolean(
                      unread[session.id] ||
                        snapshots[session.id]?.conversation.pending_approval ||
                        snapshots[session.id]?.conversation.pending_question,
                    )}
                  />
                ))
              : null}
          </section>
        ) : null}

        <div className="mt-[var(--gap-2)] flex items-center justify-between px-[var(--pad-row-x)]">
          <span className="text-xs-ui font-medium uppercase tracking-[0.05em] text-tertiary">
            {tr("Sections")}
          </span>
          <IconButton
            label={tr("New section")}
            tooltip={tr("New section")}
            onClick={() => {
              void promptDialog({ title: tr("New section"), placeholder: tr("Section name"), confirmLabel: t.add }).then(
                (name) => {
                  if (name?.trim()) createSection(name)
                },
              )
            }}
          >
            <Plus size={13} />
          </IconButton>
        </div>
        {sections.map((section) => {
          const collapsed = collapsedGroups.includes(section.id)
          const entries = section.sessionIds
            .map((id) => allSessions.find((entry) => entry.session.id === id))
            .filter(
              (entry): entry is { session: SessionSummary; project: string } =>
                entry !== undefined &&
                !entry.session.archived &&
                !isPinned(entry.session),
            )
          return (
            <section
              key={section.id}
              className="mt-[var(--gap-1)] flex flex-col"
              onContextMenu={(event) => {
                event.preventDefault()
                setSectionMenu({
                  id: section.id,
                  name: section.name,
                  x: event.clientX,
                  y: event.clientY,
                })
              }}
              onDragOver={(event) => {
                if (event.dataTransfer.types.includes('text/aox-session')) {
                  event.preventDefault()
                  event.dataTransfer.dropEffect = 'move'
                }
              }}
              onDrop={(event) => {
                event.preventDefault()
                const id = event.dataTransfer.getData('text/aox-session')
                if (id) addToSection(section.id, id)
              }}
            >
              <div className="group flex h-[var(--tree-row-h)] w-full items-center rounded-[var(--r-sm)] hover:bg-hover">
                <button
                  type="button"
                  onClick={() => toggleGroup(section.id)}
                  className="flex min-w-0 flex-1 items-center gap-[var(--gap-1)] px-[var(--pad-row-x)] text-sm-ui font-medium text-secondary hover:text-primary"
                >
                  <ChevronDown
                    size={14}
                    className={cn(
                      'shrink-0 text-tertiary transition-transform',
                      collapsed && '-rotate-90',
                    )}
                  />
                  <span className="truncate">{section.name}</span>
                  <span className="ml-auto text-xs-ui text-tertiary">{entries.length}</span>
                </button>
                <span className="flex items-center opacity-0 group-hover:opacity-100 focus-within:opacity-100">
                  <IconButton
                    label={tr("Rename section")}
                    tooltip={tr("Rename section")}
                    onClick={() => {
                      void promptDialog({
                        title: tr("Rename section"),
                        initialValue: section.name,
                        confirmLabel: t.save,
                      }).then((name) => {
                        if (name?.trim()) renameSection(section.id, name)
                      })
                    }}
                  >
                    <Pencil size={12} />
                  </IconButton>
                  <IconButton
                    label={tr("Delete section")}
                    tooltip={tr("Delete section")}
                    onClick={() => {
                      void confirmDialog({
                        title: tr("Delete section"),
                        description: tr("Delete section \"{name}\"? Sessions stay in their projects.", { name: section.name }),
                        confirmLabel: t.delete,
                        danger: true,
                      }).then((confirmed) => {
                        if (confirmed) deleteSection(section.id)
                      })
                    }}
                  >
                    <X size={12} />
                  </IconButton>
                </span>
              </div>
              {!collapsed ? (
                entries.length === 0 ? (
                  <div className="px-[var(--pad-row-x)] py-[calc(var(--space)*0.5)] text-xs-ui text-tertiary">
                    {tr("Drag sessions here.")}
                  </div>
                ) : (
                  entries.map(({ session, project }) => (
                    <SessionRow
                      key={`section-${section.id}-${session.id}`}
                      session={session}
                      project={project}
                      sectionId={section.id}
                      active={activeSessionId === session.id}
                      running={snapshots[session.id]?.status === 'running'}
                      attention={Boolean(
                        unread[session.id] ||
                          snapshots[session.id]?.conversation.pending_approval ||
                          snapshots[session.id]?.conversation.pending_question,
                      )}
                    />
                  ))
                )
              ) : null}
            </section>
          )
        })}

        {visibleProjects.map((project) => {
          const sessions = project.sessions.filter(
            (session) =>
              !session.archived && !isPinned(session) && !sectionedIds.has(session.id),
          )
          const collapsed = collapsedGroups.includes(project.path)
          const displayName = displayProjectName(project)
          const pinned = pinnedProjects.includes(project.path)
          const archived = archivedProjects.includes(project.path)
          return (
            <section
              key={project.path}
              className="mt-[var(--gap-1)] flex flex-col"
              onContextMenu={(event) => {
                event.preventDefault()
                setProjectMenu({
                  path: project.path,
                  name: displayName,
                  x: event.clientX,
                  y: event.clientY,
                })
              }}
            >
              <GroupHeader
                label={`${pinned ? '📌 ' : ''}${archived ? '🗄 ' : ''}${displayName}`}
                count={sessions.length}
                collapsed={collapsed}
                onToggle={() => toggleGroup(project.path)}
                onRemove={() => {
                  void confirmDialog({
                    title: t.removeProject,
                    description: tr("Remove \"{name}\" from the sidebar? Sessions stay on disk.", { name: displayName }),
                    confirmLabel: t.removeProject,
                    danger: true,
                  }).then((confirmed) => {
                    if (confirmed) void removeProject(project.path)
                  })
                }}
              />
              {!collapsed
                ? sessions.map((session) => (
                    <SessionRow
                      key={session.id}
                      session={session}
                      project={project.path}
                      active={activeSessionId === session.id}
                      running={snapshots[session.id]?.status === 'running'}
                      attention={Boolean(
                        unread[session.id] ||
                          snapshots[session.id]?.conversation.pending_approval ||
                          snapshots[session.id]?.conversation.pending_question,
                      )}
                    />
                  ))
                : null}
            </section>
          )
        })}

        {archived.length > 0 ? (
          <section className="mt-[var(--gap-1)] flex flex-col">
            <GroupHeader
              label={t.archived}
              count={archived.length}
              collapsed={!showArchived}
              onToggle={() => setShowArchived((value) => !value)}
            />
            {showArchived
              ? archived.map(({ session, project }) => (
                  <SessionRow
                    key={`archived-${session.id}`}
                    session={session}
                    project={project}
                    active={activeSessionId === session.id}
                    running={snapshots[session.id]?.status === 'running'}
                    attention={Boolean(unread[session.id])}
                  />
                ))
              : null}
          </section>
        ) : null}

        {archivedProjects.length > 0 ? (
          <button
            type="button"
            onClick={() => setShowArchivedProjects((value) => !value)}
            className="mt-[var(--gap-1)] flex h-[var(--tree-row-h)] items-center gap-[var(--gap-1)] rounded-[var(--r-sm)] px-[var(--pad-row-x)] text-xs-ui text-tertiary hover:text-primary"
          >
            <ChevronDown
              size={13}
              className={cn('transition-transform', !showArchivedProjects && '-rotate-90')}
            />
            {showArchivedProjects ? tr("Hide archived projects") : tr("Show archived projects")} (
            {archivedProjects.length})
          </button>
        ) : null}

        <button
          type="button"
          onClick={() => void openFolder()}
          className="mt-[var(--gap-1)] flex h-[var(--tree-row-h)] items-center gap-[var(--gap-1)] rounded-[var(--r-sm)] px-[var(--pad-row-x)] text-xs-ui text-tertiary hover:text-primary"
        >
          <Plus size={13} />
          {t.addProject}
        </button>

        <SlotHost id="sidebar.sections" className="mt-[var(--gap-2)] flex flex-col gap-[var(--gap-1)]" />
      </div>

      <ContextMenu point={sectionMenu} onClose={() => setSectionMenu(null)}>
        {sectionMenu ? (
          <>
            <ContextMenuItem
              icon={<Pencil size={13} />}
              onSelect={() => {
                const current = sectionMenu
                setSectionMenu(null)
                void promptDialog({
                  title: tr("Rename section"),
                  initialValue: current.name,
                  confirmLabel: t.save,
                }).then((name) => {
                  if (name?.trim()) renameSection(current.id, name)
                })
              }}
            >
              {tr("Rename section")}
            </ContextMenuItem>
            <ContextMenuItem
              icon={<Plus size={13} />}
              onSelect={() => {
                setSectionMenu(null)
                void promptDialog({
                  title: tr("New section"),
                  placeholder: tr("Section name"),
                  confirmLabel: t.add,
                }).then((name) => {
                  if (name?.trim()) createSection(name)
                })
              }}
            >
              {tr("New section")}
            </ContextMenuItem>
            <ContextMenuSeparator />
            <ContextMenuItem
              icon={<X size={13} />}
              danger
              onSelect={() => {
                const current = sectionMenu
                setSectionMenu(null)
                void confirmDialog({
                  title: tr("Delete section"),
                  description: tr("Delete section \"{name}\"? Sessions stay in their projects.", { name: current.name }),
                  confirmLabel: t.delete,
                  danger: true,
                }).then((confirmed) => {
                  if (confirmed) deleteSection(current.id)
                })
              }}
            >
              {tr("Delete section")}
            </ContextMenuItem>
          </>
        ) : null}
      </ContextMenu>

      <ContextMenu point={projectMenu} onClose={() => setProjectMenu(null)}>
        {projectMenu ? (
          <>
            <ContextMenuItem
              icon={<Pencil size={13} />}
              onSelect={() => {
                const current = projectMenu
                setProjectMenu(null)
                void promptDialog({
                  title: tr("Rename project"),
                  initialValue: current.name,
                  confirmLabel: t.save,
                }).then((name) => {
                  if (name !== null) renameProject(current.path, name)
                })
              }}
            >
              {tr("Rename project")}
            </ContextMenuItem>
            <ContextMenuItem
              icon={<Pin size={13} />}
              onSelect={() => {
                toggleProjectPinned(projectMenu.path)
                setProjectMenu(null)
              }}
            >
              {pinnedProjects.includes(projectMenu.path) ? tr("Unpin project") : tr("Pin project")}
            </ContextMenuItem>
            <ContextMenuItem
              icon={<Archive size={13} />}
              onSelect={() => {
                toggleProjectArchived(projectMenu.path)
                setProjectMenu(null)
              }}
            >
              {archivedProjects.includes(projectMenu.path)
                ? tr("Unarchive project")
                : tr("Archive project")}
            </ContextMenuItem>
            <ContextMenuSeparator />
            <ContextMenuItem
              icon={<X size={13} />}
              danger
              onSelect={() => {
                const current = projectMenu
                setProjectMenu(null)
                void confirmDialog({
                  title: t.removeProject,
                  description: tr("Remove \"{name}\" from the sidebar? Sessions stay on disk.", { name: current.name }),
                  confirmLabel: t.removeProject,
                  danger: true,
                }).then((confirmed) => {
                  if (confirmed) void removeProject(current.path)
                })
              }}
            >
              {t.removeProject}
            </ContextMenuItem>
          </>
        ) : null}
      </ContextMenu>

      <div className="flex h-[var(--sidebar-footer-h)] min-h-[var(--sidebar-footer-h)] items-center gap-[var(--gap-2)] border-t border-subtle px-[var(--gap-3)]">
        <BrandAvatar size={24} />
        <span className="min-w-0 flex-1 truncate text-xs-ui text-secondary">
          {t.brandFooter}{' '}
          <ChevronDown size={12} className="inline align-[-1px] text-tertiary" />
        </span>
        <SlotHost id="sidebar.footer" className="flex items-center" />
        <IconButton label={t.settings} tooltip={t.settings} onClick={() => setSettingsOpen(true)}>
          <SettingsIcon size={16} />
        </IconButton>
      </div>
    </aside>
  )
}
