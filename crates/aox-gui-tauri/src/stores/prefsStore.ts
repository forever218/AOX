import { create } from 'zustand'
import { persist } from 'zustand/middleware'
import { tr } from '../i18n'

export type TranscriptView = 'normal' | 'thinking' | 'verbose'

export interface SessionSection {
  id: string
  name: string
  sessionIds: string[]
}

interface PrefsState {
  transcriptView: TranscriptView
  sessionTranscriptViews: Record<string, TranscriptView>
  sessionSections: SessionSection[]
  updateEndpoint: string
  updatePubkey: string
  settingsSection: string
  sidebarCollapsed: boolean
  knownProjects: string[]
  projectNames: Record<string, string>
  pinnedProjects: string[]
  archivedProjects: string[]
  pinnedSessions: string[]
  collapsedGroups: string[]
  openPanes: string[]
  filesSplit: number
  previewWrap: boolean
  previewMarkdownRendered: boolean
  codeThemeDark: string
  codeThemeLight: string
  setTranscriptView: (view: TranscriptView) => void
  setSessionTranscriptView: (sessionId: string, view: TranscriptView) => void
  setUpdateConfig: (endpoint: string, pubkey: string) => void
  createSection: (name: string) => void
  renameSection: (id: string, name: string) => void
  deleteSection: (id: string) => void
  addToSection: (sectionId: string, sessionId: string) => void
  removeFromSection: (sectionId: string, sessionId: string) => void
  setSettingsSection: (section: string) => void
  toggleSidebar: () => void
  addProject: (path: string) => void
  removeProject: (path: string) => void
  renameProject: (path: string, name: string) => void
  toggleProjectPinned: (path: string) => void
  toggleProjectArchived: (path: string) => void
  togglePin: (sessionId: string) => void
  toggleGroup: (id: string) => void
  setFilesSplit: (ratio: number) => void
  setPreviewWrap: (wrap: boolean) => void
  setPreviewMarkdownRendered: (rendered: boolean) => void
  setCodeTheme: (mode: 'dark' | 'light', theme: string) => void
}

export const usePrefsStore = create<PrefsState>()(
  persist(
    (set, get) => ({
      transcriptView: 'normal',
      sessionTranscriptViews: {},
      sessionSections: [],
      updateEndpoint: '',
      updatePubkey: '',
      settingsSection: 'general',
      sidebarCollapsed: false,
      knownProjects: [],
      projectNames: {},
      pinnedProjects: [],
      archivedProjects: [],
      pinnedSessions: [],
      collapsedGroups: [],
      openPanes: [],
      filesSplit: 0.38,
      previewWrap: true,
      previewMarkdownRendered: true,
      codeThemeDark: 'github-dark',
      codeThemeLight: 'github-light',
      setTranscriptView: (transcriptView) => set({ transcriptView }),
      setSessionTranscriptView: (sessionId, view) =>
        set({
          sessionTranscriptViews: {
            ...get().sessionTranscriptViews,
            [sessionId]: view,
          },
        }),
      setUpdateConfig: (updateEndpoint, updatePubkey) =>
        set({ updateEndpoint, updatePubkey }),
      createSection: (name) =>
        set({
          sessionSections: [
            ...get().sessionSections,
            {
              id: `section-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`,
              name: name.trim() || tr('Section'),
              sessionIds: [],
            },
          ],
        }),
      renameSection: (id, name) =>
        set({
          sessionSections: get().sessionSections.map((section) =>
            section.id === id ? { ...section, name: name.trim() || section.name } : section,
          ),
        }),
      deleteSection: (id) =>
        set({
          sessionSections: get().sessionSections.filter((section) => section.id !== id),
        }),
      addToSection: (sectionId, sessionId) =>
        set({
          sessionSections: get().sessionSections.map((section) => {
            if (section.id !== sectionId) {
              return section.sessionIds.includes(sessionId)
                ? { ...section, sessionIds: section.sessionIds.filter((id) => id !== sessionId) }
                : section
            }
            return section.sessionIds.includes(sessionId)
              ? section
              : { ...section, sessionIds: [...section.sessionIds, sessionId] }
          }),
        }),
      removeFromSection: (sectionId, sessionId) =>
        set({
          sessionSections: get().sessionSections.map((section) =>
            section.id === sectionId
              ? { ...section, sessionIds: section.sessionIds.filter((id) => id !== sessionId) }
              : section,
          ),
        }),
      setSettingsSection: (settingsSection) => set({ settingsSection }),
      toggleSidebar: () => set({ sidebarCollapsed: !get().sidebarCollapsed }),
      addProject: (path) =>
        set({
          knownProjects: get().knownProjects.includes(path)
            ? get().knownProjects
            : [...get().knownProjects, path],
        }),
      removeProject: (path) =>
        set({
          knownProjects: get().knownProjects.filter((entry) => entry !== path),
          projectNames: Object.fromEntries(
            Object.entries(get().projectNames).filter(([key]) => key !== path),
          ),
          pinnedProjects: get().pinnedProjects.filter((entry) => entry !== path),
          archivedProjects: get().archivedProjects.filter((entry) => entry !== path),
        }),
      renameProject: (path, name) =>
        set({
          projectNames: {
            ...get().projectNames,
            [path]: name.trim(),
          },
        }),
      toggleProjectPinned: (path) =>
        set({
          pinnedProjects: get().pinnedProjects.includes(path)
            ? get().pinnedProjects.filter((entry) => entry !== path)
            : [path, ...get().pinnedProjects],
        }),
      toggleProjectArchived: (path) =>
        set({
          archivedProjects: get().archivedProjects.includes(path)
            ? get().archivedProjects.filter((entry) => entry !== path)
            : [...get().archivedProjects, path],
        }),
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
      setPreviewWrap: (previewWrap) => set({ previewWrap }),
      setPreviewMarkdownRendered: (previewMarkdownRendered) => set({ previewMarkdownRendered }),
      setCodeTheme: (mode, theme) =>
        set(mode === 'dark' ? { codeThemeDark: theme } : { codeThemeLight: theme }),
    }),
    { name: 'aox.prefs.v1', version: 1 },
  ),
)
