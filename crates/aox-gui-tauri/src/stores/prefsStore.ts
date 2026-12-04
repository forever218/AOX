import { create } from 'zustand'
import { persist } from 'zustand/middleware'

export type TranscriptView = 'normal' | 'thinking' | 'verbose'

interface PrefsState {
  transcriptView: TranscriptView
  settingsSection: string
  sidebarCollapsed: boolean
  knownProjects: string[]
  pinnedSessions: string[]
  collapsedGroups: string[]
  openPanes: string[]
  filesSplit: number
  codeThemeDark: string
  codeThemeLight: string
  setTranscriptView: (view: TranscriptView) => void
  setSettingsSection: (section: string) => void
  toggleSidebar: () => void
  addProject: (path: string) => void
  removeProject: (path: string) => void
  togglePin: (sessionId: string) => void
  toggleGroup: (id: string) => void
  setFilesSplit: (ratio: number) => void
  setCodeTheme: (mode: 'dark' | 'light', theme: string) => void
}

export const usePrefsStore = create<PrefsState>()(
  persist(
    (set, get) => ({
      transcriptView: 'normal',
      settingsSection: 'general',
      sidebarCollapsed: false,
      knownProjects: [],
      pinnedSessions: [],
      collapsedGroups: [],
      openPanes: [],
      filesSplit: 0.38,
      codeThemeDark: 'github-dark',
      codeThemeLight: 'github-light',
      setTranscriptView: (transcriptView) => set({ transcriptView }),
      setSettingsSection: (settingsSection) => set({ settingsSection }),
      toggleSidebar: () => set({ sidebarCollapsed: !get().sidebarCollapsed }),
      addProject: (path) =>
        set({
          knownProjects: get().knownProjects.includes(path)
            ? get().knownProjects
            : [...get().knownProjects, path],
        }),
      removeProject: (path) =>
        set({ knownProjects: get().knownProjects.filter((entry) => entry !== path) }),
      togglePin: (sessionId) =>
        set({
          pinnedSessions: get().pinnedSessions.includes(sessionId)
            ? get().pinnedSessions.filter((id) => id !== sessionId)
            : [sessionId, ...get().pinnedSessions],
        }),
      toggleGroup: (id) =>
        set({
          collapsedGroups: get().collapsedGroups.includes(id)
            ? get().collapsedGroups.filter((entry) => entry !== id)
            : [...get().collapsedGroups, id],
        }),
      setFilesSplit: (filesSplit) => set({ filesSplit }),
      setCodeTheme: (mode, theme) =>
        set(mode === 'dark' ? { codeThemeDark: theme } : { codeThemeLight: theme }),
    }),
    { name: 'aox.prefs.v1', version: 1 },
  ),
)
