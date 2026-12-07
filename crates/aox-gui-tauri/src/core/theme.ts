import { create } from 'zustand'
import { persist } from 'zustand/middleware'
import { tr } from '../i18n'

export const COLOR_TOKENS = [
  'bg-canvas',
  'bg-sidebar',
  'bg-pane',
  'bg-raised',
  'bg-hover',
  'bg-selected',
  'bg-popover',
  'bg-inline-code',
  'scrim',
  'border-subtle',
  'border-default',
  'border-strong',
  'text-primary',
  'text-secondary',
  'text-tertiary',
  'accent-focus',
  'accent-mode',
  'brand',
  'diff-add',
  'diff-del',
  'diff-add-bg',
  'diff-del-bg',
  'ctx-messages',
  'ctx-mcp',
  'ctx-system-tools',
  'ctx-prompt',
  'ctx-neutral',
  'ctx-buffer',
  'ctx-free',
  'shadow-popover',
  'window-close',
] as const

export type ColorToken = (typeof COLOR_TOKENS)[number]
export type ColorPalette = Record<ColorToken, string>
export type ThemeMode = 'dark' | 'light' | 'system'

export const DARK_PALETTE: ColorPalette = {
  'bg-canvas': '#1a1a1a',
  'bg-sidebar': '#1c1c1c',
  'bg-pane': '#1c1c1c',
  'bg-raised': '#2a2a2a',
  'bg-hover': '#242424',
  'bg-selected': '#2d2d2d',
  'bg-popover': '#222222',
  'bg-inline-code': '#2a2a2a',
  scrim: 'rgb(0 0 0 / 0.5)',
  'border-subtle': '#2b2b2b',
  'border-default': '#383838',
  'border-strong': '#4a4a4a',
  'text-primary': '#ececec',
  'text-secondary': '#a6a6a6',
  'text-tertiary': '#7d7d7d',
  'accent-focus': '#3b82f6',
  'accent-mode': '#7b8cff',
  brand: '#d97757',
  'diff-add': '#4cc46a',
  'diff-del': '#f26d6d',
  'diff-add-bg': 'rgb(46 160 67 / 0.18)',
  'diff-del-bg': 'rgb(248 81 73 / 0.2)',
  'ctx-messages': '#3b82f6',
  'ctx-mcp': '#f2711c',
  'ctx-system-tools': '#16a394',
  'ctx-prompt': '#e0a21b',
  'ctx-neutral': '#8a8a8a',
  'ctx-buffer': '#5a5a5a',
  'ctx-free': '#303030',
  'shadow-popover': '0 8px 32px rgb(0 0 0 / 0.45)',
  'window-close': '#e81123',
}

export const LIGHT_PALETTE: ColorPalette = {
  'bg-canvas': '#faf9f5',
  'bg-sidebar': '#f4f3ee',
  'bg-pane': '#faf9f5',
  'bg-raised': '#ffffff',
  'bg-hover': '#efede6',
  'bg-selected': '#e8e6dc',
  'bg-popover': '#ffffff',
  'bg-inline-code': '#efede6',
  scrim: 'rgb(20 20 19 / 0.35)',
  'border-subtle': '#ece9df',
  'border-default': '#ddd9cc',
  'border-strong': '#c4bfae',
  'text-primary': '#141413',
  'text-secondary': '#5e5d59',
  'text-tertiary': '#87867f',
  'accent-focus': '#2563eb',
  'accent-mode': '#5a6bd8',
  brand: '#d97757',
  'diff-add': '#1a7f37',
  'diff-del': '#cf222e',
  'diff-add-bg': 'rgb(46 160 67 / 0.14)',
  'diff-del-bg': 'rgb(248 81 73 / 0.14)',
  'ctx-messages': '#2563eb',
  'ctx-mcp': '#c2410c',
  'ctx-system-tools': '#0f766e',
  'ctx-prompt': '#b45309',
  'ctx-neutral': '#6b6b6b',
  'ctx-buffer': '#a8a8a8',
  'ctx-free': '#e5e2d8',
  'shadow-popover': '0 8px 28px rgb(20 20 19 / 0.14)',
  'window-close': '#e81123',
}

