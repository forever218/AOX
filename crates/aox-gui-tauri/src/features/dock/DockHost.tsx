import { useEffect, useMemo, useRef } from 'react'
import {
  DockviewReact,
  type DockviewApi,
  type DockviewReadyEvent,
  type DockviewTheme,
  type IDockviewHeaderActionsProps,
  type IDockviewPanelHeaderProps,
  type IDockviewPanelProps,
} from 'dockview-react'
import 'dockview-react/dist/styles/dockview.css'
import './dock.css'
import {
  ArrowDown,
  ArrowLeft,
  ArrowRight,
  ArrowUp,
  Maximize2,
  Minimize2,
  MoreHorizontal,
  PanelTop,
  RotateCcw,
  X,
} from 'lucide-react'
import { registry } from '../../core/modules'
import { IconButton } from '../../components/ui/Button'
import { Menu, MenuItem, MenuSeparator } from '../../components/ui/Overlay'
import { resolvedMode, useThemeStore } from '../../core/theme'
import { t } from '../../i18n/en'
import { useSessionStore } from '../../stores/sessionStore'
import { Composer } from '../composer/Composer'
import { NewSession } from '../newSession/NewSession'
import { Transcript } from '../transcript/Transcript'
import { DOCK_STORAGE_KEY as STORAGE_KEY, useDockStore } from './dockStore'

const PANE_ORDER = ['terminal', 'diff', 'browser', 'files']
// Build the reference layout top row first, then split each column below.
const ADD_ORDER = ['terminal', 'browser', 'diff', 'files']

interface SavedDock {
  version: number
  layout: unknown
  lastGroup: Record<string, string>
}

const DOCK_THEME: DockviewTheme = {
  name: 'aox',
  className: 'dockview-theme-aox',
  colorScheme: 'dark',
  gap: 0,
  dndOverlayMounting: 'absolute',
  dndPanelOverlay: 'content',
}

function ChatPanel() {
  const active = useSessionStore((state) => state.activeSessionId)
  return (
    <div className="flex h-full min-h-0 flex-col bg-canvas" data-ui="main">
      {active ? <Transcript /> : <NewSession />}
      <Composer />
    </div>
  )
}

function PaneHost({ id }: { id: string }) {
  const project = useSessionStore((state) => state.activeProject)
  const pane = registry.pane(id)
  if (!pane) return null
  const Component = pane.Component
  return (
    <div className="h-full min-h-0 w-full bg-pane" data-ui="pane">
      <Component key={project} project={project} />
    </div>
  )
}

function PaneTab(props: IDockviewPanelHeaderProps) {
  const pane = registry.pane(props.api.id)
  const Icon = pane?.icon
  const dockBack = () => {
    const chatGroup = props.containerApi.getPanel('chat')?.group
    if (!chatGroup) return
    for (const panel of [...props.api.group.panels]) {
      panel.api.moveTo({ group: chatGroup, position: 'right' })
    }
  }
  return (
    <div
      className="flex h-full min-w-0 items-center gap-[var(--gap-1)]"
      onDoubleClick={() => {
        if (props.api.group.api.location.type === 'floating') dockBack()
      }}
      onAuxClick={(event) => {
        if (event.button === 1) {
          event.preventDefault()
          props.api.close()
        }
      }}
    >
      {Icon ? <Icon size={14} className="shrink-0 text-tertiary" /> : null}
      <span className="truncate">{props.api.title ?? pane?.title ?? props.api.id}</span>
    </div>
  )
}

