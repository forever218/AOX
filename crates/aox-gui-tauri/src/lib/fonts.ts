import { backend } from '../backend'
import type { FontFamilyView } from '../backend/types'

export const BUNDLED_FONT_FAMILIES: FontFamilyView[] = [
  { family: 'Inter Variable', display: 'Inter Variable', monospaced: false },
  {
    family: 'Source Serif 4 Variable',
    display: 'Source Serif 4 Variable',
    monospaced: false,
  },
  { family: 'JetBrains Mono', display: 'JetBrains Mono', monospaced: true },
]

let pending: Promise<FontFamilyView[]> | null = null

export function loadSystemFonts(refresh = false): Promise<FontFamilyView[]> {
  if (refresh) pending = null
  if (!pending) {
    const request = backend.listSystemFonts(refresh).catch((error) => {
      if (pending === request) pending = null
      throw error
    })
    pending = request
  }
  return pending
}

/** CSS font-family value for a stored family or an imported raw stack. */
export function fontFamilyCss(value: string): string {
  const trimmed = value.trim()
  if (!trimmed) return 'var(--font-ui)'
  if (trimmed.includes(',')) return trimmed
  return `'${trimmed.replace(/\\/g, '\\\\').replace(/'/g, "\\'")}'`
}
