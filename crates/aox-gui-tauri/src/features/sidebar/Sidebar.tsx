import { useRef, useState } from 'react'
import {
  Briefcase,
  Check,
  ChevronDown,
  Clock3,
  Code2,
  MoreHorizontal,
  Plus,
  Search,
  Settings as SettingsIcon,
} from 'lucide-react'
import { IconButton } from '../../components/ui/Button'
import { BrandAvatar } from '../../components/ui/BrandMark'
import { Menu, MenuItem, MenuSeparator } from '../../components/ui/Overlay'
import { SlotHost } from '../../core/modules'
import { t } from '../../i18n/en'
import { cn } from '../../lib/cn'
import { relativeTime } from '../../lib/time'
import { usePrefsStore } from '../../stores/prefsStore'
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
}: {
  label: string
  collapsed: boolean
  onToggle: () => void
  count?: number
}) {
  return (
    <button
      type="button"
      onClick={onToggle}
      className="group flex h-[var(--tree-row-h)] w-full items-center gap-[var(--gap-1)] rounded-[var(--r-sm)] px-[var(--pad-row-x)] text-sm-ui font-medium text-secondary hover:text-primary"
    >
      <ChevronDown
        size={14}
        className={cn('shrink-0 text-tertiary transition-transform', collapsed && '-rotate-90')}
      />
      <span className="truncate">{label}</span>
      {count !== undefined ? <span className="ml-auto text-xs-ui text-tertiary">{count}</span> : null}
    </button>
  )
}

function SessionRow({
  session,
  project,
  pinned,
  active,
  running,
  attention,
}: {
  session: SessionSummary
  project: string
  pinned?: boolean
  active: boolean
  running: boolean
  attention: boolean
}) {
  const openSession = useSessionStore((state) => state.openSession)
  const forkSession = useSessionStore((state) => state.forkSession)
  const snapshot = useSessionStore((state) => state.snapshots[session.id])
  const togglePin = usePrefsStore((state) => state.togglePin)
  const startNewSession = useSessionStore((state) => state.startNewSession)
  const [hovered, setHovered] = useState(false)
  const menuRef = useRef<HTMLSpanElement>(null)
  const title = sessionTitle(snapshot, session)

  return (
    <div
      data-ui="sidebar-row"
      role="button"
      tabIndex={0}
      onClick={() => void openSession(project, session.id)}
      onKeyDown={(event) => {
        if (event.key === 'Enter' || event.key === ' ') {
          event.preventDefault()
          void openSession(project, session.id)
        }
      }}
      onContextMenu={(event) => {
        event.preventDefault()
        menuRef.current?.click()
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
            trigger={
              <span
                ref={menuRef}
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
            <MenuItem onSelect={() => togglePin(session.id)}>
              {pinned ? t.unpin : t.pin}
            </MenuItem>
            <MenuItem onSelect={() => void forkSession(project, session.id)}>{t.fork}</MenuItem>
            <MenuItem disabled title="Not supported by this agent yet">
              {t.rename}
            </MenuItem>
            <MenuItem disabled title="Not supported by this agent yet">
              {t.archive}
            </MenuItem>
            <MenuItem disabled title="Not supported by this agent yet">
              {t.delete}
            </MenuItem>
            <MenuSeparator />
            <MenuItem onSelect={() => void openSession(project, session.id)}>{t.select}</MenuItem>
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
  const activeProject = useSessionStore((state) => state.activeProject)
  const pinnedSessions = usePrefsStore((state) => state.pinnedSessions)
  const unread = useSessionStore((state) => state.unread)
  const collapsedGroups = usePrefsStore((state) => state.collapsedGroups)
  const toggleGroup = usePrefsStore((state) => state.toggleGroup)
  const setSettingsOpen = useUiStore((state) => state.setSettingsOpen)
  const setSettingsSection = usePrefsStore((state) => state.setSettingsSection)
  const setSearchOpen = useUiStore((state) => state.setSearchOpen)
  const setRoutinesOpen = useUiStore((state) => state.setRoutinesOpen)

  const allSessions = projects.flatMap((project) =>
    project.sessions.map((session) => ({ session, project: project.path })),
  )
  const pinned = pinnedSessions
    .map((id) => allSessions.find((entry) => entry.session.id === id))
    .filter((entry): entry is { session: SessionSummary; project: string } => Boolean(entry))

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

        {projects.map((project) => {
          const sessions = project.sessions.filter(
            (session) => !pinnedSessions.includes(session.id),
          )
          const collapsed = collapsedGroups.includes(project.path)
          return (
            <section key={project.path} className="mt-[var(--gap-1)] flex flex-col">
              <GroupHeader
                label={project.name}
                count={project.sessions.length}
                collapsed={collapsed}
                onToggle={() => toggleGroup(project.path)}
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
