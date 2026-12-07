import { create } from 'zustand'
import { backend } from '../backend'
import type {
  GuiEvent,
  GuiSnapshot,
  Message,
  ModelSelection,
  PermissionMode,
  ProjectInfo,
  ProviderCatalogView,
  SessionSummary,
  SettingValue,
  SettingsView,
  UserAnswer,
} from '../backend/types'
import { selectionOf } from '../lib/catalog'
import { notifyDesktop } from '../lib/notify'
import { ptyBus } from '../lib/ptyBus'
import {
  dedupeProjectPaths,
  normalizeProjectPath,
  projectKey,
} from '../lib/path'
import { useThemeStore } from '../core/theme'
import {
  LOCALE_STORAGE_KEY,
  normalizeLocale,
  t,
  tr,
  uiLocale,
} from '../i18n'
import { usePrefsStore } from './prefsStore'

export interface LiveStream {
  text: string
  reasoning: string
  tool: string | null
}

export interface Toast {
  id: string
  level: 'info' | 'warning' | 'error'
  text: string
}

// Snapshot notices are cumulative; surface each distinct notice once.
const seenNotices = new Set<string>()

function noticeText(notice: { code: string; message_key: string; detail?: string }): string {
  return notice.detail ?? notice.message_key ?? notice.code
}

function noticeLevel(notice: { code: string }): Toast['level'] {
  const code = notice.code.toLowerCase()
  return code.includes('warn') || code.includes('config') ? 'warning' : 'error'
}

export interface SessionState {
  status: 'booting' | 'ready' | 'error'
  bootError: string | null
  cwd: string
  locale: string
  version: string
  sessionRoot: string
  defaultModel: ModelSelection | null
  defaultMode: PermissionMode
  catalog: ProviderCatalogView | undefined
  projects: ProjectInfo[]
  activeSessionId: string | null
  activeProject: string
  snapshots: Record<string, GuiSnapshot>
  live: Record<string, LiveStream>
  unread: Record<string, boolean>
  drafts: Record<string, string>
  settings: SettingsView | null
  settingsError: string | null
  toasts: Toast[]
  boot: () => Promise<void>
  refreshProjects: () => Promise<void>
  refreshProject: (path: string) => Promise<void>
  addProject: (path: string) => Promise<void>
  removeProject: (path: string) => Promise<void>
  markRead: (sessionId: string) => void
  closeSession: (sessionId: string) => Promise<void>
  deleteSession: (project: string, sessionId: string) => Promise<void>
  renameSession: (project: string, sessionId: string, title: string | null) => Promise<void>
  archiveSession: (project: string, sessionId: string, archived: boolean) => Promise<void>
  pinSession: (project: string, sessionId: string, pinned: boolean) => Promise<void>
  pruneProject: (
    project: string,
    retentionDays: number,
    dryRun: boolean,
  ) => Promise<{ count: number; bytes: number }>
  forkSession: (project: string, sessionId: string) => Promise<void>
  selectProject: (path: string) => void
  openSession: (project: string, id: string, readOnly?: boolean) => Promise<void>
  startNewSession: (project?: string) => void
  send: (text: string, mode: 'now' | 'queue', attachments?: string[]) => Promise<void>
  interrupt: () => Promise<void>
  approve: (decision: 'allow_once' | 'allow_always' | 'deny' | 'cancel') => Promise<void>
  answer: (answers: UserAnswer[] | null) => Promise<void>
  selectModel: (selection: ModelSelection, scope?: 'session' | 'default') => Promise<void>
  setDefaultModel: (selection: ModelSelection) => Promise<void>
  rewindLastTurn: () => Promise<void>
  compactSession: () => Promise<void>
  editQueued: (messageId: string, text: string) => Promise<void>
  removeQueued: (messageId: string) => Promise<void>
  stopTask: (taskId: string) => Promise<void>
  setWorkingDirectory: (path: string) => Promise<void>
  continueInterrupted: () => Promise<void>
  setAdditionalDirectories: (roots: string[]) => Promise<void>
  goalCommand: (
    action: 'show' | 'create' | 'edit' | 'pause' | 'resume' | 'clear',
    objective?: string | null,
    maxGoalRounds?: number | null,
  ) => Promise<void>
  setProviderCredential: (provider: string, secret: string) => Promise<void>
  clearProviderCredential: (provider: string) => Promise<void>
  testProvider: (provider: string) => Promise<import('../backend/types').ProviderTestView | null>
  reloadCatalog: () => Promise<void>
  leavePlanMode: () => Promise<void>
  setPermissionMode: (mode: PermissionMode, acknowledged?: boolean) => Promise<void>
  updateSetting: (key: string, value: SettingValue) => Promise<boolean>
  saveAgentDefaults: () => Promise<void>
  loadSettings: () => Promise<void>
  forkActive: () => Promise<void>
  forkFrom: (messageId: string) => Promise<void>
  setDraft: (text: string) => void
  notify: (level: Toast['level'], text: string) => void
  dismissToast: (id: string) => void
}

