import { useEffect, useState } from 'react'
import {
  Bot,
  ChevronDown,
  Code2,
  Command,
  FolderTree,
  GitCompare,
  Globe,
  Minus,
  PanelLeft,
  Search,
  Settings as SettingsIcon,
  Square,
  SquareStack,
  TerminalSquare,
  X,
} from 'lucide-react'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { isTauri } from '../../backend'
import { IconButton } from '../../components/ui/Button'
import { Menu, MenuItem, MenuLabel, MenuSeparator, MenuCheckboxItem } from '../../components/ui/Overlay'
import { SlotHost } from '../../core/modules'
import { t, tr } from '../../i18n'
import { sessionTitle, useSessionStore } from '../../stores/sessionStore'
import { usePrefsStore } from '../../stores/prefsStore'
import { useDockStore } from '../dock/dockStore'
import { useUiStore } from '../../stores/uiStore'

function WindowControls() {
  const [maximized, setMaximized] = useState(false)

  useEffect(() => {
    if (!isTauri) return
    const win = getCurrentWindow()
    let disposed = false
    void win.isMaximized().then((value) => !disposed && setMaximized(value)).catch(() => setMaximized(false))
    const unlisten = win.onResized(() => {
      void win.isMaximized().then((value) => !disposed && setMaximized(value)).catch(() => setMaximized(false))
    })
    return () => {
      disposed = true
      void unlisten.then((fn) => fn())
    }
  }, [])

  const perform = async (action: 'minimize' | 'maximize' | 'close') => {
    if (!isTauri) return
    const win = getCurrentWindow()
    if (action === 'minimize') await win.minimize()
    if (action === 'maximize') await win.toggleMaximize()
    if (action === 'close') await win.close()
  }

  return (
    <div className="ml-[var(--gap-1)] flex h-full items-stretch" data-audit-skip>
      <button
        type="button"
        aria-label={t.minimize}
        onClick={() => void perform('minimize')}
        className="grid w-[var(--window-btn-w)] place-items-center text-secondary transition-colors hover:bg-hover hover:text-primary"
      >
        <Minus size={15} />
      </button>
      <button
        type="button"
        aria-label={maximized ? t.restore : t.maximize}
        onClick={() => void perform('maximize')}
        className="grid w-[var(--window-btn-w)] place-items-center text-secondary transition-colors hover:bg-hover hover:text-primary"
      >
        {maximized ? <SquareStack size={13} /> : <Square size={13} />}
      </button>
      <button
        type="button"
        aria-label={t.windowClose}
        onClick={() => void perform('close')}
        className="grid w-[var(--window-btn-w)] place-items-center text-secondary transition-colors hover:bg-[var(--window-close)] hover:text-white"
      >
        <X size={15} />
      </button>
    </div>
  )
}

const PANE_TOGGLES = [
  { id: 'subagents', label: t.subagents, icon: Bot, shortcut: '' },
  { id: 'terminal', label: t.terminal, icon: TerminalSquare, shortcut: 'Ctrl+`' },
  { id: 'diff', label: t.diff, icon: GitCompare, shortcut: 'Ctrl+Shift+D' },
  { id: 'browser', label: t.browser, icon: Globe, shortcut: '' },
  { id: 'files', label: t.files, icon: FolderTree, shortcut: 'Ctrl+Shift+E' },
] as const

