import { MockBackend } from './mock'
import { TauriBackend } from './tauri'
import type { AgentBackend } from './types'

export const isTauri =
  typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window

export const backend: AgentBackend = isTauri ? new TauriBackend() : new MockBackend()

export function devFixture(): string | null {
  if (isTauri || typeof window === 'undefined') return null
  return new URLSearchParams(window.location.search).get('fixture')
}

export type * from './types'