function PaneHeaderActions(props: IDockviewHeaderActionsProps) {
  const panel = props.activePanel ?? props.panels[0]
  const chatGroup = props.containerApi.getPanel('chat')?.group
  const floating = props.group.api.location.type === 'floating'
  const maximized = props.group.api.isMaximized()
  const single = props.panels.length === 1

  const moveTo = (position: 'left' | 'right' | 'top' | 'bottom') => {
    if (!panel || !chatGroup || panel.group.id === chatGroup.id) return
    panel.api.moveTo({ group: chatGroup, position })
  }

  const float = () => {
    const box = props.group.api.boundingBox
    props.containerApi.addFloatingGroup(props.group, {
      width: Math.max(280, box?.width ?? 420),
      height: Math.max(180, box?.height ?? 320),
    })
  }

  const dockBack = () => {
    if (!chatGroup) return
    for (const groupPanel of [...props.group.panels]) {
      groupPanel.api.moveTo({ group: chatGroup, position: 'right' })
    }
  }

  return (
    <div className="flex items-center gap-[calc(var(--space)*0.5)] pr-[var(--gap-1)]">
      {floating ? (
        <IconButton label="Dock back" tooltip="Dock back" onClick={dockBack}>
          <PanelTop size={15} />
        </IconButton>
      ) : null}
      <Menu
        trigger={
          <IconButton label={t.more} tooltip={t.more}>
            <MoreHorizontal size={15} />
          </IconButton>
        }
        align="end"
      >
        <MenuItem
          icon={<ArrowLeft size={14} />}
          onSelect={() => moveTo('left')}
          disabled={!panel || floating}
        >
          Move left of chat
        </MenuItem>
        <MenuItem
          icon={<ArrowRight size={14} />}
          onSelect={() => moveTo('right')}
          disabled={!panel || floating}
        >
          Move right of chat
        </MenuItem>
        <MenuItem
          icon={<ArrowUp size={14} />}
          onSelect={() => moveTo('top')}
          disabled={!panel || floating}
        >
          Move above chat
        </MenuItem>
        <MenuItem
          icon={<ArrowDown size={14} />}
          onSelect={() => moveTo('bottom')}
          disabled={!panel || floating}
        >
          Move below chat
        </MenuItem>
        <MenuSeparator />
        <MenuItem onSelect={float} disabled={floating || !single}>
          Float pane
        </MenuItem>
        {floating ? <MenuItem onSelect={dockBack}>Dock back</MenuItem> : null}
        <MenuItem
          onSelect={() =>
            maximized ? props.group.api.exitMaximized() : props.group.api.maximize()
          }
        >
          {maximized ? 'Restore pane' : 'Maximize pane'}
        </MenuItem>
        <MenuSeparator />
        <MenuItem
          icon={<RotateCcw size={14} />}
          onSelect={() => useDockStore.getState().requestReset()}
        >
          Reset layout
        </MenuItem>
        <MenuItem onSelect={() => props.group.api.close()} danger>
          Close pane
        </MenuItem>
      </Menu>
      <IconButton
        label={maximized ? t.collapse : t.expand}
        tooltip={maximized ? t.collapse : t.expand}
        onClick={() =>
          maximized ? props.group.api.exitMaximized() : props.group.api.maximize()
        }
      >
        {maximized ? <Minimize2 size={14} /> : <Maximize2 size={14} />}
      </IconButton>
      <IconButton
        label={t.close}
        tooltip={t.close}
        onClick={() => props.group.api.close()}
      >
        <X size={15} />
      </IconButton>
    </div>
  )
}

function addChat(api: DockviewApi) {
  if (api.getPanel('chat')) return
  const panel = api.addPanel({
    id: 'chat',
    component: 'chat',
    title: 'Chat',
    renderer: 'always',
    minimumWidth: 420,
  })
  panel.group.api.locked = true
  panel.group.header.hidden = true
  panel.api.setActive()
}

