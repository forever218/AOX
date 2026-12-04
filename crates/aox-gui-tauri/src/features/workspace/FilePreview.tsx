import { useEffect, useMemo, useState } from 'react'
import {
  AlertTriangle,
  Check,
  Copy,
  FileText,
  Image as ImageIcon,
  Loader2,
  Music,
  RefreshCw,
  Video,
} from 'lucide-react'
import type { FilePreview } from '../../backend/types'
import { Button, IconButton } from '../../components/ui/Button'
import { usePrefsStore } from '../../stores/prefsStore'
import { resolvedMode, useThemeStore } from '../../core/theme'
import { CODE_THEMES, highlighter, languageForFile } from '../../lib/shiki'
import { formatBytes } from '../../lib/text'
import { useCopy } from '../../lib/useCopy'
import { t } from '../../i18n/en'

const SHIKI_LIMIT = 50_000
const PLAIN_LINE_LIMIT = 4_000
const MAX_LINE_LENGTH = 4_000

function useMediaSource(preview: FilePreview | null): {
  source: string
  decoding: boolean
} {
  const [state, setState] = useState({ source: '', decoding: false })
  useEffect(() => {
    if (!preview?.base64) {
      setState({ source: '', decoding: false })
      return
    }
    let url = ''
    setState({ source: '', decoding: true })
    try {
      const binary = window.atob(preview.base64)
      const bytes = new Uint8Array(binary.length)
      for (let index = 0; index < binary.length; index += 1) {
        bytes[index] = binary.charCodeAt(index)
      }
      url = URL.createObjectURL(new Blob([bytes], { type: preview.mime }))
      setState({ source: url, decoding: false })
    } catch {
      setState({ source: '', decoding: false })
    }
    return () => {
      if (url) URL.revokeObjectURL(url)
    }
  }, [preview])
  return state
}

function PlainCode({ text }: { text: string }) {
  const lines = useMemo(() => text.split('\n'), [text])
  const shown = lines.slice(0, PLAIN_LINE_LIMIT)
  return (
    <div className="code-preview file-code file-plain-code" data-ui="file-preview-code">
      <pre className="text-code m-0 whitespace-pre p-0 text-primary">
        {shown.map((line, index) => (
          <span key={index} className="line">
            {line || ' '}
          </span>
        ))}
      </pre>
      {lines.length > PLAIN_LINE_LIMIT ? (
        <div className="sticky bottom-0 border-t border-subtle bg-[var(--bg-popover)] px-[var(--gap-3)] py-[var(--gap-1)] text-xs-ui text-tertiary">
          {t.previewLineLimit(PLAIN_LINE_LIMIT)}
        </div>
      ) : null}
    </div>
  )
}

function PreviewIcon({ kind }: { kind: FilePreview['kind'] }) {
  if (kind === 'image') return <ImageIcon size={15} />
  if (kind === 'audio') return <Music size={15} />
  if (kind === 'video') return <Video size={15} />
  return <FileText size={15} />
}

function MediaFailure({ onRetry }: { onRetry: () => void }) {
  return (
    <div className="flex min-h-0 flex-1 flex-col items-center justify-center gap-[var(--gap-2)] px-[var(--gap-3)] text-center">
      <AlertTriangle size={24} className="text-[var(--diff-del)]" />
      <div className="text-sm-ui text-secondary">{t.previewFailed}</div>
      <Button size="sm" variant="ghost" onClick={onRetry}>
        <RefreshCw size={13} /> {t.previewRetry}
      </Button>
    </div>
  )
}

function EmptyState({ title, hint }: { title: string; hint: string }) {
  return (
    <div className="flex min-h-0 flex-1 flex-col items-center justify-center gap-[var(--gap-2)] px-[var(--gap-3)] text-center">
      <FileText size={28} className="text-tertiary" />
      <div className="text-sm-ui text-secondary">{title}</div>
      <div className="text-xs-ui text-tertiary">{hint}</div>
    </div>
  )
}

