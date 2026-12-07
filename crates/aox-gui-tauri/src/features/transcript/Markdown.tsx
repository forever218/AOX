import { createElement, useEffect, useState, type ComponentProps } from 'react'
import ReactMarkdown, { type ExtraProps } from 'react-markdown'
import remarkGfm from 'remark-gfm'
import { Check, Copy } from 'lucide-react'
import { cn } from '../../lib/cn'
import { useCopy } from '../../lib/useCopy'
import { usePrefsStore } from '../../stores/prefsStore'
import { resolvedMode, useThemeStore } from '../../core/theme'
import { CODE_LANGS, CODE_THEMES, LANG_ALIASES, highlighter } from '../../lib/shiki'
import { tr } from '../../i18n'

export function CodeBlock({ code, lang }: { code: string; lang: string }) {
  const normalized = LANG_ALIASES[lang] ?? lang
  const mode = resolvedMode(useThemeStore((state) => state.config.mode))
  const theme = usePrefsStore((state) =>
    mode === 'dark' ? state.codeThemeDark : state.codeThemeLight,
  )
  const [html, setHtml] = useState<string | null>(null)
  const { copied, copy } = useCopy()

  useEffect(() => {
    let cancelled = false
    const language = CODE_LANGS.includes(normalized) ? normalized : 'text'
    const selected = CODE_THEMES.includes(theme) ? theme : 'github-dark'
    highlighter()
      .then((instance) => instance.codeToHtml(code, { lang: language, theme: selected }))
      .then((value) => !cancelled && setHtml(value))
      .catch(() => !cancelled && setHtml(null))
    return () => {
      cancelled = true
    }
  }, [code, normalized, theme])

  return (
    <div className="overflow-hidden rounded-[var(--r-md)] border border-subtle bg-pane">
      <div className="flex h-[calc(var(--toolbar-h)-6px)] items-center justify-between border-b border-subtle px-[var(--gap-2)]">
        <span className="text-xs-ui uppercase tracking-[0.04em] text-tertiary">
          {lang || 'text'}
        </span>
        <button
          type="button"
          onClick={() => void copy(code)}
          className="flex h-[calc(var(--icon-btn)-6px)] items-center gap-[var(--gap-1)] rounded-[var(--r-sm)] px-[var(--gap-1)] text-xs-ui text-secondary hover:bg-hover hover:text-primary"
        >
          {copied ? <Check size={13} /> : <Copy size={13} />}
          {copied ? tr("Copied") : tr("Copy")}
        </button>
      </div>
      {html ? (
        <div dangerouslySetInnerHTML={{ __html: html }} />
      ) : (
        <pre className="text-code overflow-x-auto px-[var(--gap-3)] py-[var(--gap-2)] text-primary">
          <code>{code}</code>
        </pre>
      )}
    </div>
  )
}

function headingWithIds(level: 1 | 2 | 3 | 4 | 5 | 6, ids: Record<number, string>) {
  return function Heading({ node, children, ...rest }: ComponentProps<'h1'> & ExtraProps) {
    const start = node?.position?.start
    const id = start ? ids[start.line] : undefined
    return createElement(`h${level}`, { ...rest, id }, children)
  }
}

export function Markdown({
  text,
  className,
  streaming,
  headingIds,
}: {
  text: string
  className?: string
  streaming?: boolean
  headingIds?: Record<number, string>
}) {
  return (
    <div className={cn('prose-aox selectable', className)}>
      <ReactMarkdown
        remarkPlugins={[remarkGfm]}
        components={{
          ...(headingIds
            ? {
                h1: headingWithIds(1, headingIds),
                h2: headingWithIds(2, headingIds),
                h3: headingWithIds(3, headingIds),
                h4: headingWithIds(4, headingIds),
                h5: headingWithIds(5, headingIds),
                h6: headingWithIds(6, headingIds),
              }
            : {}),
          pre: ({ children }) => <>{children}</>,
          code: ({ className: codeClass, children }) => {
            const match = /language-([\w-]+)/.exec(codeClass ?? '')
            const value = String(children).replace(/\n$/, '')
            if (match || value.includes('\n')) {
              return <CodeBlock code={value} lang={match?.[1] ?? 'text'} />
            }
            return (
              <code className={value.length <= 24 ? 'inline-code-short' : undefined}>
                {children}
              </code>
            )
          },
          a: ({ href, children }) => (
            <a href={href} target="_blank" rel="noreferrer">
              {children}
            </a>
          ),
        }}
      >
        {text}
      </ReactMarkdown>
      {streaming ? (
        <span
          aria-hidden
          className="ml-[calc(var(--space)*0.5)] inline-block h-[1em] w-[calc(var(--space)*0.5)] translate-y-[calc(var(--space)*0.5)] bg-[var(--text-secondary)]"
          style={{ animation: 'pulse-dot 1s ease-in-out infinite' }}
        />
      ) : null}
    </div>
  )
}
