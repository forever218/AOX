import { t } from '../i18n/en'

export function relativeTime(ms: number, now = Date.now()): string {
  const delta = Math.max(0, now - ms)
  const minute = 60_000
  const hour = 60 * minute
  const day = 24 * hour
  if (delta < minute) return 'just now'
  if (delta < hour) return `${Math.floor(delta / minute)}m ago`
  if (delta < day) return `${Math.floor(delta / hour)}h ago`
  if (delta < 2 * day) return t.yesterday
  if (delta < 7 * day) return `${Math.floor(delta / day)}d ago`
  return new Date(ms).toLocaleDateString(undefined, { month: 'short', day: 'numeric' })
}

export function shortAgo(ms: number): string {
  return relativeTime(ms)
}

export function clockTime(ms: number): string {
  return new Date(ms).toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit' })
}
