import { t, tr } from '../i18n'

export function relativeTime(ms: number, now = Date.now()): string {
  const delta = Math.max(0, now - ms)
  const minute = 60_000
  const hour = 60 * minute
  const day = 24 * hour
  if (delta < minute) return tr('just now')
  if (delta < hour) return tr('{n}m ago', { n: Math.floor(delta / minute) })
  if (delta < day) return tr('{n}h ago', { n: Math.floor(delta / hour) })
  if (delta < 2 * day) return t.yesterday
  if (delta < 7 * day) return tr('{n}d ago', { n: Math.floor(delta / day) })
  return new Date(ms).toLocaleDateString(undefined, { month: 'short', day: 'numeric' })
}

export function shortAgo(ms: number): string {
  return relativeTime(ms)
}

export function clockTime(ms: number): string {
  return new Date(ms).toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit' })
}
