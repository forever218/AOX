import { useEffect, useState } from 'react'
import {
  ArrowLeft,
  ArrowRight,
  ExternalLink,
  Globe,
  MoreHorizontal,
  MousePointer2,
  RotateCw,
} from 'lucide-react'
import { backend } from '../../backend'
import type { DevServerView } from '../../backend/types'
import { Button, IconButton } from '../../components/ui/Button'
import { Input } from '../../components/ui/Controls'
import { t, tr } from '../../i18n'

function normalizeUrl(raw: string): string | null {
  const value = raw.trim()
  if (!value) return null
  if (/^https?:\/\//i.test(value)) return value
  if (/^(localhost|127\.0\.0\.1|\[::1\])(?=[:/]|$)/i.test(value)) return `http://${value}`
  if (/^\d{2,5}(?=[/?#]|$)/.test(value)) return `http://localhost:${value}`
  if (/^[\w.-]+\.[a-z]{2,}(?=[/:?#]|$)/i.test(value)) return `https://${value}`
  return null
}

function isEmbeddable(url: string): boolean {
  try {
    const parsed = new URL(url)
    return (
      parsed.protocol === 'http:' || parsed.protocol === 'https:'
    ) && ['localhost', '127.0.0.1', '[::1]', '::1'].includes(parsed.hostname)
  } catch {
    return false
  }
}

export function BrowserPane() {
  const [history, setHistory] = useState<string[]>([])
  const [index, setIndex] = useState(-1)
  const [draft, setDraft] = useState('')
  const [frameKey, setFrameKey] = useState(0)
  const [loading, setLoading] = useState(false)
  const [servers, setServers] = useState<DevServerView[]>([])
  const [probing, setProbing] = useState(false)
  const [error, setError] = useState<string | null>(null)

  const current = index >= 0 ? history[index] : ''
  const canBack = index > 0
  const canForward = index >= 0 && index < history.length - 1
  const embeddable = current ? isEmbeddable(current) : false

  const probe = async () => {
    setProbing(true)
    try {
      setServers(await backend.detectDevServers())
    } catch {
      setServers([])
    } finally {
      setProbing(false)
    }
  }

  useEffect(() => {
    void probe()
  }, [])

  const navigate = (raw: string) => {
    const url = normalizeUrl(raw)
    if (!url) {
      setError(tr("Enter a URL such as localhost:5173 or https://example.com."))
      return
    }
    setError(null)
    setLoading(true)
    setDraft(url)
    if (url === current) {
      setFrameKey((value) => value + 1)
      return
    }
    const next = history.slice(0, index + 1)
    next.push(url)
    setHistory(next)
    setIndex(next.length - 1)
    setFrameKey((value) => value + 1)
  }

  const go = (delta: number) => {
    const nextIndex = index + delta
    if (nextIndex < 0 || nextIndex >= history.length) return
    setIndex(nextIndex)
    setDraft(history[nextIndex])
    setLoading(true)
    setFrameKey((value) => value + 1)
  }

  const openExternal = async (url: string) => {
    try {
      await backend.openExternal(url)
    } catch (cause) {
      setError(String(cause))
    }
  }

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex h-[var(--toolbar-h)] shrink-0 items-center gap-[calc(var(--space)*0.5)] border-b border-subtle px-[var(--gap-1)]">
        <IconButton label={t.back} tooltip={t.back} disabled={!canBack} onClick={() => go(-1)}>
          <ArrowLeft size={15} />
        </IconButton>
        <IconButton
          label={t.forward}
          tooltip={t.forward}
          disabled={!canForward}
          onClick={() => go(1)}
        >
          <ArrowRight size={15} />
        </IconButton>
        <IconButton
          label={tr("Reload")}
          tooltip={tr("Reload")}
          disabled={!current}
          onClick={() => {
            setLoading(true)
            setFrameKey((value) => value + 1)
          }}
        >
          <RotateCw size={14} />
        </IconButton>
        <IconButton label={tr("Pick element")} tooltip={tr("Element picking is not supported")} disabled>
          <MousePointer2 size={14} />
        </IconButton>
        <form
          className="flex min-w-0 flex-1 items-center gap-[var(--gap-1)] px-[var(--gap-1)]"
          onSubmit={(event) => {
            event.preventDefault()
            navigate(draft)
          }}
        >
          <Globe size={14} className="shrink-0 text-tertiary" />
          <Input
            value={draft}
            onChange={(event) => setDraft(event.target.value)}
            placeholder={tr("localhost:5173 or https://…")}
            aria-label={tr("Address")}
            className="h-[calc(var(--space)*7)] min-w-0 flex-1"
          />
        </form>
        <IconButton
          label={tr("Open in system browser")}
          tooltip={tr("Open in system browser")}
          disabled={!current}
          onClick={() => current && void openExternal(current)}
        >
          <ExternalLink size={15} />
        </IconButton>
        <IconButton label={t.more} tooltip={t.more} disabled>
          <MoreHorizontal size={15} />
        </IconButton>
      </div>

      {error ? (
        <div className="border-b border-subtle px-[var(--gap-2)] py-[var(--gap-1)] text-xs-ui text-[var(--diff-del)]">
          {error}
        </div>
      ) : null}

      <div className="relative min-h-0 flex-1">
        {current && embeddable ? (
          <>
            <iframe
              key={frameKey}
              title={current}
              src={current}
              onLoad={() => setLoading(false)}
              className="h-full min-h-0 w-full border-0 bg-white"
            />
            {loading ? (
              <div className="pointer-events-none absolute inset-x-0 top-0 h-[2px] animate-pulse bg-[var(--accent-focus)]" />
            ) : null}
          </>
        ) : current ? (
          <div className="flex h-full flex-col items-center justify-center gap-[var(--gap-2)] px-[var(--gap-block)] text-center">
            <Globe size={32} className="text-tertiary" />
            <div className="text-lg-ui font-medium text-primary">{tr("Open in the system browser")}</div>
            <p className="max-w-[calc(var(--space)*80)] text-sm-ui leading-[1.45] text-secondary">
              {tr(
                'External sites cannot be embedded in the AOX pane. Local development servers on localhost are embedded directly.',
              )}
            </p>
            <div className="flex items-center gap-[var(--gap-1)]">
              <Button size="sm" onClick={() => void openExternal(current)}>
                <ExternalLink size={13} /> {tr("Open external")}
              </Button>
            </div>
            <span className="max-w-[calc(var(--space)*90)] break-all text-xs-ui text-tertiary">
              {current}
            </span>
          </div>
        ) : (
          <div className="flex h-full flex-col items-center justify-center gap-[var(--gap-2)] px-[var(--gap-block)] text-center">
            <Globe size={32} className="text-tertiary" />
            <div className="text-lg-ui font-medium text-primary">{t.browseWithAox}</div>
            <p className="max-w-[calc(var(--space)*70)] text-sm-ui leading-[1.45] text-secondary">
              {tr(
                'Enter a local dev server URL. Pages served from localhost are embedded here; everything else opens in your system browser.',
              )}
            </p>
            <div className="mt-[var(--gap-1)] w-full max-w-[calc(var(--space)*105)]">
              <div className="mb-[var(--gap-1)] flex items-center justify-between text-xs-ui text-tertiary">
                <span>{probing ? tr('Scanning local ports…') : tr("Detected dev servers")}</span>
                <button
                  type="button"
                  className="text-[var(--accent-focus)] hover:underline"
                  onClick={() => void probe()}
                >
                  {tr("Rescan")}
                </button>
              </div>
              {servers.length === 0 ? (
                <div className="rounded-[var(--r-sm)] border border-subtle px-[var(--gap-2)] py-[var(--gap-2)] text-xs-ui text-tertiary">
                  {tr("No local server answered on the common ports.")}
                </div>
              ) : (
                <div className="flex flex-col gap-[var(--gap-1)]">
                  {servers.map((server) => (
                    <button
                      key={server.port}
                      type="button"
                      onClick={() => navigate(server.url)}
                      className="flex items-center justify-between rounded-[var(--r-sm)] border border-subtle px-[var(--gap-2)] py-[var(--gap-1)] text-left text-sm-ui text-secondary hover:bg-hover hover:text-primary"
                    >
                      <span>{server.url}</span>
                      <span className="text-xs-ui text-tertiary">{server.label}</span>
                    </button>
                  ))}
                </div>
              )}
            </div>
          </div>
        )}
      </div>
    </div>
  )
}
