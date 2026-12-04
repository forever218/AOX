import { create } from 'zustand'
import { backend } from '../backend'
import type {
  GuiEvent,
  GuiSnapshot,
  Message,
  ModelSelection,
  PermissionMode,
  ProjectInfo,
  SessionSummary,
  SettingValue,
  SettingsView,
  UserAnswer,
} from '../backend/types'
import { ptyBus } from '../lib/ptyBus'
import {
  dedupeProjectPaths,
  normalizeProjectPath,
  projectKey,
} from '../lib/path'
import { useThemeStore } from '../core/theme'
import { t } from '../i18n/en'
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

export interface SessionState {
  status: 'booting' | 'ready' | 'error'
  bootError: string | null
  cwd: string
  locale: string
  version: string
  sessionRoot: string
  defaultModel: ModelSelection | null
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
  markRead: (sessionId: string) => void
  forkSession: (project: string, sessionId: string) => Promise<void>
  selectProject: (path: string) => void
  openSession: (project: string, id: string) => Promise<void>
  startNewSession: (project?: string) => void
  send: (text: string, mode: 'now' | 'queue') => Promise<void>
  interrupt: () => Promise<void>
  approve: (decision: 'allow_once' | 'allow_always' | 'deny' | 'cancel') => Promise<void>
  answer: (answers: UserAnswer[] | null) => Promise<void>
  selectModel: (selection: ModelSelection) => Promise<void>
  setPermissionMode: (mode: PermissionMode) => Promise<void>
  updateSetting: (key: string, value: SettingValue) => Promise<boolean>
  loadSettings: () => Promise<void>
  forkActive: () => Promise<void>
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
      const nextCount = lastMessageCount(snapshot)
      const prevCount = lastMessageCount(previous)
      const last = snapshot.conversation.messages[nextCount - 1]
      const finalAssistant =
        nextCount > prevCount && last?.role === 'assistant' && mergedMessageText(last).length > 0
      const shouldClear =
        snapshot.status !== 'running' ||
        finalAssistant ||
        lastAssistantText(snapshot).includes(get().live[event.session_id]?.text.slice(0, 24) ?? '\u0000')
      const finished = previous?.status === 'running' && snapshot.status !== 'running'
      const inactive = get().activeSessionId !== event.session_id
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

  return {
    status: 'booting',
    bootError: null,
    cwd: '',
    locale: 'en-US',
    version: '',
    sessionRoot: '',
    defaultModel: null,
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

    selectProject: (path) => {
      const normalized = normalizeProjectPath(path)
      const existing = get().projects.find(
        (project) => projectKey(project.path) === projectKey(normalized),
      )
      set({ activeProject: existing?.path ?? normalized, activeSessionId: null })
    },

    markRead: (sessionId) =>
      set((state) => ({ unread: { ...state.unread, [sessionId]: false } })),

    forkSession: async (project, sessionId) => {
      try {
        const summary = await backend.forkSession(project, sessionId)
        await refreshProject(project)
        await get().openSession(project, summary.id)
      } catch (error) {
        get().notify('error', String(error))
      }
    },

    openSession: async (rawProject, id) => {
      const project = normalizeProjectPath(rawProject)
      try {
        const result = await backend.openSession(project, id)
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

    send: async (text, mode) => {
      const trimmed = text.trim()
      if (!trimmed) return
      let id = get().activeSessionId
      const project = get().activeProject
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
          await refreshProject(project)
          await get().loadSettings()
        }
        await backend.send(id, trimmed, mode)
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

    selectModel: async (selection) => {
      const id = get().activeSessionId
      if (!id) return
      try {
        await backend.selectModel(id, selection)
      } catch (error) {
        get().notify('error', String(error))
      }
    },

    setPermissionMode: async (mode) => {
      const id = get().activeSessionId
      if (!id) return
      try {
        await backend.setPermissionMode(id, mode)
        set((state) => {
          const settings = state.settings
            ? {
                ...state.settings,
                settings: state.settings.settings.map((row) =>
                  row.key === 'permissions.mode'
                    ? { ...row, value: { kind: 'enum' as const, value: mode } }
                    : row,
                ),
              }
            : state.settings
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
          return { settings, snapshots }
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
      try {
        const project = get().activeProject
        const summary = await backend.forkSession(project, id)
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

/** Live permission mode. The core updates the settings registry immediately;
 * diagnostics is only a session-start snapshot, so prefer settings. */
export function permissionModeOf(state: SessionState): string | undefined {
  const row = state.settings?.settings.find((entry) => entry.key === 'permissions.mode')
  if (row?.value.kind === 'enum') return row.value.value
  return activeSnapshot(state)?.diagnostics.permission_mode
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
