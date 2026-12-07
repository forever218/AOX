import { useEffect, useState } from 'react'
import { Command } from 'cmdk'
import {
  MessageSquarePlus,
  Minimize2,
  PanelBottom,
  PanelRight,
  Settings2,
  TerminalSquare,
  X,
} from 'lucide-react'
import { backend } from '../../backend'
import type { SessionSearchHit } from '../../backend/types'
import { Modal } from '../../components/ui/Overlay'
import { IconButton } from '../../components/ui/Button'
import { cn } from '../../lib/cn'
import { t, tr } from '../../i18n'
import { sessionTitle, useSessionStore } from '../../stores/sessionStore'
import { usePrefsStore } from '../../stores/prefsStore'
import { useDockStore } from '../dock/dockStore'
import { useUiStore } from '../../stores/uiStore'
import { promptDialog } from '../../stores/dialogStore'

function Item({
  children,
  onSelect,
  icon,
  value,
}: {
  children: React.ReactNode
  onSelect: () => void
  icon?: React.ReactNode
  value?: string
}) {
  return (
    <Command.Item
      value={value}
      onSelect={onSelect}
      className="flex h-[var(--toolbar-h)] cursor-default items-center gap-[var(--gap-2)] rounded-[var(--r-sm)] px-[var(--gap-2)] text-sm-ui text-secondary data-[selected=true]:bg-hover data-[selected=true]:text-primary"
    >
      {icon}
      <span className="truncate">{children}</span>
    </Command.Item>
  )
}

function Group({ title, children }: { title: string; children: React.ReactNode }) {
  return (
    <Command.Group
      heading={title}
      className="[&_[cmdk-group-heading]]:px-[var(--gap-2)] [&_[cmdk-group-heading]]:py-[var(--gap-1)] [&_[cmdk-group-heading]]:text-xs-ui [&_[cmdk-group-heading]]:text-tertiary"
    >
      {children}
    </Command.Group>
  )
}

