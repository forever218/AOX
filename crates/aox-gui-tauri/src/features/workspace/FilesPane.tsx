import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import {
  ChevronDown,
  ChevronRight,
  FileCode2,
  FileJson,
  FileText,
  Folder,
  FolderOpen,
  Image as ImageIcon,
  List,
  MoreHorizontal,
  Music,
  Search,
  Trees,
  Video,
} from 'lucide-react'
import { backend } from '../../backend'
import type { FilePreview, FsEntry } from '../../backend/types'
import { IconButton } from '../../components/ui/Button'
import { Menu, MenuItem } from '../../components/ui/Overlay'
import { SplitPane } from '../../components/ui/SplitPane'
import { cn } from '../../lib/cn'
import { t, tr } from '../../i18n'
import { usePrefsStore } from '../../stores/prefsStore'
import { FilePreviewPanel } from './FilePreview'

function iconFor(entry: FsEntry, open: boolean) {
  if (entry.is_dir) {
    return open ? (
      <FolderOpen size={14} className="text-[var(--ctx-prompt)]" />
    ) : (
      <Folder size={14} className="text-[var(--ctx-prompt)]" />
    )
  }
  const extension = entry.name.split('.').pop()?.toLowerCase()
  if (['png', 'jpg', 'jpeg', 'gif', 'webp', 'bmp', 'ico', 'svg', 'avif'].includes(extension ?? '')) {
    return <ImageIcon size={14} className="text-[var(--accent-mode)]" />
  }
  if (['mp3', 'wav', 'ogg', 'm4a', 'flac', 'aac', 'opus'].includes(extension ?? '')) {
    return <Music size={14} className="text-[var(--accent-mode)]" />
  }
  if (['mp4', 'webm', 'mov', 'm4v', 'ogv'].includes(extension ?? '')) {
    return <Video size={14} className="text-[var(--accent-mode)]" />
  }
  if (extension === 'json' || extension === 'jsonl') {
    return <FileJson size={14} className="text-[var(--ctx-prompt)]" />
  }
  if (['rs', 'ts', 'tsx', 'js', 'jsx', 'py', 'go', 'toml'].includes(extension ?? '')) {
    return <FileCode2 size={14} className="text-[var(--accent-focus)]" />
  }
  return <FileText size={14} className="text-tertiary" />
}