export function FilePreviewPanel({
  preview,
  loading,
  error,
  selectedPath,
  onRetry,
}: {
  preview: FilePreview | null
  loading: boolean
  error: string | null
  selectedPath: string | null
  onRetry: () => void
}) {
  const mode = resolvedMode(useThemeStore((state) => state.config.mode))
  const theme = usePrefsStore((state) =>
    mode === 'dark' ? state.codeThemeDark : state.codeThemeLight,
  )
  const [html, setHtml] = useState<string | null>(null)
  const [highlightError, setHighlightError] = useState(false)
  const [mediaError, setMediaError] = useState(false)
  const { copied, copy } = useCopy()
  const { source, decoding: mediaDecoding } = useMediaSource(preview)

  const selectedName =
    preview?.name ?? selectedPath?.split(/[\\/]/).filter(Boolean).pop() ?? ''
  const language = preview?.kind === 'text' ? languageForFile(preview.name) : ''
  const textStats = useMemo(() => {
    const text = preview?.text
    if (text == null) return { lines: 0, longest: 0 }
    const lines = text.split('\n')
    let longest = 0
    for (const line of lines) longest = Math.max(longest, line.length)
    return { lines: lines.length, longest }
  }, [preview?.text])
  const lineCount = textStats.lines
  const tooLargeForShiki =
    (preview?.text?.length ?? 0) > SHIKI_LIMIT ||
    textStats.lines > PLAIN_LINE_LIMIT ||
    textStats.longest > MAX_LINE_LENGTH

  useEffect(() => {
    setMediaError(false)
  }, [preview])

  useEffect(() => {
    if (
      !preview ||
      preview.kind !== 'text' ||
      preview.text == null ||
      preview.text.length > SHIKI_LIMIT
    ) {
      setHtml(null)
      setHighlightError(false)
      return
    }
    let cancelled = false
    setHtml(null)
    setHighlightError(false)
    const selected = CODE_THEMES.includes(theme) ? theme : 'github-dark'
    highlighter()
      .then((instance) =>
        instance.codeToHtml(preview.text ?? '', {
          lang: language || 'text',
          theme: selected,
        }),
      )
      .then((value) => !cancelled && setHtml(value))
      .catch(() => !cancelled && setHighlightError(true))
    return () => {
      cancelled = true
    }
  }, [preview, theme, language])

  return (
    <div className="file-preview flex h-full min-h-0 flex-col bg-pane" data-ui="file-preview">
      {selectedPath ? (
        <div className="flex h-[var(--toolbar-h)] shrink-0 items-center gap-[var(--gap-1)] border-b border-subtle px-[var(--gap-2)]">
          <span className="shrink-0 text-tertiary">
            <PreviewIcon kind={preview?.kind ?? 'text'} />
          </span>
          <span
            className="min-w-0 flex-1 truncate text-sm-ui text-primary"
            title={preview?.path ?? selectedPath}
          >
            {selectedName}
          </span>
          {language ? (
            <span className="preview-meta shrink-0 rounded-[var(--r-xs)] bg-selected px-[var(--gap-1)] font-mono text-xs-ui text-secondary">
              {language}
            </span>
          ) : null}
          {preview?.kind === 'text' ? (
            <span className="preview-meta shrink-0 text-xs-ui text-tertiary">
              {t.linesCount(lineCount)}
            </span>
          ) : null}
          {preview ? (
            <span className="preview-meta shrink-0 text-xs-ui text-tertiary">
              {formatBytes(preview.size)}
            </span>
          ) : null}
          {preview?.kind === 'text' && preview.text ? (
            <IconButton
              label={t.copy}
              tooltip={copied ? t.copied : t.copy}
              onClick={() => void copy(preview.text ?? '')}
              className="preview-copy"
            >
              {copied ? <Check size={14} /> : <Copy size={14} />}
            </IconButton>
          ) : null}
          <IconButton
            label={t.refresh}
            tooltip={t.refresh}
            onClick={onRetry}
            disabled={loading}
            className="preview-refresh"
          >
            <RefreshCw size={14} className={loading ? 'animate-spin' : undefined} />
          </IconButton>
        </div>
      ) : null}

      <div className="flex min-h-0 flex-1 flex-col">
        {loading || mediaDecoding ? (
          <div className="flex min-h-0 flex-1 items-center justify-center gap-[var(--gap-2)] text-sm-ui text-tertiary">
            <Loader2 size={16} className="animate-spin" />
            {t.previewLoading}
          </div>
        ) : error ? (
          <div className="flex min-h-0 flex-1 flex-col items-center justify-center gap-[var(--gap-2)] px-[var(--gap-3)] text-center">
            <AlertTriangle size={24} className="text-[var(--diff-del)]" />
            <div className="text-sm-ui text-secondary">{t.previewFailed}</div>
            <div className="max-w-full break-words text-xs-ui text-tertiary">{error}</div>
            <Button size="sm" variant="ghost" onClick={onRetry}>
              <RefreshCw size={13} /> {t.previewRetry}
            </Button>
          </div>
        ) : !selectedPath ? (
          <EmptyState title={t.filePreviewEmpty} hint={t.filePreviewHint} />
        ) : !preview ? (
          <EmptyState title={t.previewUnavailable} hint={t.filePreviewHint} />
        ) : preview.kind === 'text' ? (
          <div key={preview.path} className="scrollbar-visible relative min-h-0 flex-1 overflow-auto">
            {html && !tooLargeForShiki ? (
              <div
                className="code-preview file-code"
                data-ui="file-preview-code"
                dangerouslySetInnerHTML={{ __html: html }}
              />
            ) : (
              <PlainCode text={preview.text ?? ''} />
            )}
            {tooLargeForShiki ? (
              <div className="px-[var(--gap-3)] py-[var(--gap-1)] text-xs-ui text-tertiary">
                {t.previewPlainNote}
              </div>
            ) : null}
            {highlightError ? (
              <div className="px-[var(--gap-3)] py-[var(--gap-1)] text-xs-ui text-tertiary">
                Syntax highlighting is unavailable; showing plain text.
              </div>
            ) : null}
            {preview.truncated ? (
              <div className="sticky bottom-0 border-t border-subtle bg-[var(--bg-popover)] px-[var(--gap-3)] py-[var(--gap-1)] text-xs-ui text-tertiary">
                {t.previewTruncated}
              </div>
            ) : null}
          </div>
        ) : preview.kind === 'image' ? (
          source && !mediaError ? (
            <div className="scrollbar-visible flex min-h-0 flex-1 items-center justify-center overflow-auto bg-canvas p-[var(--gap-3)]">
              <img
                src={source}
                alt={preview.name}
                className="max-h-full max-w-full object-contain"
                data-ui="file-preview-image"
                onError={() => setMediaError(true)}
              />
            </div>
          ) : mediaError ? (
            <MediaFailure onRetry={onRetry} />
          ) : (
            <EmptyState title={preview.name} hint={t.previewBinary} />
          )
        ) : preview.kind === 'audio' ? (
          source && !mediaError ? (
            <div className="flex min-h-0 flex-1 flex-col items-center justify-center gap-[var(--gap-3)] p-[var(--gap-3)] text-center">
              <Music size={30} className="text-tertiary" />
              <div className="max-w-full truncate text-sm-ui text-primary">{preview.name}</div>
              <audio
                controls
                src={source}
                onError={() => setMediaError(true)}
                className="w-full max-w-[calc(var(--space)*105)]"
              />
            </div>
          ) : mediaError ? (
            <MediaFailure onRetry={onRetry} />
          ) : (
            <EmptyState title={preview.name} hint={t.previewBinary} />
          )
        ) : preview.kind === 'video' ? (
          source && !mediaError ? (
            <div className="flex min-h-0 flex-1 items-center justify-center overflow-hidden bg-canvas p-[var(--gap-2)]">
              <video
                controls
                playsInline
                src={source}
                onError={() => setMediaError(true)}
                className="max-h-full max-w-full bg-canvas"
              />
            </div>
          ) : mediaError ? (
            <MediaFailure onRetry={onRetry} />
          ) : (
            <EmptyState title={preview.name} hint={t.previewBinary} />
          )
        ) : preview.kind === 'pdf' ? (
          source && !mediaError ? (
            <iframe
              title={preview.name}
              src={source}
              onError={() => setMediaError(true)}
              className="h-full min-h-0 w-full border-0 bg-canvas"
            />
          ) : mediaError ? (
            <MediaFailure onRetry={onRetry} />
          ) : (
            <EmptyState title={preview.name} hint={t.previewBinary} />
          )
        ) : preview.kind === 'too_large' ? (
          <EmptyState title={preview.name} hint={t.previewTooLarge} />
        ) : (
          <EmptyState
            title={preview.name}
            hint={`${formatBytes(preview.size)} · ${t.previewBinary}`}
          />
        )}
      </div>
    </div>
  )
}