function lastMessageCount(snapshot: GuiSnapshot | undefined): number {
  return snapshot?.conversation.messages.length ?? 0
}

function lastAssistantText(snapshot: GuiSnapshot | undefined): string {
  const messages = snapshot?.conversation.messages ?? []
  for (let index = messages.length - 1; index >= 0; index -= 1) {
    const message = messages[index]
    if (message.role === 'assistant') {
      return message.content
        .map((block) => (block.type === 'text' ? block.data.text : ''))
        .join('')
    }
  }
  return ''
}

function mergedMessageText(message: Message): string {
  return message.content
    .map((block) => (block.type === 'text' ? block.data.text : ''))
    .join('')
}

function basename(path: string): string {
  return path.split(/[\\/]/).filter(Boolean).pop() ?? path
}

function upsertProject(projects: ProjectInfo[], path: string, name?: string): ProjectInfo[] {
  const normalized = normalizeProjectPath(path)
  const key = projectKey(normalized)
  if (projects.some((project) => projectKey(project.path) === key)) return projects
  return [...projects, { path: normalized, name: name ?? basename(normalized), sessions: [] }]
}

export const useSessionStore = create<SessionState>((set, get) => {
  const applyEvent = (event: GuiEvent) => {
    if (event.type === 'snapshot') {
      const previous = get().snapshots[event.session_id]
      const snapshot = event.snapshot
      for (const notice of snapshot.notices ?? []) {
        const key = `${notice.code}|${notice.message_key}|${notice.detail ?? ''}`
        if (seenNotices.has(key)) continue
        seenNotices.add(key)
        get().notify(noticeLevel(notice), noticeText(notice))
      }
      const nextCount = lastMessageCount(snapshot)
      const prevCount = lastMessageCount(previous)
      const last = snapshot.conversation.messages[nextCount - 1]
      const finalAssistant =
        nextCount > prevCount && last?.role === 'assistant' && mergedMessageText(last).length > 0
      const liveText = get().live[event.session_id]?.text ?? ''
      const shouldClear =
        snapshot.status !== 'running' ||
        finalAssistant ||
        (liveText.length > 0 && lastAssistantText(snapshot).includes(liveText.slice(0, 24)))
      const runningTool = snapshot.conversation.tool_cards.some(
        (card) => card.status === 'running',
      )
      const finished = previous?.status === 'running' && snapshot.status !== 'running'
      const inactive = get().activeSessionId !== event.session_id
      if (finished && inactive) {
        const project = get().projects.find((entry) =>
          entry.sessions.some((session) => session.id === event.session_id),
        )
        const title =
          project?.sessions.find((session) => session.id === event.session_id)?.title ??
          tr('AOX session')
        void notifyDesktop(tr('AOX turn finished'), title)
      }
      const approval = snapshot.conversation.pending_approval
      const question = snapshot.conversation.pending_question
      if (inactive && (approval || question) && !(previous?.conversation.pending_approval || previous?.conversation.pending_question)) {
        void notifyDesktop(
          approval ? tr('AOX approval needed') : tr('AOX question waiting'),
          approval?.tool_name ?? question?.detail ?? tr('Open AOX to respond.'),
        )
      }
      set((state) => ({
        snapshots: { ...state.snapshots, [event.session_id]: snapshot },
        unread:
          finished && inactive
            ? { ...state.unread, [event.session_id]: true }
            : state.unread,
        live: shouldClear
          ? {
              ...state.live,
              [event.session_id]: { text: '', reasoning: '', tool: null },
            }
          : state.live[event.session_id]
            ? {
                ...state.live,
                [event.session_id]: {
                  ...state.live[event.session_id],
                  tool: runningTool ? state.live[event.session_id].tool : null,
                },
              }
            : state.live,
      }))
      return
    }
    if (event.type === 'stream') {
      set((state) => {
        const live = state.live[event.session_id] ?? { text: '', reasoning: '', tool: null }
        return {
          live: {
            ...state.live,
            [event.session_id]: {
              text: live.text + event.text,
              reasoning: live.reasoning + event.reasoning,
              tool: event.tool ?? live.tool,
            },
          },
        }
      })
      return
    }
    if (event.type === 'pty') {
      ptyBus.emitData(event.id, event.data)
      return
    }
    if (event.type === 'pty_exit') {
      ptyBus.emitExit(event.id, event.code)
      return
    }
    if (event.type === 'notice') {
      get().notify(event.level, event.text)
    }
  }

  const refreshProject = async (path: string) => {
    try {
      const sessions = await backend.listProjectSessions(path)
      set((state) => ({
        projects: state.projects.map((project) =>
          project.path === path ? { ...project, sessions } : project,
        ),
      }))
    } catch (error) {
      get().notify('error', String(error))
    }
  }

  // A new conversation starts from the configured route and mode. Apply the
  // pre-session choices only when they differ so opening a session stays
  // event-free.
  const applyDraftSettings = async (id: string, snapshot: GuiSnapshot) => {
    const { defaultModel, defaultMode, catalog } = get()
    const activeCatalog = snapshot.catalog ?? catalog
    if (activeCatalog && defaultModel) {
      const current = selectionOf(snapshot.selection) ?? activeCatalog.default ?? null
      const changed =
        !current ||
        current.provider !== defaultModel.provider ||
        current.model !== defaultModel.model ||
        (current.reasoning_effort ?? null) !== (defaultModel.reasoning_effort ?? null)
      if (changed) {
        try {
          await backend.selectModel(id, defaultModel)
        } catch (error) {
          get().notify(
            'error',
            tr('Could not apply the selected model: {error}', { error: String(error) }),
          )
        }
      }
    }
    if (snapshot.diagnostics.permission_mode !== defaultMode) {
      try {
        const settings = await backend.setPermissionMode(id, defaultMode, true)
        set({ settings, settingsError: null })
      } catch (error) {
        get().notify(
          'error',
          tr('Could not apply the selected permission mode: {error}', {
            error: String(error),
          }),
        )
      }
    }
  }

  return {
    status: 'booting',
    bootError: null,
    cwd: '',
    locale: 'en-US',
    version: '',
    sessionRoot: '',
    defaultModel: null,
    defaultMode: 'auto',
    catalog: undefined,
    projects: [],
    activeSessionId: null,
    activeProject: '',
    snapshots: {},
    live: {},
    unread: {},
    drafts: {},
    settings: null,
    settingsError: null,
    toasts: [],

    boot: async () => {
      try {
        const prefs = usePrefsStore.getState()
        const info = await backend.bootstrap(prefs.knownProjects)
        if (!localStorage.getItem(LOCALE_STORAGE_KEY)) {
          const configured = normalizeLocale(info.locale)
          if (configured && configured !== uiLocale) {
            localStorage.setItem(LOCALE_STORAGE_KEY, configured)
            window.location.reload()
            return
          }
        }
        const paths = dedupeProjectPaths([
          info.cwd,
          ...prefs.knownProjects,
          ...info.projects.map((project) => project.path),
        ])
        const projects: ProjectInfo[] = []
        for (const path of paths) {
          const key = projectKey(path)
          const base = info.projects.find((project) => projectKey(project.path) === key)
          let sessions: SessionSummary[] = base?.sessions ?? []
          try {
            sessions = await backend.listProjectSessions(path)
          } catch {
            // An unavailable project keeps its last known sessions.
          }
          projects.push({ path, name: base?.name ?? basename(path), sessions })
        }
        for (const path of paths) prefs.addProject(path)
        if (!localStorage.getItem('aox.theme.v1')) {
          if (info.theme === 'dark' || info.theme === 'light' || info.theme === 'system') {
            useThemeStore.getState().update({ mode: info.theme })
          }
        }
        await backend.subscribe(applyEvent)
        set({
          status: 'ready',
          cwd: info.cwd,
          locale: info.locale,
          version: info.version,
          sessionRoot: info.session_root,
          defaultModel: info.default_model ?? null,
          defaultMode: info.default_mode ?? 'auto',
          catalog: info.catalog ?? undefined,
          projects,
          activeProject: info.cwd,
        })
      } catch (error) {
        set({ status: 'error', bootError: String(error) })
      }
    },

    refreshProjects: async () => {
      const { projects } = get()
      for (const project of projects) {
        await refreshProject(project.path)
      }
    },

    refreshProject,

    addProject: async (raw) => {
      const path = normalizeProjectPath(raw)
      const existing = get().projects.find(
        (project) => projectKey(project.path) === projectKey(path),
      )
      const target = existing?.path ?? path
      usePrefsStore.getState().addProject(target)
      set((state) => ({
        projects: upsertProject(state.projects, target),
        activeProject: target,
        activeSessionId: null,
      }))
      await refreshProject(target)
    },

    removeProject: async (path) => {
      const key = projectKey(path)
      const previousSession = get().activeSessionId
      const removedSessions =
        get()
          .projects.find((project) => projectKey(project.path) === key)
          ?.sessions.map((session) => session.id) ?? []
      usePrefsStore.getState().removeProject(path)
      const remaining = get().projects.filter((project) => projectKey(project.path) !== key)
      const wasActive = projectKey(get().activeProject) === key
      set({
        projects: remaining,
        ...(wasActive
          ? {
              activeProject: remaining[0]?.path ?? '',
              activeSessionId: null,
              settings: null,
            }
          : {}),
      })
      if (wasActive && previousSession) {
        await get().closeSession(previousSession)
      }
      for (const sessionId of removedSessions) {
        if (sessionId !== previousSession) await get().closeSession(sessionId)
      }
      get().notify(
        'info',
        tr('Removed {path} from the sidebar. Sessions stay on disk.', { path }),
      )
    },

    selectProject: (path) => {
      const normalized = normalizeProjectPath(path)
      const existing = get().projects.find(
        (project) => projectKey(project.path) === projectKey(normalized),
      )
      set({ activeProject: existing?.path ?? normalized, activeSessionId: null })
    },

    markRead: (sessionId) =>
      set((state) => ({ unread: { ...state.unread, [sessionId]: false } })),

    closeSession: async (sessionId) => {
      try {
        await backend.closeSession(sessionId)
      } catch (error) {
        get().notify('error', String(error))
        return
      }
      set((state) => {
        const snapshots = { ...state.snapshots }
        const live = { ...state.live }
        delete snapshots[sessionId]
        delete live[sessionId]
        return { snapshots, live }
      })
    },

    deleteSession: async (project, sessionId) => {
      try {
        const sessions = await backend.deleteSession(project, sessionId)
        set((state) => {
          const snapshots = { ...state.snapshots }
          const live = { ...state.live }
          const unread = { ...state.unread }
          const drafts = { ...state.drafts }
          delete snapshots[sessionId]
          delete live[sessionId]
          delete unread[sessionId]
          delete drafts[sessionId]
          return {
            projects: state.projects.map((entry) =>
              entry.path === project ? { ...entry, sessions } : entry,
            ),
            snapshots,
            live,
            unread,
            drafts,
            activeSessionId:
              state.activeSessionId === sessionId ? null : state.activeSessionId,
            settings: state.activeSessionId === sessionId ? null : state.settings,
          }
        })
      } catch (error) {
        get().notify('error', String(error))
      }
    },

    renameSession: async (project, sessionId, title) => {
      try {
        const sessions = await backend.renameSession(project, sessionId, title)
        set((state) => ({
          projects: state.projects.map((entry) =>
            entry.path === project ? { ...entry, sessions } : entry,
          ),
        }))
      } catch (error) {
        get().notify('error', String(error))
      }
    },

    archiveSession: async (project, sessionId, archived) => {
      try {
        const wasActive = archived && get().activeSessionId === sessionId
        const sessions = await backend.archiveSession(project, sessionId, archived)
        set((state) => ({
          projects: state.projects.map((entry) =>
            entry.path === project ? { ...entry, sessions } : entry,
          ),
          activeSessionId:
            archived && state.activeSessionId === sessionId ? null : state.activeSessionId,
          settings: wasActive ? null : state.settings,
        }))
        if (wasActive) await get().closeSession(sessionId)
      } catch (error) {
        get().notify('error', String(error))
      }
    },

    pinSession: async (project, sessionId, pinned) => {
      try {
        const sessions = await backend.pinSession(project, sessionId, pinned)
        set((state) => ({
          projects: state.projects.map((entry) =>
            entry.path === project ? { ...entry, sessions } : entry,
          ),
        }))
      } catch (error) {
        get().notify('error', String(error))
      }
    },

    pruneProject: async (project, retentionDays, dryRun) => {
      try {
        const preview = await backend.pruneSessions(
          project,
          get().activeSessionId,
          retentionDays,
          dryRun,
        )
        if (!dryRun) await refreshProject(project)
        return { count: preview.sessions.length, bytes: preview.total_bytes }
      } catch (error) {
        get().notify('error', String(error))
        return { count: 0, bytes: 0 }
      }
    },

    forkSession: async (project, sessionId) => {
      if (get().snapshots[sessionId]?.status === 'running') {
        get().notify('warning', tr('Wait for the turn to finish before forking.'))
        return
      }
      try {
        const summary = await backend.forkSession(project, sessionId)
        await refreshProject(project)
        await get().openSession(project, summary.id)
      } catch (error) {
        get().notify('error', String(error))
      }
    },

    openSession: async (rawProject, id, readOnly = false) => {
      const project = normalizeProjectPath(rawProject)
      try {
        const result = await backend.openSession(project, id, readOnly)
        set((state) => ({
          snapshots: { ...state.snapshots, [result.session_id]: result.snapshot },
          unread: { ...state.unread, [result.session_id]: false },
          activeSessionId: result.session_id,
          activeProject: project,
          settings: null,
          settingsError: null,
        }))
        usePrefsStore.getState().addProject(project)
        set((state) => ({ projects: upsertProject(state.projects, project) }))
        await refreshProject(project)
        await get().loadSettings()
      } catch (error) {
        get().notify('error', String(error))
      }
    },

    startNewSession: (project) => {
      set({ activeSessionId: null, activeProject: project ?? get().activeProject, settings: null })
    },

    send: async (text, mode, attachments = []) => {
      const trimmed = text.trim()
      if (!trimmed) return
      let id = get().activeSessionId
      const project = get().activeProject
      if (!project) {
        get().notify('warning', tr('Open or add a project before sending a message.'))
        return
      }
      set((state) => {
        const drafts = { ...state.drafts }
        if (id) drafts[id] = ''
        return { drafts }
      })
      try {
        if (!id) {
          const result = await backend.openSession(project, null)
          id = result.session_id
          set((state) => ({
            snapshots: { ...state.snapshots, [result.session_id]: result.snapshot },
            activeSessionId: result.session_id,
          }))
          await applyDraftSettings(id, result.snapshot)
          await refreshProject(project)
          await get().loadSettings()
        }
        await backend.send(id, trimmed, mode, attachments)
      } catch (error) {
        get().notify('error', String(error))
      }
    },

    interrupt: async () => {
      const id = get().activeSessionId
      if (!id) return
      try {
        await backend.interrupt(id)
      } catch (error) {
        get().notify('error', String(error))
      }
    },

    approve: async (decision) => {
      const id = get().activeSessionId
      const snapshot = id ? get().snapshots[id] : undefined
      const approval = snapshot?.conversation.pending_approval
      if (!id || !approval) return
      try {
        await backend.respondApproval(id, approval.id, decision)
      } catch (error) {
        get().notify('error', String(error))
      }
    },

    answer: async (answers) => {
      const id = get().activeSessionId
      const snapshot = id ? get().snapshots[id] : undefined
      const question = snapshot?.conversation.pending_question
      if (!id || !question) return
      try {
        await backend.respondQuestion(id, question.call_id, answers)
      } catch (error) {
        get().notify('error', String(error))
      }
    },

    selectModel: async (selection, scope = 'session') => {
      const id = get().activeSessionId
      if (!id) {
        set({ defaultModel: selection })
        return
      }
      try {
        await backend.selectModel(id, selection, scope)
        if (scope === 'default') set({ defaultModel: selection })
      } catch (error) {
        get().notify('error', String(error))
      }
    },

    setDefaultModel: async (selection) => {
      const id = get().activeSessionId
      if (!id) {
        try {
          await backend.globalSetDefaultModel(
            selection.provider,
            selection.model,
            selection.reasoning_effort ?? null,
          )
          set({ defaultModel: selection })
          get().notify('info', tr('Default model saved for new sessions.'))
        } catch (error) {
          get().notify('error', String(error))
        }
        return
      }
      try {
        await backend.selectModel(id, selection, 'default')
        set({ defaultModel: selection })
        get().notify('info', tr('Default model saved for new sessions.'))
      } catch (error) {
        get().notify('error', String(error))
      }
    },

    rewindLastTurn: async () => {
      const id = get().activeSessionId
      if (!id) return
      try {
        const count = await backend.rewindLastTurn(id)
        get().notify(
          'info',
          tr('Rewound {count} file changes.', { count }),
        )
      } catch (error) {
        get().notify('error', String(error))
      }
    },

    compactSession: async () => {
      const id = get().activeSessionId
      if (!id) return
      try {
        await backend.compactSession(id)
        get().notify('info', tr('Compaction requested.'))
      } catch (error) {
        get().notify('error', String(error))
      }
    },

    editQueued: async (messageId, text) => {
      const id = get().activeSessionId
      if (!id) return
      try {
        await backend.editQueued(id, messageId, text)
      } catch (error) {
        get().notify('error', String(error))
      }
    },

    removeQueued: async (messageId) => {
      const id = get().activeSessionId
      if (!id) return
      try {
        await backend.removeQueued(id, messageId)
      } catch (error) {
        get().notify('error', String(error))
      }
    },

    stopTask: async (taskId) => {
      const id = get().activeSessionId
      if (!id) return
      try {
        const stopped = await backend.stopTask(id, taskId)
        if (!stopped) get().notify('warning', tr('The task is already settled.'))
      } catch (error) {
        get().notify('error', String(error))
      }
    },

    setAdditionalDirectories: async (roots) => {
      const id = get().activeSessionId
      if (!id) return
      try {
        const applied = await backend.setAdditionalDirectories(id, roots)
        set((state) => {
          const snapshot = state.snapshots[id]
          return snapshot
            ? {
                snapshots: {
                  ...state.snapshots,
                  [id]: { ...snapshot, additional_directories: applied },
                },
              }
            : {}
        })
      } catch (error) {
        get().notify('error', String(error))
      }
    },

    goalCommand: async (action, objective, maxGoalRounds) => {
      const id = get().activeSessionId
      if (!id) return
      try {
        await backend.goalCommand(id, action, objective, maxGoalRounds)
        get().notify('info', tr('Goal {action} applied.', { action }))
      } catch (error) {
        get().notify('error', String(error))
      }
    },

    setWorkingDirectory: async (path) => {
      const id = get().activeSessionId
      if (!id) return
      try {
        await backend.setWorkingDirectory(id, path)
        set((state) => {
          const snapshot = state.snapshots[id]
          return snapshot
            ? {
                snapshots: {
                  ...state.snapshots,
                  [id]: { ...snapshot, working_directory: path },
                },
              }
            : {}
        })
      } catch (error) {
        get().notify('error', String(error))
      }
    },

    continueInterrupted: async () => {
      const id = get().activeSessionId
      if (!id) return
      try {
        const queued = await backend.continueInterrupted(id)
        if (queued) {
          set((state) => {
            const snapshot = state.snapshots[id]
            return snapshot
              ? {
                  snapshots: {
                    ...state.snapshots,
                    [id]: { ...snapshot, resume_state: 'balanced' },
                  },
                }
              : {}
          })
        }
        get().notify(
          'info',
          queued
            ? tr('Queued a continuation for the interrupted turn.')
            : tr('There is no interrupted turn to continue.'),
        )
      } catch (error) {
        get().notify('error', String(error))
      }
    },

    setProviderCredential: async (provider, secret) => {
      const id = get().activeSessionId
      if (!id) {
        get().notify('warning', tr('Open a session to change provider credentials.'))
        return
      }
      try {
        await backend.setProviderCredential(id, provider, secret)
        await get().reloadCatalog()
        get().notify('info', tr('Credential saved for {provider}.', { provider }))
      } catch (error) {
        get().notify('error', String(error))
      }
    },

    clearProviderCredential: async (provider) => {
      const id = get().activeSessionId
      if (!id) return
      try {
        await backend.clearProviderCredential(id, provider)
        await get().reloadCatalog()
        get().notify('info', tr('Credential cleared for {provider}.', { provider }))
      } catch (error) {
        get().notify('error', String(error))
      }
    },

    testProvider: async (provider) => {
      const id = get().activeSessionId
      if (!id) return null
      try {
        return await backend.testProvider(id, provider)
      } catch (error) {
        get().notify('error', String(error))
        return null
      }
    },

    reloadCatalog: async () => {
      const id = get().activeSessionId
      if (!id) return
      try {
        const catalog = await backend.reloadCatalog(id)
        if (catalog) set({ catalog })
      } catch (error) {
        get().notify('error', String(error))
      }
    },

    leavePlanMode: async () => {
      const id = get().activeSessionId
      if (!id) return
      try {
        const mode = await backend.leavePlanMode(id)
        set((state) => {
          const snapshot = state.snapshots[id]
          return {
            defaultMode: mode,
            snapshots: snapshot
              ? {
                  ...state.snapshots,
                  [id]: {
                    ...snapshot,
                    diagnostics: { ...snapshot.diagnostics, permission_mode: mode },
                  },
                }
              : state.snapshots,
          }
        })
        get().notify('info', tr('Permission mode is now {mode}.', { mode }))
      } catch (error) {
        get().notify('error', String(error))
      }
    },

    setPermissionMode: async (mode, acknowledged = false) => {
      if (mode === 'bypass_permissions' && !acknowledged) return
      const id = get().activeSessionId
      if (!id) {
        try {
          await backend.globalSetPermissionMode(mode)
          set({ defaultMode: mode })
          get().notify('info', tr('Default permission mode saved: {mode}.', { mode }))
        } catch (error) {
          get().notify('error', String(error))
        }
        return
      }
      try {
        const settings = await backend.setPermissionMode(id, mode, acknowledged)
        set((state) => {
          const snapshot = state.snapshots[id]
          const snapshots = snapshot
            ? {
                ...state.snapshots,
                [id]: {
                  ...snapshot,
                  diagnostics: { ...snapshot.diagnostics, permission_mode: mode },
                },
              }
            : state.snapshots
          return { settings, settingsError: null, defaultMode: mode, snapshots }
        })
      } catch (error) {
        get().notify('error', String(error))
      }
    },

    updateSetting: async (key, value) => {
      const id = get().activeSessionId
      if (!id) return false
      try {
        const settings = await backend.updateSetting(id, key, value)
        set({ settings, settingsError: null })
        return true
      } catch (error) {
        set({ settingsError: String(error) })
        get().notify('error', String(error))
        return false
      }
    },

    saveAgentDefaults: async () => {
      const id = get().activeSessionId
      if (!id) return
      try {
        await backend.saveAgentDefaults(id)
        get().notify('info', tr('Saved the current runtime options as the user defaults.'))
      } catch (error) {
        get().notify('error', String(error))
      }
    },

    loadSettings: async () => {
      const id = get().activeSessionId
      if (!id) return
      try {
        const settings = await backend.getSettings(id)
        set({ settings, settingsError: null })
      } catch (error) {
        set({ settings: null, settingsError: String(error) })
      }
    },

    forkActive: async () => {
      const id = get().activeSessionId
      if (!id) return
      if (get().snapshots[id]?.status === 'running') {
        get().notify('warning', tr('Wait for the turn to finish before forking.'))
        return
      }
      try {
        const project = get().activeProject
        const summary = await backend.forkSession(project, id)
        await refreshProject(project)
        await get().openSession(project, summary.id)
      } catch (error) {
        get().notify('error', String(error))
      }
    },

    forkFrom: async (messageId) => {
      const id = get().activeSessionId
      if (!id) return
      if (get().snapshots[id]?.status === 'running') {
        get().notify('warning', tr('Wait for the turn to finish before forking.'))
        return
      }
      try {
        const project = get().activeProject
        const summary = await backend.forkSessionAt(project, id, messageId)
        await refreshProject(project)
        await get().openSession(project, summary.id)
      } catch (error) {
        get().notify('error', String(error))
      }
    },

    setDraft: (text) => {
      const id = get().activeSessionId
      if (!id) {
        set((state) => ({ drafts: { ...state.drafts, __new__: text } }))
        return
      }
      set((state) => ({ drafts: { ...state.drafts, [id]: text } }))
    },

    notify: (level, text) => {
      const toast: Toast = { id: `toast-${Date.now()}-${Math.random()}`, level, text }
      set((state) => ({ toasts: [...state.toasts, toast].slice(-4) }))
      setTimeout(() => get().dismissToast(toast.id), 5_000)
    },

    dismissToast: (id) =>
      set((state) => ({ toasts: state.toasts.filter((toast) => toast.id !== id) })),
  }
})