export function FilesPane({ project }: { project: string }) {
  const [entries, setEntries] = useState<Record<string, FsEntry[]>>({})
  const [expanded, setExpanded] = useState<Set<string>>(() => new Set([project]))
  const [selected, setSelected] = useState<string | null>(null)
  const [filter, setFilter] = useState('')
  const [results, setResults] = useState<FsEntry[] | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [preview, setPreview] = useState<FilePreview | null>(null)
  const [previewLoading, setPreviewLoading] = useState(false)
  const [previewError, setPreviewError] = useState<string | null>(null)
  const [previewNonce, setPreviewNonce] = useState(0)
  const [view, setView] = useState<'tree' | 'list'>('tree')
  const [narrow, setNarrow] = useState(false)
  const loaded = useRef<Set<string>>(new Set())
  const searchSeq = useRef(0)
  const previewSeq = useRef(0)
  const rootRef = useRef<HTMLDivElement>(null)
  const savedSplit = usePrefsStore((state) => state.filesSplit)
  const setFilesSplit = usePrefsStore((state) => state.setFilesSplit)

  useEffect(() => {
    const element = rootRef.current
    if (!element) return
    const observer = new ResizeObserver(([entry]) => {
      setNarrow(entry.contentRect.width < 300)
    })
    observer.observe(element)
    return () => observer.disconnect()
  }, [])

  const load = useCallback(
    async (path: string) => {
      if (loaded.current.has(path)) return
      loaded.current.add(path)
      setError(null)
      try {
        const list = await backend.listDir(project, path)
        setEntries((current) => ({ ...current, [path]: list }))
        setError(null)
      } catch (reason) {
        loaded.current.delete(path)
        setError(String(reason))
      }
    },
    [project],
  )

  useEffect(() => {
    loaded.current = new Set()
    setEntries({})
    setExpanded(new Set([project]))
    setSelected(null)
    setFilter('')
    setResults(null)
    setError(null)
    setPreview(null)
    setPreviewError(null)
    setPreviewLoading(false)
    void load(project)
  }, [project, load])

  useEffect(() => {
    const seq = ++searchSeq.current
    if (!filter.startsWith('?')) {
      setResults(null)
      setError(null)
      return
    }
    const query = filter.slice(1).trim()
    if (!query) {
      setResults([])
      return
    }
    const timer = setTimeout(() => {
      setError(null)
      backend
        .searchFiles(project, query)
        .then((rows) => {
          if (seq !== searchSeq.current) return
          setResults(rows)
          setError(null)
        })
        .catch((reason) => {
          if (seq === searchSeq.current) setError(String(reason))
        })
    }, 220)
    return () => {
      clearTimeout(timer)
      if (seq === searchSeq.current) searchSeq.current += 1
    }
  }, [filter, project])

  useEffect(() => {
    const seq = ++previewSeq.current
    if (!selected) {
      setPreview(null)
      setPreviewError(null)
      setPreviewLoading(false)
      return
    }
    setPreview(null)
    setPreviewError(null)
    setPreviewLoading(true)
    const timer = setTimeout(() => {
      backend
        .readFile(project, selected)
        .then((value) => {
          if (seq !== previewSeq.current) return
          setPreview(value)
          setPreviewLoading(false)
        })
        .catch((reason) => {
          if (seq !== previewSeq.current) return
          setPreviewError(String(reason))
          setPreviewLoading(false)
        })
    }, 70)
    return () => {
      clearTimeout(timer)
      if (seq === previewSeq.current) previewSeq.current += 1
    }
  }, [project, selected, previewNonce])

  const selectFile = (path: string) => {
    if (path === selected) {
      setPreviewLoading(true)
      setPreviewNonce((value) => value + 1)
      return
    }
    setPreview(null)
    setPreviewError(null)
    setPreviewLoading(true)
    setSelected(path)
  }

  const toggle = (entry: FsEntry) => {
    if (!entry.is_dir) {
      selectFile(entry.path)
      return
    }
    if (expanded.has(entry.path)) {
      setExpanded((current) => {
        const next = new Set(current)
        next.delete(entry.path)
        return next
      })
      return
    }
    setExpanded((current) => new Set(current).add(entry.path))
    void load(entry.path)
  }

  const refreshTree = () => {
    loaded.current = new Set()
    setEntries({})
    setExpanded(new Set([project]))
    setError(null)
    void load(project)
  }

  const query = filter.startsWith('?') ? '' : filter.trim().toLowerCase()
  const flatEntries = useMemo(() => {
    const seen = new Set<string>()
    const rows: FsEntry[] = []
    for (const list of Object.values(entries)) {
      for (const entry of list) {
        if (seen.has(entry.path)) continue
        seen.add(entry.path)
        if (query && !entry.name.toLowerCase().includes(query)) continue
        rows.push(entry)
      }
    }
    return rows.sort(
      (left, right) =>
        Number(right.is_dir) - Number(left.is_dir) || left.path.localeCompare(right.path),
    )
  }, [entries, query])

  const relativePath = (path: string) =>
    path.startsWith(project) ? path.slice(project.length).replace(/^[\\/]/, '') : path

  const renderLevel = (path: string, depth: number): React.ReactNode => {
    if (depth > 14) return null
    const list = entries[path]
    if (!list) return null
    return list
      .filter((entry) => !query || entry.name.toLowerCase().includes(query))
      .sort((a, b) => Number(b.is_dir) - Number(a.is_dir) || a.name.localeCompare(b.name))
      .map((entry) => {
        const open = expanded.has(entry.path)
        const isMatch = query && entry.name.toLowerCase().includes(query)
        return (
          <div key={entry.path}>
            <button
              type="button"
              role="treeitem"
              aria-level={depth + 1}
              aria-expanded={entry.is_dir ? open : undefined}
              aria-selected={selected === entry.path}
              aria-current={selected === entry.path ? 'true' : undefined}
              onClick={() => void toggle(entry)}
              onDoubleClick={() => entry.is_dir && void toggle(entry)}
              className={cn(
                'flex h-[var(--tree-row-h)] w-full items-center gap-[var(--gap-1)] pr-[var(--gap-2)] text-left text-sm-ui text-secondary hover:bg-hover hover:text-primary',
                selected === entry.path && 'bg-selected text-primary',
              )}
              style={{ paddingLeft: `calc(var(--space) * ${2 + depth * 4.5})` }}
              title={entry.path}
            >
              <span className="grid w-[calc(var(--space)*3.5)] shrink-0 place-items-center text-tertiary">
                {entry.is_dir ? (
                  open ? (
                    <ChevronDown size={13} />
                  ) : (
                    <ChevronRight size={13} />
                  )
                ) : null}
              </span>
              <span className="shrink-0">{iconFor(entry, open)}</span>
              <span className={cn('truncate', isMatch && 'text-primary')}>{entry.name}</span>
            </button>
            {entry.is_dir && open ? renderLevel(entry.path, depth + 1) : null}
          </div>
        )
      })
  }

  const tree = (
    <div className="files-tree flex h-full min-h-0 flex-col" data-ui="files-tree">
      <div className="flex h-[var(--toolbar-h)] shrink-0 items-center gap-[calc(var(--space)*0.5)] px-[var(--gap-1)]">
        <IconButton
          label={tr("Collapse all")}
          tooltip={tr("Collapse all")}
          onClick={() => setExpanded(new Set())}
        >
          <ChevronRight size={15} />
        </IconButton>
        <span
          role="group"
          aria-label={tr("File view")}
          className="files-tree-view flex items-center gap-[calc(var(--space)*0.5)] rounded-[var(--r-sm)] bg-selected p-[calc(var(--space)*0.5)]"
        >
          <button
            type="button"
            aria-label={tr("Tree view")}
            aria-pressed={view === 'tree'}
            title={tr("Tree view")}
            onClick={() => setView('tree')}
            className={cn(
              'grid h-[calc(var(--icon-btn)-4px)] w-[calc(var(--icon-btn)-4px)] place-items-center rounded-[var(--r-sm)]',
              view === 'tree' ? 'bg-raised text-primary' : 'text-tertiary hover:text-primary',
            )}
          >
            <Trees size={14} />
          </button>
          <button
            type="button"
            aria-label={tr("List view")}
            aria-pressed={view === 'list'}
            title={tr("List view")}
            onClick={() => setView('list')}
            className={cn(
              'grid h-[calc(var(--icon-btn)-4px)] w-[calc(var(--icon-btn)-4px)] place-items-center rounded-[var(--r-sm)]',
              view === 'list' ? 'bg-raised text-primary' : 'text-tertiary hover:text-primary',
            )}
          >
            <List size={14} />
          </button>
        </span>
        <span className="flex-1" />
        <Menu
          trigger={
            <IconButton label={t.more} tooltip={t.more} className="files-tree-more">
              <MoreHorizontal size={15} />
            </IconButton>
          }
          align="end"
        >
          <MenuItem onSelect={refreshTree}>{t.refresh}</MenuItem>
          <MenuItem
            disabled={!selected}
            onSelect={() => {
              if (selected) void navigator.clipboard.writeText(selected)
            }}
          >
            {t.copy} {tr("path")}
          </MenuItem>
        </Menu>
      </div>
      <div className="px-[var(--gap-2)] pb-[var(--gap-1)]">
        <label className="flex h-[var(--toolbar-h)] w-full items-center gap-[var(--gap-1)] rounded-[var(--r-md)] border border-border bg-raised px-[var(--gap-2)] focus-within:border-[var(--accent-focus)]">
          <Search size={14} className="shrink-0 text-tertiary" />
          <input
            value={filter}
            onChange={(event) => setFilter(event.target.value)}
            placeholder={t.filterFiles}
            aria-label={t.filterFiles}
            title={t.filterFiles}
            className="min-w-0 flex-1 bg-transparent text-sm-ui text-primary placeholder:text-tertiary"
          />
        </label>
      </div>
      {error ? (
        <div className="px-[var(--gap-2)] py-[var(--gap-1)] text-xs-ui text-[var(--diff-del)]">
          {error}
        </div>
      ) : null}
      <div
        role={!filter.startsWith('?') && view === 'tree' ? 'tree' : undefined}
        aria-label={tr("Files")}
        className="min-h-0 flex-1 overflow-y-auto pb-[var(--gap-2)]"
      >
        {filter.startsWith('?') ? (
          results && results.length > 0 ? (
            results.map((entry) => (
              <button
                key={entry.path}
                type="button"
                onClick={() => selectFile(entry.path)}
                className={cn(
                  'flex h-[var(--tree-row-h)] w-full items-center gap-[var(--gap-2)] px-[var(--gap-2)] text-left text-sm-ui text-secondary hover:bg-hover hover:text-primary',
                  selected === entry.path && 'bg-selected text-primary',
                )}
                title={entry.path}
              >
                {iconFor(entry, false)}
                <span className="truncate">{entry.name}</span>
                <span className="ml-auto min-w-0 truncate text-xs-ui text-tertiary">
                  {entry.path}
                </span>
              </button>
            ))
          ) : (
            <div className="px-[var(--gap-2)] py-[var(--gap-1)] text-xs-ui text-tertiary">
              {t.noMatches}
            </div>
          )
        ) : view === 'list' ? (
          flatEntries.length > 0 ? (
            flatEntries.map((entry) => (
              <button
                key={entry.path}
                type="button"
                aria-current={!entry.is_dir && selected === entry.path ? 'true' : undefined}
                aria-expanded={entry.is_dir ? expanded.has(entry.path) : undefined}
                onClick={() => (entry.is_dir ? void toggle(entry) : selectFile(entry.path))}
                className={cn(
                  'flex h-[var(--tree-row-h)] w-full items-center gap-[var(--gap-2)] px-[var(--gap-2)] text-left text-sm-ui text-secondary hover:bg-hover hover:text-primary',
                  !entry.is_dir && selected === entry.path && 'bg-selected text-primary',
                )}
                title={entry.path}
              >
                {iconFor(entry, expanded.has(entry.path))}
                <span className="min-w-0 flex-1 truncate">{entry.name}</span>
                <span className="min-w-0 max-w-[55%] truncate text-xs-ui text-tertiary">
                  {relativePath(entry.path)}
                </span>
              </button>
            ))
          ) : (
            <div className="px-[var(--gap-2)] py-[var(--gap-1)] text-xs-ui text-tertiary">
              {t.noMatches}
            </div>
          )
        ) : (
          renderLevel(project, 0)
        )}
      </div>
    </div>
  )

  return (
    <div ref={rootRef} className="flex h-full min-h-0 flex-col">
      <SplitPane
        first={tree}
        second={
          <FilePreviewPanel
            preview={preview}
            loading={previewLoading}
            error={previewError}
            selectedPath={selected}
            onRetry={() => setPreviewNonce((value) => value + 1)}
          />
        }
        ratio={savedSplit}
        min={0.3}
        max={0.7}
        reset={0.38}
        orientation={narrow ? 'vertical' : 'horizontal'}
        onCommit={setFilesSplit}
        label={t.resizePreview}
      />
    </div>
  )
}