export function CommandPalette() {
  const paletteOpen = useUiStore((state) => state.paletteOpen)
  const setPaletteOpen = useUiStore((state) => state.setPaletteOpen)
  const searchOpen = useUiStore((state) => state.searchOpen)
  const setSearchOpen = useUiStore((state) => state.setSearchOpen)
  const projects = useSessionStore((state) => state.projects)
  const activeProject = useSessionStore((state) => state.activeProject)
  const activeSessionId = useSessionStore((state) => state.activeSessionId)
  const startNewSession = useSessionStore((state) => state.startNewSession)
  const openSession = useSessionStore((state) => state.openSession)
  const compactSession = useSessionStore((state) => state.compactSession)
  const goalCommand = useSessionStore((state) => state.goalCommand)
  const snapshots = useSessionStore((state) => state.snapshots)
  const [hits, setHits] = useState<SessionSearchHit[]>([])
  const setSettingsOpen = useUiStore((state) => state.setSettingsOpen)
  const setSettingsSection = usePrefsStore((state) => state.setSettingsSection)
  const archivedProjects = usePrefsStore((state) => state.archivedProjects)
  const togglePane = useDockStore((state) => state.toggle)
  const [query, setQuery] = useState('')
  const open = paletteOpen || searchOpen
  const searchOnly = searchOpen && !paletteOpen

  useEffect(() => {
    if (!open) setQuery('')
  }, [open])

  useEffect(() => {
    const needle = query.trim()
    if (!open || !searchOnly || needle.length < 2) {
      setHits([])
      return
    }
    let cancelled = false
    backend
      .searchSessions(activeProject, needle, 20)
      .then((results) => {
        if (!cancelled) setHits(results)
      })
      .catch(() => {
        if (!cancelled) setHits([])
      })
    return () => {
      cancelled = true
    }
  }, [open, searchOnly, query, activeProject])

  const close = () => {
    setPaletteOpen(false)
    setSearchOpen(false)
  }

  const sessions = projects
    .filter((project) => !archivedProjects.includes(project.path))
    .flatMap((project) =>
      project.sessions.map((session) => ({ session, project: project.path })),
    )

  const togglePaneAndClose = (pane: string) => {
    togglePane(pane)
    close()
  }

  return (
    <Modal
      open={open}
      onOpenChange={(value) => !value && close()}
      className="w-[min(600px,calc(100vw-64px))] p-0"
      labelledBy="palette-title"
    >
      <span id="palette-title" className="sr-only">
        {searchOnly ? t.searchSessions : t.commandPalette}
      </span>
      <Command
        label={searchOnly ? t.searchSessions : t.commandPalette}
        loop
        className="flex max-h-[min(640px,70vh)] flex-col"
      >
        <div className="flex h-[calc(var(--space)*14)] items-center gap-[var(--gap-2)] border-b border-subtle px-[var(--gap-3)]">
          <Command.Input
            autoFocus
            value={query}
            onValueChange={setQuery}
            placeholder={searchOnly ? t.searchSessions : `${t.commandPalette}…`}
            className="min-w-0 flex-1 bg-transparent text-lg-ui text-primary placeholder:text-tertiary"
          />
          <span className="hidden text-xs-ui text-tertiary sm:inline">Esc</span>
          <IconButton label={t.close} onClick={close}>
            <X size={15} />
          </IconButton>
        </div>
        <Command.List className="min-h-0 flex-1 overflow-y-auto p-[var(--gap-1)]">
          <Command.Empty className="px-[var(--gap-2)] py-[var(--gap-3)] text-sm-ui text-tertiary">
            {t.noMatches}
          </Command.Empty>
          {!searchOnly ? (
            <Group title={tr("Actions")}>
              <Item
                icon={<MessageSquarePlus size={15} />}
                onSelect={() => {
                  startNewSession()
                  close()
                }}
              >
                {t.newSession}
              </Item>
              <Item
                icon={<Settings2 size={15} />}
                onSelect={() => {
                  setSettingsSection('appearance')
                  setSettingsOpen(true)
                  close()
                }}
              >
                {t.settings}
              </Item>
              <Item
                icon={<Minimize2 size={15} />}
                onSelect={() => {
                  if (activeSessionId) void compactSession()
                  else useSessionStore.getState().notify('warning', tr("Open a session to compact it."))
                  close()
                }}
              >
                {tr("Compact now")}
              </Item>
              <Item
                icon={<MessageSquarePlus size={15} />}
                onSelect={() => {
                  close()
                  void promptDialog({
                    title: tr("Set goal"),
                    description: tr("The objective the agent should keep working toward."),
                    placeholder: tr("Goal objective"),
                    confirmLabel: tr("Create goal"),
                  }).then((objective) => {
                    if (!objective?.trim()) return
                    if (!activeSessionId) {
                      useSessionStore
                        .getState()
                        .notify('warning', tr("Open a session before setting a goal."))
                      return
                    }
                    void goalCommand('create', objective.trim())
                  })
                }}
              >
                {tr("Set goal…")}
              </Item>
              <Item icon={<TerminalSquare size={15} />} onSelect={() => togglePaneAndClose('terminal')}>
                {tr("Toggle terminal")}
              </Item>
              <Item icon={<PanelCancel />} onSelect={() => togglePaneAndClose('diff')}>
                {tr("Toggle diff")}
              </Item>
              <Item icon={<PanelRight size={15} />} onSelect={() => togglePaneAndClose('files')}>
                {tr("Toggle files")}
              </Item>
              <Item icon={<PanelBottom size={15} />} onSelect={() => togglePaneAndClose('browser')}>
                {tr("Toggle browser")}
              </Item>
            </Group>
          ) : null}
          {searchOnly && hits.length > 0 ? (
            <Group title={tr("Message matches")}>
              {hits.map(({ summary, snippet }) => (
                <Item
                  key={`hit-${summary.id}`}
                  value={`${summary.title ?? ''} ${snippet ?? ''} ${summary.id}`}
                  onSelect={() => {
                    void openSession(activeProject, summary.id)
                    close()
                  }}
                >
                  <span className="flex min-w-0 flex-col">
                    <span className="truncate">
                      {summary.title ?? summary.id}
                    </span>
                    {snippet ? (
                      <span className="truncate text-xs-ui text-tertiary">{snippet}</span>
                    ) : null}
                  </span>
                </Item>
              ))}
            </Group>
          ) : null}
          <Group title={searchOnly ? t.sessions : tr("Sessions")}>
            {sessions.map(({ session, project }) => {
              const title = sessionTitle(snapshots[session.id], session)
              return (
                <Item
                  key={session.id}
                  value={`${title} ${project} ${session.id}`}
                  onSelect={() => {
                    void openSession(project, session.id)
                    close()
                  }}
                >
                  <span className="flex min-w-0 flex-col">
                    <span className="truncate">{title}</span>
                    <span className="truncate text-xs-ui text-tertiary">{project}</span>
                  </span>
                </Item>
              )
            })}
          </Group>
        </Command.List>
      </Command>
    </Modal>
  )
}

function PanelCancel() {
  return (
    <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.5">
      <rect x="3" y="4" width="18" height="16" rx="2" />
      <path d="M9 4v16M15 4v16" />
    </svg>
  )
}