function addPane(
  api: DockviewApi,
  id: string,
  lastGroup: React.MutableRefObject<Record<string, string>>,
) {
  const existing = api.getPanel(id)
  if (existing) {
    existing.api.setActive()
    return
  }
  const meta = registry.pane(id)
  if (!meta) return

  const savedGroupId = lastGroup.current[id]
  const savedGroup = savedGroupId ? api.groups.find((group) => group.id === savedGroupId) : undefined
  const chatGroupId = api.getPanel('chat')?.group.id
  if (savedGroup && savedGroup.id !== chatGroupId) {
    api.addPanel({
      id,
      component: id,
      title: meta.title,
      renderer: 'always',
      minimumWidth: 200,
      minimumHeight: 120,
      position: { referenceGroup: savedGroup, direction: 'within' },
    })
    return
  }

  const has = (panelId: string) => Boolean(api.getPanel(panelId))
  const common = {
    id,
    component: id,
    title: meta.title,
    renderer: 'always' as const,
    minimumWidth: 200,
    minimumHeight: 120,
  }

  if (id === 'terminal') {
    api.addPanel({
      ...common,
      position: { referencePanel: 'chat', direction: 'right' },
      // The terminal opens the whole workspace column; the browser then
      // splits its top row. This yields the reference's 585/320 columns.
      initialWidth: 905,
    })
    return
  }
  if (id === 'diff') {
    api.addPanel({
      ...common,
      position: { referencePanel: has('terminal') ? 'terminal' : 'chat', direction: 'below' },
      initialHeight: 320,
    })
    return
  }
  if (id === 'browser') {
    api.addPanel({
      ...common,
      position: { referencePanel: has('terminal') ? 'terminal' : 'chat', direction: 'right' },
      // The right column hosts Browser and the split Files list/preview; 360
      // keeps both preview panes usable without maximizing.
      initialWidth: 360,
    })
    return
  }
  if (id === 'files') {
    api.addPanel({
      ...common,
      position: {
        referencePanel: has('browser') ? 'browser' : has('terminal') ? 'terminal' : 'chat',
        direction: 'below',
      },
      initialHeight: 320,
    })
    return
  }
  api.addPanel({
    ...common,
    position: { referencePanel: 'chat', direction: 'right' },
    initialWidth: 420,
  })
}

function removePane(api: DockviewApi, id: string) {
  const panel = api.getPanel(id)
  if (panel) api.removePanel(panel)
}

function syncViewState(
  api: DockviewApi,
  lastGroup: React.MutableRefObject<Record<string, string>>,
) {
  for (const panel of api.panels) {
    if (panel.id === 'chat') continue
    lastGroup.current[panel.id] = panel.group.id
  }
  const active = api.activePanel?.id ?? null
  const maximizedGroup = api.groups.find((group) => group.api.isMaximized())
  const maximized = maximizedGroup?.panels[0]?.id ?? null
  const panes = useDockStore.getState().panes
  useDockStore.getState().setSnapshot(panes, active, maximized)
}

/** Replaces the desired set with the panes the dock actually holds. */
function setPanesFromApi(api: DockviewApi) {
  const panes = api.panels.map((panel) => panel.id).filter((id) => id !== 'chat')
  const active = api.activePanel?.id ?? null
  const maximizedGroup = api.groups.find((group) => group.api.isMaximized())
  const maximized = maximizedGroup?.panels[0]?.id ?? null
  useDockStore.getState().setSnapshot(
    ADD_ORDER.filter((id) => panes.includes(id)).concat(
      panes.filter((id) => !ADD_ORDER.includes(id)),
    ),
    active,
    maximized,
  )
}

function saveLayout(api: DockviewApi, lastGroup: React.MutableRefObject<Record<string, string>>) {
  const saved: SavedDock = {
    version: 1,
    layout: api.toJSON(),
    lastGroup: { ...lastGroup.current },
  }
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(saved))
  } catch {
    // Storage can be unavailable; the layout still works for this run.
  }
}

function loadLayout(): SavedDock | null {
  try {
    const raw = localStorage.getItem(STORAGE_KEY)
    if (!raw) return null
    const parsed = JSON.parse(raw) as SavedDock
    if (parsed.version !== 1 || !parsed.layout) return null
    return parsed
  } catch {
    return null
  }
}