export interface ThemeConfig {
  mode: ThemeMode
  uiFont: string
  proseFont: string
  monoFont: string
  uiSize: number
  proseSize: number
  codeSize: number
  density: number
  radius: number
  titlebarHeight: number
  sidebarWidth: number
  composerMaxWidth: number
  composerMaxHeight: number
  chatMinWidth: number
  colorsDark: ColorPalette
  colorsLight: ColorPalette
}

export const DEFAULT_THEME: ThemeConfig = {
  mode: 'dark',
  uiFont: 'Inter Variable',
  proseFont: 'Source Serif 4 Variable',
  monoFont: 'JetBrains Mono',
  uiSize: 14,
  proseSize: 15,
  codeSize: 13,
  density: 1,
  radius: 8,
  titlebarHeight: 36,
  sidebarWidth: 272,
  composerMaxWidth: 960,
  composerMaxHeight: 240,
  chatMinWidth: 420,
  colorsDark: DARK_PALETTE,
  colorsLight: LIGHT_PALETTE,
}

const CJK_UI_FALLBACK =
  "'Microsoft YaHei UI', 'Microsoft YaHei', 'PingFang SC', 'Noto Sans SC'"
const UI_FALLBACK = `'Segoe UI Variable', 'Segoe UI', ${CJK_UI_FALLBACK}, system-ui, sans-serif`
const PROSE_FALLBACK = `${CJK_UI_FALLBACK}, 'Noto Serif SC', 'Songti SC', SimSun, serif`
const MONO_FALLBACK =
  "'Cascadia Code', 'Cascadia Mono', Consolas, 'Microsoft YaHei UI', monospace"

function family(name: string, fallback: string): string {
  const trimmed = name.trim()
  if (!trimmed) return fallback
  if (trimmed.includes(',')) return `${trimmed}, ${fallback}`
  const quoted = `'${trimmed.replace(/\\/g, '\\\\').replace(/'/g, "\\'")}'`
  return `${quoted}, ${fallback}`
}

export function resolvedMode(mode: ThemeMode): 'dark' | 'light' {
  if (mode !== 'system') return mode
  if (typeof window === 'undefined') return 'dark'
  return window.matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light'
}

export function activePalette(config: ThemeConfig): ColorPalette {
  return resolvedMode(config.mode) === 'dark' ? config.colorsDark : config.colorsLight
}

export function applyTheme(config: ThemeConfig) {
  if (typeof document === 'undefined') return
  const root = document.documentElement
  const mode = resolvedMode(config.mode)
  root.dataset.theme = mode
  const palette = mode === 'dark' ? config.colorsDark : config.colorsLight
  for (const token of COLOR_TOKENS) {
    root.style.setProperty(`--${token}`, palette[token])
  }
  root.style.setProperty('--font-ui', family(config.uiFont, UI_FALLBACK))
  root.style.setProperty(
    '--font-prose',
    family(
      config.proseFont,
      `Georgia, 'Times New Roman', ${family(config.uiFont, PROSE_FALLBACK)}`,
    ),
  )
  root.style.setProperty('--font-mono', family(config.monoFont, MONO_FALLBACK))
  root.style.setProperty('--text-base', `${config.uiSize}px`)
  root.style.setProperty('--text-sm', `${config.uiSize - 1}px`)
  root.style.setProperty('--text-xs', `${Math.max(9, config.uiSize - 3)}px`)
  root.style.setProperty('--text-lg', `${config.uiSize + 1}px`)
  root.style.setProperty('--text-xl', `${config.uiSize + 3}px`)
  root.style.setProperty('--ui-leading', `${Math.round(config.uiSize * 1.43)}px`)
  root.style.setProperty('--prose-size', `${config.proseSize}px`)
  root.style.setProperty('--prose-leading', `${Math.round(config.proseSize * 1.47)}px`)
  root.style.setProperty('--code-size', `${config.codeSize}px`)
  root.style.setProperty('--code-leading', `${Math.round(config.codeSize * 1.38)}px`)
  root.style.setProperty('--density', String(config.density))
  root.style.setProperty('--r-md', `${config.radius}px`)
  root.style.setProperty('--r-xs', `${Math.max(2, config.radius - 4)}px`)
  root.style.setProperty('--r-sm', `${Math.max(2, config.radius - 2)}px`)
  root.style.setProperty('--r-lg', `${config.radius + 4}px`)
  root.style.setProperty('--r-xl', `${config.radius + 8}px`)
  root.style.setProperty('--titlebar-h', `${config.titlebarHeight}px`)
  root.style.setProperty('--sidebar-w', `${config.sidebarWidth}px`)
  root.style.setProperty('--composer-max', `${config.composerMaxWidth}px`)
  root.style.setProperty('--composer-max-h', `${config.composerMaxHeight}px`)
  root.style.setProperty('--chat-min', `${config.chatMinWidth}px`)
}

