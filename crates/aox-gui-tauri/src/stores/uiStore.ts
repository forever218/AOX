import { create } from 'zustand'

interface UiState {
  settingsOpen: boolean
  paletteOpen: boolean
  searchOpen: boolean
  contextOpen: boolean
  routinesOpen: boolean
  composerInsert: { text: string; nonce: number } | null
  overlayStack: string[]
  setComposerInsert: (text: string) => void
  setSettingsOpen: (open: boolean) => void
  setPaletteOpen: (open: boolean) => void
  setSearchOpen: (open: boolean) => void
  setContextOpen: (open: boolean) => void
  setRoutinesOpen: (open: boolean) => void
  pushOverlay: (id: string) => void
  popOverlay: (id: string) => void
  closeTopOverlay: () => boolean
}

export const useUiStore = create<UiState>((set, get) => ({
  settingsOpen: false,
  paletteOpen: false,
  searchOpen: false,
  contextOpen: false,
  routinesOpen: false,
  composerInsert: null,
  overlayStack: [],
  setComposerInsert: (text) => set({ composerInsert: { text, nonce: Date.now() } }),
  setSettingsOpen: (settingsOpen) => {
    set({ settingsOpen })
    if (settingsOpen) get().pushOverlay('settings')
    else get().popOverlay('settings')
  },
  setPaletteOpen: (paletteOpen) => {
    set({ paletteOpen })
    if (paletteOpen) get().pushOverlay('palette')
    else get().popOverlay('palette')
  },
  setSearchOpen: (searchOpen) => {
    set({ searchOpen })
    if (searchOpen) get().pushOverlay('search')
    else get().popOverlay('search')
  },
  setContextOpen: (contextOpen) => set({ contextOpen }),
  setRoutinesOpen: (routinesOpen) => {
    set({ routinesOpen })
    if (routinesOpen) get().pushOverlay('routines')
    else get().popOverlay('routines')
  },
  pushOverlay: (id) =>
    set((state) => ({ overlayStack: [...state.overlayStack.filter((entry) => entry !== id), id] })),
  popOverlay: (id) =>
    set((state) => ({ overlayStack: state.overlayStack.filter((entry) => entry !== id) })),
  closeTopOverlay: () => {
    const stack = get().overlayStack
    const top = stack[stack.length - 1]
    if (!top) return false
    if (top === 'settings') get().setSettingsOpen(false)
    else if (top === 'palette') get().setPaletteOpen(false)
    else if (top === 'search') get().setSearchOpen(false)
    else if (top === 'routines') get().setRoutinesOpen(false)
    else get().popOverlay(top)
    return true
  },
}))
