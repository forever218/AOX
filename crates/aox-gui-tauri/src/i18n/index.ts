import {
  en,
  settingGroupMeta as enSettingGroupMeta,
  settingMeta as enSettingMeta,
  type GuiMessages,
} from './en'
import {
  zhCN,
  zhSettingGroupMeta,
  zhSettingMeta,
} from '../locales/zh-CN/gui'
import { zhText } from '../locales/zh-CN/text'

export type UiLocale = 'en-US' | 'zh-CN'

export const LOCALE_STORAGE_KEY = ['aox', 'locale', 'v1'].join('.')

export function normalizeLocale(value: string | null | undefined): UiLocale | null {
  if (!value) return null
  const lower = value.toLowerCase()
  if (lower.startsWith('zh')) return 'zh-CN'
  if (lower.startsWith('en')) return 'en-US'
  return null
}

function initialLocale(): UiLocale {
  if (typeof window === 'undefined') return 'en-US'
  const stored = normalizeLocale(localStorage.getItem(LOCALE_STORAGE_KEY))
  if (stored) return stored
  return normalizeLocale(navigator.language) ?? 'en-US'
}

export const uiLocale: UiLocale = initialLocale()

export const t: GuiMessages = uiLocale === 'zh-CN' ? zhCN : en

/** Translates an exact one-off UI literal without adding a typed key. */
export function tr(
  text: string,
  values?: Record<string, string | number | null | undefined>,
): string {
  let out = uiLocale === 'zh-CN' ? (zhText[text] ?? text) : text
  if (values) {
    for (const [key, value] of Object.entries(values)) {
      out = out.split(`{${key}}`).join(String(value))
    }
  }
  return out
}

export const settingMeta = uiLocale === 'zh-CN' ? zhSettingMeta : enSettingMeta
export const settingGroupMeta =
  uiLocale === 'zh-CN' ? zhSettingGroupMeta : enSettingGroupMeta

export { en }