interface ThemeState {
  config: ThemeConfig
  update: (patch: Partial<ThemeConfig>) => void
  setColor: (token: ColorToken, value: string, mode?: 'dark' | 'light') => void
  resetColors: () => void
  resetAll: () => void
  exportTheme: () => string
  importTheme: (json: string) => boolean
}

function mergeConfig(saved: Partial<ThemeConfig> | undefined): ThemeConfig {
  if (!saved) return DEFAULT_THEME
  return {
    ...DEFAULT_THEME,
    ...saved,
    colorsDark: { ...DARK_PALETTE, ...(saved.colorsDark ?? {}) },
    colorsLight: { ...LIGHT_PALETTE, ...(saved.colorsLight ?? {}) },
  }
}

export const useThemeStore = create<ThemeState>()(
  persist(
    (set, get) => ({
      config: DEFAULT_THEME,
      update: (patch) => {
        const config = { ...get().config, ...patch }
        applyTheme(config)
        set({ config })
      },
      setColor: (token, value, mode) => {
        const config = get().config
        const target = mode ?? resolvedMode(config.mode)
        const colorsDark = target === 'dark' ? { ...config.colorsDark, [token]: value } : config.colorsDark
        const colorsLight =
          target === 'light' ? { ...config.colorsLight, [token]: value } : config.colorsLight
        const next = { ...config, colorsDark, colorsLight }
        applyTheme(next)
        set({ config: next })
      },
      resetColors: () => {
        const config = { ...get().config, colorsDark: DARK_PALETTE, colorsLight: LIGHT_PALETTE }
        applyTheme(config)
        set({ config })
      },
      resetAll: () => {
        applyTheme(DEFAULT_THEME)
        set({ config: DEFAULT_THEME })
      },
      exportTheme: () => JSON.stringify(get().config, null, 2),
      importTheme: (json) => {
        try {
          const parsed = JSON.parse(json) as Partial<ThemeConfig>
          const config = mergeConfig(parsed)
          applyTheme(config)
          set({ config })
          return true
        } catch {
          return false
        }
      },
    }),
    {
      name: 'aox.theme.v1',
      version: 1,
      merge: (persisted, current) => ({
        ...current,
        config: mergeConfig((persisted as { config?: Partial<ThemeConfig> } | undefined)?.config),
      }),
      partialize: (state) => ({ config: state.config }),
    },
  ),
)

if (typeof window !== 'undefined') {
  applyTheme(useThemeStore.getState().config)
  window.matchMedia('(prefers-color-scheme: dark)').addEventListener('change', () => {
    const config = useThemeStore.getState().config
    if (config.mode === 'system') applyTheme(config)
  })
}

export const DENSITY_PRESETS = [
  { id: 'compact', label: tr('Compact'), value: 0.88 },
  { id: 'default', label: tr('Default density'), value: 1 },
  { id: 'comfortable', label: tr('Comfortable'), value: 1.14 },
] as const
