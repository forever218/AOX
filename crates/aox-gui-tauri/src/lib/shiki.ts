import { createHighlighter, type Highlighter } from 'shiki'

export const CODE_THEMES = [
  'github-dark',
  'github-light',
  'vitesse-dark',
  'vitesse-light',
  'min-dark',
  'min-light',
  'one-dark-pro',
  'one-light',
]

export const CODE_LANGS = [
  'typescript',
  'tsx',
  'javascript',
  'jsx',
  'json',
  'rust',
  'bash',
  'shell',
  'diff',
  'markdown',
  'toml',
  'yaml',
  'powershell',
  'text',
  'python',
  'html',
  'css',
  'go',
]

export const LANG_ALIASES: Record<string, string> = {
  ts: 'typescript',
  mts: 'typescript',
  cts: 'typescript',
  js: 'javascript',
  mjs: 'javascript',
  cjs: 'javascript',
  rs: 'rust',
  sh: 'bash',
  zsh: 'bash',
  ps1: 'powershell',
  pwsh: 'powershell',
  md: 'markdown',
  jsonl: 'json',
  yml: 'yaml',
  htm: 'html',
  scss: 'css',
  less: 'css',
  txt: 'text',
  log: 'text',
  lock: 'text',
  gitignore: 'text',
  dockerfile: 'text',
}

export function languageForFile(name: string): string {
  const base = name.toLowerCase()
  if (base === 'dockerfile' || base === 'makefile') return 'text'
  const extension = base.includes('.') ? (base.split('.').pop() ?? '') : ''
  const language = LANG_ALIASES[extension] ?? extension
  return CODE_LANGS.includes(language) ? language : 'text'
}

export function isDarkTheme(theme: string): boolean {
  return /dark|night|pro/.test(theme) && !/light/.test(theme)
}

let highlighterPromise: Promise<Highlighter> | null = null

export function highlighter(): Promise<Highlighter> {
  highlighterPromise ??= createHighlighter({ themes: CODE_THEMES, langs: CODE_LANGS })
  return highlighterPromise
}

export const PREVIEW_CODE = `export function greet(name: string) {
  const greeting = \`Hello, \${name}!\`
  return greeting
}
`

export async function highlightPreview(
  theme: string,
): Promise<{ html: string; background: string }> {
  const instance = await highlighter()
  const selected = CODE_THEMES.includes(theme) ? theme : 'github-dark'
  const html = await instance.codeToHtml(PREVIEW_CODE, {
    lang: 'typescript',
    theme: selected,
  })
  const themeObject = instance.getTheme(selected)
  return { html, background: themeObject.bg ?? 'var(--bg-pane)' }
}