export function Titlebar() {
  const activeSessionId = useSessionStore((state) => state.activeSessionId)
  const activeProject = useSessionStore((state) => state.activeProject)
  const snapshot = useSessionStore((state) =>
    state.activeSessionId ? state.snapshots[state.activeSessionId] : undefined,
  )
  const projects = useSessionStore((state) => state.projects)
  const startNewSession = useSessionStore((state) => state.startNewSession)
  const forkActive = useSessionStore((state) => state.forkActive)
  const openPanes = useDockStore((state) => state.panes)
  const togglePane = useDockStore((state) => state.toggle)
  const closeAllPanes = useDockStore((state) => state.closeAll)
  const toggleSidebar = usePrefsStore((state) => state.toggleSidebar)
  const sidebarCollapsed = usePrefsStore((state) => state.sidebarCollapsed)
  const defaultTranscriptView = usePrefsStore((state) => state.transcriptView)
  const sessionTranscriptViews = usePrefsStore((state) => state.sessionTranscriptViews)
  const setSessionTranscriptView = usePrefsStore((state) => state.setSessionTranscriptView)
  const transcriptView =
    (activeSessionId ? sessionTranscriptViews[activeSessionId] : undefined) ??
    defaultTranscriptView
  const pinSession = useSessionStore((state) => state.pinSession)
  const setSettingsOpen = useUiStore((state) => state.setSettingsOpen)
  const setPaletteOpen = useUiStore((state) => state.setPaletteOpen)
  const setSearchOpen = useUiStore((state) => state.setSearchOpen)

  const summary = projects
    .flatMap((project) => project.sessions)
    .find((session) => session.id === activeSessionId)
  const title = activeSessionId ? sessionTitle(snapshot, summary) : t.newSession
  const pinned = Boolean(summary?.pinned)

  const workspaceOpen = openPanes.length > 0

  return (
    <header
      data-ui="titlebar"
      data-tauri-drag-region="deep"
      className="flex h-[var(--titlebar-h)] min-h-[var(--titlebar-h)] w-full items-center border-b border-subtle bg-canvas no-select"
    >
      <div
        className="flex items-center gap-[calc(var(--space)*0.5)] px-[var(--gap-2)]"
        style={{ width: sidebarCollapsed ? 'auto' : 'var(--sidebar-w)' }}
      >
        <IconButton label={t.toggleSidebar} tooltip={t.toggleSidebar} onClick={toggleSidebar} active={!sidebarCollapsed}>
          <PanelLeft size={17} />
        </IconButton>
        <IconButton label={t.back} disabled>
          <ChevronDown size={17} className="rotate-90" />
        </IconButton>
        <IconButton label={t.forward} disabled>
          <ChevronDown size={17} className="-rotate-90" />
        </IconButton>
        <div className="ml-[var(--gap-1)] hidden items-center rounded-[var(--r-md)] bg-[var(--bg-canvas)] p-[calc(var(--space)*0.5)] min-[1100px]:flex">
          <span
            aria-label={tr("Code")}
            className="grid h-[calc(var(--icon-btn)-4px)] w-[calc(var(--icon-btn)-4px)] place-items-center rounded-[var(--r-sm)] bg-raised text-primary"
          >
            <Code2 size={15} />
          </span>
        </div>
        <SlotHost id="titlebar.left" className="flex items-center gap-[calc(var(--space)*0.5)]" />
      </div>

      <div className="flex min-w-0 flex-1 items-center pl-[var(--gap-4)]">
        {activeSessionId ? (
          <Menu
            trigger={
              <button
                type="button"
                className="flex min-w-0 max-w-[calc(var(--space)*130)] items-center gap-[var(--gap-1)] rounded-[var(--r-sm)] px-[var(--gap-1)] py-[calc(var(--space)*0.5)] text-sm-ui font-medium text-primary hover:bg-hover"
                title={title}
              >
                <span className="truncate">{title}</span>
                <ChevronDown size={14} className="shrink-0 text-tertiary" />
              </button>
            }
          >
            <MenuLabel>{t.sessionMenu}</MenuLabel>
            <MenuItem
              onSelect={() =>
                activeSessionId &&
                void pinSession(activeProject, activeSessionId, !pinned)
              }
            >
              {pinned ? t.unpin : t.pin}
            </MenuItem>
            <MenuItem
              disabled={snapshot?.status === 'running'}
              onSelect={() => void forkActive()}
            >
              {t.fork}
            </MenuItem>
            <MenuSeparator />
            <MenuLabel>{t.transcript}</MenuLabel>
            <MenuCheckboxItem
              checked={transcriptView === 'normal'}
              onCheckedChange={() =>
                activeSessionId && setSessionTranscriptView(activeSessionId, 'normal')
              }
            >
              {t.normal}
            </MenuCheckboxItem>
            <MenuCheckboxItem
              checked={transcriptView === 'thinking'}
              onCheckedChange={() =>
                activeSessionId && setSessionTranscriptView(activeSessionId, 'thinking')
              }
            >
              {t.thinking}
            </MenuCheckboxItem>
            <MenuCheckboxItem
              checked={transcriptView === 'verbose'}
              onCheckedChange={() =>
                activeSessionId && setSessionTranscriptView(activeSessionId, 'verbose')
              }
            >
              {t.verbose}
            </MenuCheckboxItem>
            <MenuSeparator />
            <MenuItem onSelect={() => startNewSession(activeProject)}>{t.newSession}</MenuItem>
          </Menu>
        ) : (
          <span className="text-sm-ui font-medium text-primary">{t.newSession}</span>
        )}
        {activeSessionId ? (
          <span className="ml-[var(--gap-2)] truncate text-xs-ui text-tertiary">
            {activeProject}
          </span>
        ) : null}
      </div>

      <div className="flex items-center gap-[calc(var(--space)*0.5)] px-[var(--gap-1)]">
        {PANE_TOGGLES.map((pane) => (
          <IconButton
            key={pane.id}
            label={pane.label}
            tooltip={pane.shortcut ? `${pane.label} (${pane.shortcut})` : pane.label}
            active={openPanes.includes(pane.id)}
            onClick={() => togglePane(pane.id)}
          >
            <pane.icon size={16} />
          </IconButton>
        ))}
        <SlotHost id="titlebar.right" className="flex items-center gap-[calc(var(--space)*0.5)]" />
        <Menu
          trigger={
            <IconButton label={t.more} tooltip={t.more}>
              <span className="pb-[calc(var(--space)*1.5)] text-[var(--text-xl)] leading-none tracking-[calc(var(--space)*0.25)]">…</span>
            </IconButton>
          }
          align="end"
        >
          <MenuItem icon={<SettingsIcon size={14} />} shortcut="Ctrl+," onSelect={() => setSettingsOpen(true)}>
            {t.settings}
          </MenuItem>
          <MenuItem icon={<Command size={14} />} shortcut="Ctrl+K" onSelect={() => setPaletteOpen(true)}>
            {t.commandPalette}
          </MenuItem>
          <MenuItem icon={<Search size={14} />} onSelect={() => setSearchOpen(true)}>
            {t.searchSessions}
          </MenuItem>
          <MenuSeparator />
          <MenuItem
            icon={<PanelLeft size={14} />}
            onSelect={closeAllPanes}
            disabled={!workspaceOpen}
          >
            {tr("Close all panes")}
          </MenuItem>
        </Menu>
      </div>
      <WindowControls />
    </header>
  )
}