export function DockHost() {
  const apiRef = useRef<DockviewApi | null>(null)
  const hostRef = useRef<HTMLDivElement>(null)
  const ready = useRef(false)
  const resetting = useRef(false)
  const lastGroup = useRef<Record<string, string>>({})
  const saveTimer = useRef<ReturnType<typeof setTimeout> | null>(null)
  const panes = useDockStore((state) => state.panes)
  const resetToken = useDockStore((state) => state.resetToken)
  const mode = useThemeStore((state) => state.config.mode)
  const theme = useMemo(
    () => ({ ...DOCK_THEME, colorScheme: resolvedMode(mode) }),
    [mode],
  )

  const components = useMemo(() => {
    const map: Record<string, React.FunctionComponent<IDockviewPanelProps>> = {
      chat: ChatPanel,
    }
    for (const pane of registry.panes()) {
      map[pane.id] = () => <PaneHost id={pane.id} />
    }
    return map
  }, [])

  const onReady = (event: DockviewReadyEvent) => {
    const api = event.api
    apiRef.current = api
    if (
      import.meta.env.DEV ||
      new URLSearchParams(window.location.search).get('audit') === '1'
    ) {
      ;(window as unknown as Record<string, unknown>).__dock = api
    }
    const saved = loadLayout()
    let restored = false
    if (saved) {
      try {
        api.fromJSON(saved.layout as never)
        if (api.getPanel('chat')) {
          lastGroup.current = saved.lastGroup ?? {}
          restored = true
        }
      } catch {
        restored = false
      }
    }
    if (!restored) {
      api.clear()
      lastGroup.current = {}
      addChat(api)
      // Fixtures and startup code can update the desired panes while the dock
      // is mounting; read the live store instead of the first render.
      const desired = useDockStore.getState().panes
      for (const id of ADD_ORDER) {
        if (desired.includes(id)) addPane(api, id, lastGroup)
      }
    }
    if (!api.getPanel('chat')) {
      api.clear()
      addChat(api)
    }
    const chat = api.getPanel('chat')
    if (chat) {
      chat.group.api.locked = true
      chat.group.header.hidden = true
    }
    ready.current = true
    setPanesFromApi(api)

    api.onDidLayoutChange(() => {
      if (resetting.current) return
      syncViewState(api, lastGroup)
      if (saveTimer.current) clearTimeout(saveTimer.current)
      saveTimer.current = setTimeout(() => saveLayout(api, lastGroup), 250)
    })
    api.onDidAddPanel(() => {
      if (!resetting.current) syncViewState(api, lastGroup)
    })
    api.onDidRemovePanel((panel) => {
      if (resetting.current) return
      if (panel.id !== 'chat') useDockStore.getState().close(panel.id)
      syncViewState(api, lastGroup)
      if (panel.id === 'chat' && !api.getPanel('chat')) {
        addChat(api)
      }
    })
    api.onDidActivePanelChange(() => {
      if (!resetting.current) syncViewState(api, lastGroup)
    })
  }

  useEffect(() => {
    const api = apiRef.current
    if (!api || !ready.current || resetting.current) return
    for (const panel of [...api.panels]) {
      if (panel.id !== 'chat' && !panes.includes(panel.id)) removePane(api, panel.id)
    }
    const ordered = [
      ...ADD_ORDER.filter((id) => panes.includes(id)),
      ...panes.filter((id) => !ADD_ORDER.includes(id)),
    ]
    for (const id of ordered) {
      if (!api.getPanel(id)) addPane(api, id, lastGroup)
    }
  }, [panes])

  useEffect(() => {
    if (resetToken === 0) return
    const api = apiRef.current
    if (!api || !ready.current) return
    resetting.current = true
    lastGroup.current = {}
    api.clear()
    addChat(api)
    for (const id of useDockStore.getState().panes) addPane(api, id, lastGroup)
    resetting.current = false
    setPanesFromApi(api)
    syncViewState(api, lastGroup)
    saveLayout(api, lastGroup)
  }, [resetToken])

  useEffect(() => {
    return () => {
      const api = apiRef.current
      if (api) saveLayout(api, lastGroup)
      if (saveTimer.current) clearTimeout(saveTimer.current)
    }
  }, [])

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      const target = event.target as HTMLElement | null
      if (
        target &&
        (target.tagName === 'INPUT' ||
          target.tagName === 'TEXTAREA' ||
          target.isContentEditable)
      ) {
        return
      }
      if (!(event.ctrlKey || event.metaKey) || !event.shiftKey) return
      if (event.key.toLowerCase() === 'm') {
        event.preventDefault()
        const api = apiRef.current
        const group = api?.activeGroup
        if (!group || group.api.location.type !== 'grid') return
        if (group.api.isMaximized()) group.api.exitMaximized()
        else group.api.maximize()
      }
    }

    const onMoveKey = (event: KeyboardEvent) => {
      if (!event.altKey || !event.shiftKey) return
      const positions: Record<string, 'left' | 'right' | 'top' | 'bottom'> = {
        ArrowLeft: 'left',
        ArrowRight: 'right',
        ArrowUp: 'top',
        ArrowDown: 'bottom',
      }
      const position = positions[event.key]
      if (!position) return
      const target = event.target as HTMLElement | null
      if (
        target &&
        (target.tagName === 'INPUT' ||
          target.tagName === 'TEXTAREA' ||
          target.tagName === 'SELECT' ||
          target.isContentEditable)
      ) {
        return
      }
      const api = apiRef.current
      const panel = api?.activePanel
      const chatGroup = api?.getPanel('chat')?.group
      if (!api || !panel || panel.id === 'chat' || !chatGroup) return
      event.preventDefault()
      panel.api.moveTo({ group: chatGroup, position })
    }

    window.addEventListener('keydown', onKey)
    window.addEventListener('keydown', onMoveKey)
    return () => {
      window.removeEventListener('keydown', onKey)
      window.removeEventListener('keydown', onMoveKey)
    }
  }, [])

  useEffect(() => {
    const host = hostRef.current
    if (!host) return
    // Dockview owns its DOM; tag structural nodes so audit scripts can measure them.
    const tag = () => {
      host.querySelectorAll('.dv-groupview').forEach((node) => node.setAttribute('data-ui', 'pane'))
      host
        .querySelectorAll('.dv-tabs-and-actions-container')
        .forEach((node) => node.setAttribute('data-ui', 'pane-header'))
      host.querySelectorAll('.dv-sash').forEach((node) => node.setAttribute('data-ui', 'sash'))
      host
        .querySelectorAll('.dv-resize-container')
        .forEach((node) => node.setAttribute('data-ui', 'floating-pane'))
      document
        .querySelectorAll('.dv-drop-target-selection, .dv-drop-target-anchor')
        .forEach((node) => node.setAttribute('data-dock-overlay', 'zone'))
      host
        .querySelectorAll('.dv-resize-handle')
        .forEach((node) => node.setAttribute('data-ui', 'floating-handle'))
    }
    tag()
    const observer = new MutationObserver(tag)
    observer.observe(host, { childList: true, subtree: true })
    return () => observer.disconnect()
  }, [])

  return (
    <div ref={hostRef} className="min-w-0 flex-1" data-ui="dock">
      <DockviewReact
        className="dockview-aox"
        theme={theme}
        components={components}
        defaultTabComponent={PaneTab}
        rightHeaderActionsComponent={PaneHeaderActions}
        onReady={onReady}
        floatingGroupBounds="boundedWithinViewport"
        disableFloatingGroups={false}
        closeEmptyGroups
      />
    </div>
  )
}