export function activeSnapshot(state: SessionState): GuiSnapshot | undefined {
  return state.activeSessionId ? state.snapshots[state.activeSessionId] : undefined
}

/** Panes and the composer follow the live session cwd when it differs from
 * the project root, so worktree sessions show the right tree. */
export function activeWorkspace(state: SessionState): string {
  const snapshot = activeSnapshot(state)
  return snapshot?.working_directory || state.activeProject
}

/** Live permission mode. The core updates the settings registry immediately;
 * diagnostics is only a session-start snapshot, so prefer settings. */
export function permissionModeOf(state: SessionState): string | undefined {
  const row = state.settings?.settings.find((entry) => entry.key === 'permissions.mode')
  if (row?.value.kind === 'enum') return row.value.value
  return activeSnapshot(state)?.diagnostics.permission_mode
}

/** The mode shown before a conversation exists comes from the draft. */
export function effectivePermissionMode(state: SessionState): string {
  if (!state.activeSessionId) return state.defaultMode
  return permissionModeOf(state) ?? state.defaultMode
}

export function activeLive(state: SessionState): LiveStream | undefined {
  return state.activeSessionId ? state.live[state.activeSessionId] : undefined
}

export function sessionTitle(snapshot: GuiSnapshot | undefined, summary?: SessionSummary): string {
  if (summary?.title) return summary.title
  if (snapshot) {
    const firstUser = snapshot.conversation.messages.find((message) => message.role === 'user')
    if (firstUser) {
      const text = mergedMessageText(firstUser).trim().replace(/\s+/g, ' ')
      if (text) return text.slice(0, 64)
    }
  }
  return summary?.title ?? t.untitledSession
}

export function allSessions(projects: ProjectInfo[]): SessionSummary[] {
  return projects.flatMap((project) => project.sessions)
}
