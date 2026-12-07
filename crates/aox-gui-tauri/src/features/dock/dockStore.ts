import { create } from 'zustand'
import { usePrefsStore } from '../../stores/prefsStore'

export const DOCK_STORAGE_KEY = 'aox.dock.v1'

const PANE_ORDER = ['terminal', 'diff', 'browser', 'files', 'subagents'] as const
const DEFAULT_PANES = ['terminal', 'diff', 'browser', 'files'] as const
export type DockPaneId = (typeof PANE_ORDER)[number]

interface DockState {
  panes: string[]
  active: string | null
  maximized: string | null
  resetToken: number
  focus: string | null
  focusToken: number
  setSnapshot: (panes: string[], active: string | null, maximized: string | null) => void
  toggle: (id: string) => void
  open: (id: string) => void
  close: (id: string) => void
  closeAll: () => void
  requestReset: () => void
}

function same(left: string[], right: string[]) {
  return left.length === right.length && left.every((value, index) => value === right[index])
}

const knownPanes = usePrefsStore
  .getState()
  .openPanes.filter((pane) => (PANE_ORDER as readonly string[]).includes(pane))
// First launch matches the reference workspace; later launches restore either
// the saved dock layout or the pane set persisted in preferences.
const initial = knownPanes.length > 0 ? knownPanes : [...DEFAULT_PANES]

function persistPanes(panes: string[]) {
  usePrefsStore.setState({ openPanes: panes })
}

export const useDockStore = create<DockState>((set, get) => ({
  panes: initial,
  active: null,
  maximized: null,
  resetToken: 0,
  focus: null,
  focusToken: 0,
  setSnapshot: (panes, active, maximized) => {
    const state = get()
    if (same(state.panes, panes) && state.active === active && state.maximized === maximized) {
      return
    }
    set({ panes, active, maximized })
    if (!same(state.panes, panes)) persistPanes(panes)
  },
  toggle: (id) => {
    const state = get()
    const panes = state.panes.includes(id)
      ? state.panes.filter((pane) => pane !== id)
      : [...state.panes, id]
    set({ panes })
    persistPanes(panes)
  },
  open: (id) => {
    const state = get()
    const panes = state.panes.includes(id) ? state.panes : [...state.panes, id]
    set({ panes, focus: id, focusToken: state.focusToken + 1 })
    if (!state.panes.includes(id)) persistPanes(panes)
  },
  close: (id) => {
    const panes = get().panes.filter((pane) => pane !== id)
    set({ panes })
    persistPanes(panes)
  },
  closeAll: () => {
    set({ panes: [] })
    persistPanes([])
  },
  requestReset: () => set({ resetToken: get().resetToken + 1 }),
}))
