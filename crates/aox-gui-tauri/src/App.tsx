import { useEffect, useRef } from 'react'
import { AlertTriangle, Info, X } from 'lucide-react'
import { devFixture, isTauri } from './backend'
import { BrandMark } from './components/ui/BrandMark'
import { Button, TooltipProvider } from './components/ui/Button'
import { SlotHost } from './core/modules'
import { Titlebar } from './features/titlebar/Titlebar'
import { Sidebar } from './features/sidebar/Sidebar'
import { DockHost } from './features/dock/DockHost'
import { useDockStore } from './features/dock/dockStore'
import { SettingsModal } from './features/settings/SettingsModal'
import { CommandPalette } from './features/palette/CommandPalette'
import { RoutinesModal } from './features/routines/RoutinesModal'
import { GlobalDialogs } from './components/ui/GlobalDialogs'
import { confirmDialog } from './stores/dialogStore'
import { t, tr } from './i18n'
import { cn } from './lib/cn'
import { activeSnapshot, useSessionStore } from './stores/sessionStore'
import { usePrefsStore } from './stores/prefsStore'
import { useUiStore } from './stores/uiStore'

function ToastViewport() {
  const toasts = useSessionStore((state) => state.toasts)
  const dismiss = useSessionStore((state) => state.dismissToast)
  if (toasts.length === 0) return null
  return (
    <div className="pointer-events-none fixed bottom-[calc(var(--composer-min-h)+var(--statusbar-h)+var(--gap-turn))] right-[var(--gap-3)] z-[96] flex w-[calc(var(--space)*85)] flex-col gap-[var(--gap-1)]">
      {toasts.map((toast) => {
        const Icon =
          toast.level === 'error' ? AlertTriangle : toast.level === 'warning' ? AlertTriangle : Info
        return (
          <div
            key={toast.id}
            className={cn(
              'pointer-events-auto flex items-start gap-[var(--gap-2)] rounded-[var(--r-md)] border bg-popover px-[var(--gap-3)] py-[var(--gap-2)] text-sm-ui shadow-popover animate-pop-in',
              toast.level === 'error'
                ? 'border-[var(--diff-del)]/40 text-[var(--diff-del)]'
                : toast.level === 'warning'
                  ? 'border-[var(--ctx-prompt)]/40 text-primary'
                  : 'border-subtle text-secondary',
            )}
          >
            <Icon size={15} className="mt-[calc(var(--space)*0.5)] shrink-0" />
            <span className="min-w-0 flex-1 break-words">{toast.text}</span>
            <button
              type="button"
              aria-label={t.close}
              onClick={() => dismiss(toast.id)}
              className="grid h-[calc(var(--space)*4.5)] w-[calc(var(--space)*4.5)] shrink-0 place-items-center rounded-full hover:bg-hover"
            >
              <X size={12} />
            </button>
          </div>
        )
      })}
    </div>
  )
}

function Splash({ error }: { error?: string }) {
  return (
    <div className="flex h-full flex-col items-center justify-center gap-[var(--gap-3)] bg-canvas px-[var(--gap-block)] text-center">
      <BrandMark size={44} />
      {error ? (
        <>
          <div className="flex items-center gap-[var(--gap-2)] text-sm-ui text-[var(--diff-del)]">
            <AlertTriangle size={16} /> {tr("Failed to start AOX")}
          </div>
          <pre className="max-w-[calc(var(--space)*170)] overflow-auto rounded-[var(--r-md)] border border-subtle bg-pane p-[var(--gap-3)] text-left text-code text-secondary">
            {error}
          </pre>
          <Button onClick={() => window.location.reload()}>{tr("Retry")}</Button>
        </>
      ) : (
        <div className="text-sm-ui text-secondary">{tr("Starting AOX…")}</div>
      )}
    </div>
  )
}

