import { createContext, useContext, useEffect, useRef } from 'react'
import { create } from 'zustand'

export interface SettingsEntry {
  id: string
  section: string
  label: string
  description: string
}

interface SettingsSearchState {
  entries: Record<string, SettingsEntry>
  register: (entry: SettingsEntry) => void
  unregister: (id: string) => void
}

// Every LabeledRow publishes itself so search can cover rows that are not in
// the active page without the settings modal knowing page internals.
export const useSettingsSearchStore = create<SettingsSearchState>((set, get) => ({
  entries: {},
  register: (entry) =>
    set((state) =>
      state.entries[entry.id] === entry
        ? state
        : { entries: { ...state.entries, [entry.id]: entry } },
    ),
  unregister: (id) => {
    const entries = get().entries
    if (!(id in entries)) return
    const next = { ...entries }
    delete next[id]
    set({ entries: next })
  },
}))

export const SettingsSectionContext = createContext<string | null>(null)

export function useSettingsSection(): string | null {
  return useContext(SettingsSectionContext)
}

let entryCounter = 0

export function useSettingsEntry(
  section: string | null,
  label: unknown,
  description?: unknown,
): string {
  const idRef = useRef('')
  if (!idRef.current) {
    entryCounter += 1
    idRef.current = `settings-entry-${entryCounter}`
  }
  const register = useSettingsSearchStore((state) => state.register)
  const unregister = useSettingsSearchStore((state) => state.unregister)
  const labelText = typeof label === 'string' ? label : ''
  const descriptionText = typeof description === 'string' ? description : ''

  useEffect(() => {
    if (!section || !labelText) return
    register({
      id: idRef.current,
      section,
      label: labelText,
      description: descriptionText,
    })
    return () => unregister(idRef.current)
  }, [section, labelText, descriptionText, register, unregister])

  return idRef.current
}