export default function App() {
  const status = useSessionStore((state) => state.status)
  const bootError = useSessionStore((state) => state.bootError)
  const boot = useSessionStore((state) => state.boot)
  const activeSessionId = useSessionStore((state) => state.activeSessionId)
  const snapshot = useSessionStore((state) =>
    state.activeSessionId ? state.snapshots[state.activeSessionId] : undefined,
  )
  const sidebarCollapsed = usePrefsStore((state) => state.sidebarCollapsed)
  const booted = useRef(false)
  const fixtures = useRef(false)

  useEffect(() => {
    if (booted.current) return
    booted.current = true
    void boot()
  }, [boot])

  useEffect(() => {
    // Below 1100px the sidebar auto-collapses so chat + both workspace columns
    // can still honor their minimum widths. The user can reopen it manually.
    const collapse = () => {
      if (window.innerWidth < 1100 && !usePrefsStore.getState().sidebarCollapsed) {
        usePrefsStore.getState().toggleSidebar()
      }
    }
    collapse()
    window.addEventListener('resize', collapse)
    return () => window.removeEventListener('resize', collapse)
  }, [])

  useEffect(() => {
    if (status !== 'ready' || fixtures.current) return
    const fixture = devFixture()
    if (!fixture) return
    fixtures.current = true
    const project = useSessionStore.getState().projects[0]
    if (!project) return
    useDockStore.getState().setSnapshot([], null, null)
    useUiStore.getState().setContextOpen(false)
    useUiStore.getState().setSettingsOpen(false)
    if (fixture === 'new-session') return
    const target =
      fixture === 'empty' ? (project.sessions[1] ?? project.sessions[0]) : project.sessions[0]
    if (!target) return
    void useSessionStore.getState().openSession(project.path, target.id).then(() => {
      if (fixture === 'workspace') {
        useDockStore
          .getState()
          .setSnapshot(['terminal', 'diff', 'browser', 'files'], 'terminal', null)
        useUiStore.getState().setContextOpen(true)
      }
      if (fixture === 'settings' || fixture.startsWith('settings-')) {
        const section = fixture === 'settings' ? 'appearance' : fixture.slice('settings-'.length)
        usePrefsStore.getState().setSettingsSection(section)
        useUiStore.getState().setSettingsOpen(true)
      }
    })
  }, [status])

  const approvalPending = Boolean(snapshot?.conversation.pending_approval)
  const questionPending = Boolean(snapshot?.conversation.pending_question)

  useEffect(() => {
    if (!approvalPending && !questionPending) return
    const ui = useUiStore.getState()
    if (ui.settingsOpen) ui.setSettingsOpen(false)
    if (ui.paletteOpen) ui.setPaletteOpen(false)
    if (ui.searchOpen) ui.setSearchOpen(false)
    if (ui.routinesOpen) ui.setRoutinesOpen(false)
  }, [approvalPending, questionPending])

  const subagentWatch = useRef({
    session: null as string | null,
    known: new Set<string>(),
    ready: false,
  })
  useEffect(() => {
    const session = activeSessionId ?? null
    const ids = new Set((snapshot?.subagents ?? []).map((subagent) => subagent.id))
    const watch = subagentWatch.current
    if (watch.session !== session) {
      subagentWatch.current = { session, known: new Set(ids), ready: Boolean(snapshot) }
      return
    }
    if (!watch.ready) {
      watch.known = ids
      watch.ready = Boolean(snapshot)
      return
    }
    const fresh = [...ids].some((id) => !watch.known.has(id))
    watch.known = ids
    if (fresh) useDockStore.getState().open('subagents')
  }, [activeSessionId, snapshot])

  useEffect(() => {
    if (!isTauri) return
    let unlisten: (() => void) | undefined
    void import('@tauri-apps/api/window').then(({ getCurrentWindow }) => {
      const current = getCurrentWindow()
      void current
        .onCloseRequested((event) => {
          event.preventDefault()
          const state = useSessionStore.getState()
          const busy = Object.values(state.snapshots).some(
            (snapshot) =>
              snapshot.status === 'running' ||
              snapshot.conversation.pending_approval ||
              snapshot.conversation.pending_question,
          )
          const close = () => {
            void current.destroy().catch((cause) => {
              useSessionStore.getState().notify('error', String(cause))
            })
          }
          if (!busy) {
            close()
            return
          }
          void confirmDialog({
            title: tr("AOX is still working"),
            description:
              tr("A turn is running or a request is waiting for your answer. Close the window anyway?"),
            confirmLabel: tr("Close anyway"),
            danger: true,
          }).then((confirmed) => {
            if (confirmed) close()
          })
        })
        .then((fn) => {
          unlisten = fn
        })
    })
    return () => unlisten?.()
  }, [])

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      const ui = useUiStore.getState()
      const prefs = usePrefsStore.getState()
      const session = useSessionStore.getState()
      const radixOpen = document.querySelector(
        '[data-radix-popper-content-wrapper], [role="dialog"], [data-ui="context-menu"]',
      )
      if (event.key === 'Escape' && !radixOpen) {
        const active = activeSnapshot(session)
        if (active?.conversation.pending_approval) {
          event.preventDefault()
          void session.approve('deny')
          return
        }
        if (active?.conversation.pending_question) {
          event.preventDefault()
          void session.answer(null)
          return
        }
        if (ui.closeTopOverlay()) {
          event.preventDefault()
          return
        }
        if (active?.status === 'running') {
          event.preventDefault()
          void session.interrupt()
          return
        }
      }
      if (!(event.ctrlKey || event.metaKey)) return
      const key = event.key.toLowerCase()
      if (key === ',') {
        event.preventDefault()
        ui.setSettingsOpen(true)
      } else if (key === 'k') {
        event.preventDefault()
        ui.setPaletteOpen(true)
      } else if (key === 'n' && !event.shiftKey) {
        event.preventDefault()
        useSessionStore.getState().startNewSession()
      } else if (key === 'b' && !event.shiftKey) {
        event.preventDefault()
        prefs.toggleSidebar()
      } else if (key === '`') {
        event.preventDefault()
        useDockStore.getState().toggle('terminal')
      } else if (key === 'd' && event.shiftKey) {
        event.preventDefault()
        useDockStore.getState().toggle('diff')
      } else if (key === 'e' && event.shiftKey) {
        event.preventDefault()
        useDockStore.getState().toggle('files')
      }
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [])

  if (status !== 'ready') {
    return (
      <Splash
        error={status === 'error' ? bootError ?? tr('unknown error') : undefined}
      />
    )
  }

  return (
    <TooltipProvider>
      <div className="flex h-full min-h-0 flex-col bg-canvas text-primary">
        <Titlebar />
        <div className="flex min-h-0 flex-1">
          {!sidebarCollapsed ? <Sidebar /> : null}
          <DockHost />
        </div>
        <SlotHost
          id="app.overlay"
          className="pointer-events-none fixed inset-0 z-[60] flex items-center justify-center"
        />
        <SettingsModal />
        <CommandPalette />
        <RoutinesModal />
        <GlobalDialogs />
        <ToastViewport />
      </div>
    </TooltipProvider>
  )
}
